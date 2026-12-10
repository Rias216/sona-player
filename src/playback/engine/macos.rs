use super::MixFormat;
use anyhow::{Result, ensure};
use std::{ffi::c_void, ptr::NonNull};

unsafe extern "C" {
    fn sona_output_new(rate: u32, channels: u32, frames: u32, result: *mut *mut c_void) -> i32;
    fn sona_output_free(output: *mut c_void);
    fn sona_output_buffer(output: *mut c_void) -> *mut u8;
    fn sona_output_submit(output: *mut c_void, frames: u32) -> i32;
    fn sona_output_start(output: *mut c_void) -> i32;
    fn sona_output_pause(output: *mut c_void);
    fn sona_output_stop(output: *mut c_void, immediate: bool) -> i32;
    fn sona_output_running(output: *mut c_void) -> bool;
    fn sona_output_wait();
    fn sona_aac_new(
        cookie: *const u8,
        cookie_size: u32,
        rate: *mut u32,
        channels: *mut u32,
        decoder: *mut *mut c_void,
    ) -> i32;
    fn sona_aac_decode(
        decoder: *mut c_void,
        channels: u32,
        bytes: *const u8,
        length: u32,
        pcm: *mut f32,
        frames: *mut u32,
        consumed: *mut bool,
    ) -> i32;
    fn sona_aac_reset(decoder: *mut c_void);
    fn sona_aac_free(decoder: *mut c_void);
}

fn status(code: i32, operation: &str) -> Result<()> {
    ensure!(code == 0, "{operation} failed (Core Audio status {code})");
    Ok(())
}

pub(in crate::playback) fn initialize_decoder_thread() {}

pub(super) fn initialize_decoder() -> Result<()> {
    Ok(())
}

pub(super) struct OutputThread;

impl OutputThread {
    pub(super) fn new() -> Self {
        Self
    }
}

pub(super) struct Output {
    queue: NonNull<c_void>,
    pub(super) mix: MixFormat,
    pub(super) started: bool,
    submitted: bool,
    draining: bool,
}

impl Output {
    const BUFFER_FRAMES: u32 = 480;

    pub(super) fn open() -> Result<Self> {
        // Core Audio converts this interleaved stereo mix to the current device format.
        let mix = MixFormat::default();
        let mut queue = std::ptr::null_mut();
        status(
            unsafe {
                sona_output_new(
                    mix.sample_rate,
                    mix.channels.into(),
                    Self::BUFFER_FRAMES,
                    &mut queue,
                )
            },
            "Opening the default audio output",
        )?;
        Ok(Self {
            queue: NonNull::new(queue).expect("Core Audio queue"),
            mix,
            started: false,
            submitted: false,
            draining: false,
        })
    }

    pub(super) fn start(&mut self) -> Result<()> {
        if !self.started && self.submitted {
            status(
                unsafe { sona_output_start(self.queue.as_ptr()) },
                "Starting audio output",
            )?;
            self.started = true;
        }
        Ok(())
    }

    pub(super) fn pause(&mut self) {
        if self.started {
            unsafe { sona_output_pause(self.queue.as_ptr()) };
            self.started = false;
        }
    }

    pub(super) fn reset(&mut self) {
        unsafe { sona_output_stop(self.queue.as_ptr(), true) };
        self.started = false;
        self.draining = false;
        self.submitted = false;
    }

    pub(super) fn available_frames(&self) -> u32 {
        if self.draining || !unsafe { sona_output_buffer(self.queue.as_ptr()) }.is_null() {
            Self::BUFFER_FRAMES
        } else {
            0
        }
    }

    pub(super) fn drained(&mut self) -> bool {
        if !self.submitted {
            return true;
        }
        if !self.started {
            return false;
        }
        // Buffer callbacks report when the driver has copied data. Wait for the
        // queue's actual stop before advancing to the next track.
        if !self.draining {
            self.draining = unsafe { sona_output_stop(self.queue.as_ptr(), false) } == 0;
        }
        if self.draining && !unsafe { sona_output_running(self.queue.as_ptr()) } {
            self.started = false;
            self.submitted = false;
            self.draining = false;
            return true;
        }
        false
    }

    pub(super) fn write(&mut self, frames: u32, fill: impl FnOnce(*mut u8)) -> bool {
        if self.draining {
            self.reset();
        }
        let buffer = unsafe { sona_output_buffer(self.queue.as_ptr()) };
        if buffer.is_null() {
            return false;
        }
        fill(buffer);
        let wrote = unsafe { sona_output_submit(self.queue.as_ptr(), frames) } == 0;
        self.submitted |= wrote;
        wrote
    }

    pub(super) fn queue_silence(&mut self, frames: u32) {
        let bytes = frames as usize * usize::from(self.mix.channels) * size_of::<f32>();
        self.write(frames, |buffer| unsafe { buffer.write_bytes(0, bytes) });
    }

    pub(super) fn wait(&self) {
        unsafe { sona_output_wait() };
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        unsafe { sona_output_free(self.queue.as_ptr()) };
    }
}

pub struct AacDecoder {
    converter: Option<NonNull<c_void>>,
    pub out_rate: u32,
    pub out_channels: u16,
    packets: [Vec<u8>; 2],
    packet_index: usize,
    pcm: Vec<f32>,
}

// The converter has no thread affinity. All decode, reset and dispose calls
// require exclusive ownership of the decoder, including across worker transfers.
unsafe impl Send for AacDecoder {}

impl AacDecoder {
    const PCM_FRAMES: u32 = 4096;

    pub fn prewarm() -> Result<Self> {
        let mut decoder = Self {
            converter: None,
            out_rate: 0,
            out_channels: 0,
            packets: [Vec::with_capacity(4096), Vec::with_capacity(4096)],
            packet_index: 0,
            pcm: Vec::new(),
        };
        decoder.configure(44_100, 2, &[0x12, 0x10])?;
        Ok(decoder)
    }

    pub fn configure(&mut self, _rate: u32, _channels: u16, asc: &[u8]) -> Result<(u32, u16)> {
        // Audio Toolbox reads the stream's AudioSpecificConfig in an MPEG-4
        // elementary stream descriptor.
        ensure!(
            (2..=4096).contains(&asc.len()),
            "Invalid AAC decoder configuration"
        );
        let mut decoder_config = vec![0x40, 0x15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        append_descriptor(&mut decoder_config, 5, asc);
        let mut stream = vec![0, 1, 0];
        append_descriptor(&mut stream, 4, &decoder_config);
        append_descriptor(&mut stream, 6, &[2]);
        let mut cookie = Vec::new();
        append_descriptor(&mut cookie, 3, &stream);

        let mut converter = std::ptr::null_mut();
        let (mut rate, mut channels) = (0, 0);
        status(
            unsafe {
                sona_aac_new(
                    cookie.as_ptr(),
                    cookie.len() as u32,
                    &mut rate,
                    &mut channels,
                    &mut converter,
                )
            },
            "Configuring the AAC decoder",
        )?;
        if let Some(old) = self
            .converter
            .replace(NonNull::new(converter).expect("AAC converter"))
        {
            unsafe { sona_aac_free(old.as_ptr()) };
        }
        self.out_rate = rate;
        self.out_channels = channels as u16;
        self.pcm
            .resize(Self::PCM_FRAMES as usize * channels as usize, 0.);
        Ok((self.out_rate, self.out_channels))
    }

    pub fn flush(&mut self) {
        if let Some(converter) = self.converter {
            unsafe { sona_aac_reset(converter.as_ptr()) };
        }
    }

    pub fn decode_frame(&mut self, data: &[u8], out: &mut Vec<f32>) -> Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        // The converter may retain input until the next request. Alternate the
        // packet storage and keep both buffers alive across converter calls.
        self.packet_index ^= 1;
        let packet = &mut self.packets[self.packet_index];
        packet.clear();
        packet.extend_from_slice(data);
        self.convert(false, out)
    }

    pub fn drain(&mut self, out: &mut Vec<f32>) -> Result<()> {
        self.convert(true, out)
    }

    fn convert(&mut self, eof: bool, out: &mut Vec<f32>) -> Result<()> {
        let converter = self.converter.expect("configured AAC converter");
        let packet = if eof {
            &[][..]
        } else {
            &self.packets[self.packet_index]
        };
        let length = u32::try_from(packet.len())?;
        loop {
            let mut frames = Self::PCM_FRAMES;
            let mut consumed = false;
            status(
                unsafe {
                    sona_aac_decode(
                        converter.as_ptr(),
                        self.out_channels.into(),
                        packet.as_ptr(),
                        length,
                        self.pcm.as_mut_ptr(),
                        &mut frames,
                        &mut consumed,
                    )
                },
                "Decoding AAC",
            )?;
            out.extend_from_slice(&self.pcm[..frames as usize * usize::from(self.out_channels)]);
            if consumed {
                return Ok(());
            }
            ensure!(frames > 0, "AAC decoder did not consume the input packet");
        }
    }
}

impl Drop for AacDecoder {
    fn drop(&mut self) {
        if let Some(converter) = self.converter.take() {
            unsafe { sona_aac_free(converter.as_ptr()) };
        }
    }
}

fn append_descriptor(dst: &mut Vec<u8>, tag: u8, data: &[u8]) {
    let len = data.len();
    dst.extend([
        tag,
        0x80 | ((len >> 21) & 0x7f) as u8,
        0x80 | ((len >> 14) & 0x7f) as u8,
        0x80 | ((len >> 7) & 0x7f) as u8,
        (len & 0x7f) as u8,
    ]);
    dst.extend_from_slice(data);
}
