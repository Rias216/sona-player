use crate::{
    mp4::{
        FragmentSample, MoovInfo, SidxEntry, parse_box_header, parse_moof_and_mdat, parse_sidx,
        try_parse_moov,
    },
    player::Message,
    stream::ActiveStream,
};
use anyhow::{Context, Result, bail};
use std::{
    collections::VecDeque,
    fs::File,
    io::{Read, Seek, SeekFrom},
    mem::ManuallyDrop,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc::Sender,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE},
        Media::{
            Audio::{
                AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK, IAudioClient, IAudioClient3, IAudioRenderClient,
                IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEXTENSIBLE, eMultimedia,
                eRender,
            },
            KernelStreaming::WAVE_FORMAT_EXTENSIBLE,
            MediaFoundation::{
                CMSAACDecMFT, IMFMediaType, IMFSample, IMFTransform,
                MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
                MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, MF_MT_AAC_PAYLOAD_TYPE,
                MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_NUM_CHANNELS,
                MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_MT_USER_DATA,
                MF_VERSION, MFAudioFormat_AAC, MFAudioFormat_Float, MFCreateMediaType,
                MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Audio, MFSTARTUP_LITE, MFStartup,
                MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_COMMAND_FLUSH,
                MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
                MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
            },
            Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
        },
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree,
            },
            Threading::{
                AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW,
                GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
                WaitForSingleObject,
            },
        },
    },
    core::{Interface, w},
};

const WAVE_FORMAT_PCM: u16 = 1;
const OUTPUT_KEEPALIVE: Duration = Duration::from_secs(1);

#[derive(Clone)]
pub enum EngineEvent {
    Opened { duration: Option<f64> },
    Playing,
    Buffering,
    Seeked(f64),
    Tempo(f32),
    Ended,
    Failed(String),
}

fn ensure_mf() -> Result<()> {
    static INIT: OnceLock<Result<(), String>> = OnceLock::new();
    let res = INIT.get_or_init(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_LITE).map_err(|e| format!("MFStartup failed: {e}"))
    });
    match res {
        Ok(()) => Ok(()),
        Err(msg) => bail!("{msg}"),
    }
}

pub fn ensure_com_mta() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

#[derive(Clone, Copy, Debug)]
pub struct MixFormat {
    pub sample_rate: u32,
    pub channels: u16,
    pub is_float: bool,
    pub bits_per_sample: u16,
}

impl Default for MixFormat {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            channels: 2,
            is_float: true,
            bits_per_sample: 32,
        }
    }
}

fn read_mix_format(ptr: *const windows::Win32::Media::Audio::WAVEFORMATEX) -> MixFormat {
    unsafe {
        let fmt = *ptr;
        let mut is_float = fmt.wFormatTag == 3; // WAVE_FORMAT_IEEE_FLOAT
        if fmt.wFormatTag == WAVE_FORMAT_EXTENSIBLE as u16 && fmt.cbSize >= 22 {
            let ext = &*(ptr as *const WAVEFORMATEXTENSIBLE);
            let sub = ext.SubFormat;
            is_float = sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
        }
        MixFormat {
            sample_rate: fmt.nSamplesPerSec,
            channels: fmt.nChannels,
            is_float,
            bits_per_sample: fmt.wBitsPerSample,
        }
    }
}

struct WasapiSession {
    client: IAudioClient,
    render: IAudioRenderClient,
    event: HANDLE,
    buffer_frames: u32,
    mix: MixFormat,
    started: bool,
    queued_generation: Option<u64>,
}

unsafe impl Send for WasapiSession {}

impl WasapiSession {
    fn open() -> Result<Self> {
        ensure_com_mta();
        unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)?;
            let device = enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
            let client: IAudioClient = device.Activate(CLSCTX_INPROC_SERVER, None)?;
            let raw_ptr = client.GetMixFormat()?;
            if raw_ptr.is_null() {
                bail!("WASAPI GetMixFormat returned null");
            }
            let mix = read_mix_format(raw_ptr);

            // Use the smallest shared-mode period the endpoint supports.
            let mut initialized = false;
            if let Ok(client3) = client.cast::<IAudioClient3>() {
                let mut def_p = 0u32;
                let mut fund_p = 0u32;
                let mut min_p = 0u32;
                let mut max_p = 0u32;
                if client3
                    .GetSharedModeEnginePeriod(
                        raw_ptr,
                        &mut def_p,
                        &mut fund_p,
                        &mut min_p,
                        &mut max_p,
                    )
                    .is_ok()
                {
                    if client3
                        .InitializeSharedAudioStream(
                            AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                            min_p,
                            raw_ptr,
                            None,
                        )
                        .is_ok()
                    {
                        initialized = true;
                    }
                }
            }
            let init = if !initialized {
                client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                    0,
                    0,
                    raw_ptr,
                    None,
                )
            } else {
                Ok(())
            };
            CoTaskMemFree(Some(raw_ptr as *const _));
            init?;

            let buffer_frames = client.GetBufferSize()?;
            let render: IAudioRenderClient = client.GetService()?;
            let event = CreateEventW(None, false, false, None)?;
            if let Err(e) = client.SetEventHandle(event) {
                let _ = CloseHandle(event);
                return Err(e.into());
            }
            Ok(Self {
                client,
                render,
                event,
                buffer_frames,
                mix,
                started: false,
                queued_generation: None,
            })
        }
    }

    fn start(&mut self) -> Result<()> {
        if !self.started {
            unsafe { self.client.Start()? };
            self.started = true;
        }
        Ok(())
    }

    fn stop(&mut self) {
        if self.started {
            unsafe {
                let _ = self.client.Stop();
            }
            self.started = false;
        }
    }

    fn queue_silence(&self, frames: u32) {
        unsafe {
            if self.render.GetBuffer(frames).is_ok() {
                let _ = self
                    .render
                    .ReleaseBuffer(frames, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32);
            }
        }
    }

    fn padding(&self) -> u32 {
        unsafe { self.client.GetCurrentPadding().unwrap_or(0) }
    }
}

impl Drop for WasapiSession {
    fn drop(&mut self) {
        self.stop();
        unsafe {
            let _ = CloseHandle(self.event);
        }
    }
}

pub struct AacDecoder {
    mft: IMFTransform,
    out_sample: IMFSample,
    out_provides_samples: bool,
    out_buf_min_size: u32,
    configured: bool,
    pub out_rate: u32,
    pub out_channels: u16,
}

unsafe impl Send for AacDecoder {}

impl AacDecoder {
    pub fn prewarm() -> Result<Self> {
        ensure_mf()?;
        unsafe {
            let mft: IMFTransform = CoCreateInstance(&CMSAACDecMFT, None, CLSCTX_INPROC_SERVER)?;
            let out_sample = MFCreateSample()?;
            let buf = MFCreateMemoryBuffer(65_536)?;
            out_sample.AddBuffer(&buf)?;
            Ok(Self {
                mft,
                out_sample,
                out_provides_samples: false,
                out_buf_min_size: 65_536,
                configured: false,
                out_rate: 44_100,
                out_channels: 2,
            })
        }
    }

    pub fn configure(&mut self, sample_rate: u32, channels: u16, asc: &[u8]) -> Result<(u32, u16)> {
        ensure_com_mta();
        unsafe {
            let in_type: IMFMediaType = MFCreateMediaType()?;
            in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            in_type.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
            in_type.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, sample_rate)?;
            in_type.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels as u32)?;
            in_type.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            in_type.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
            in_type.SetUINT32(&MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, 0xFE)?;

            // HEAACWAVEINFO (12 bytes) followed by AudioSpecificConfig.
            let mut user_data = Vec::with_capacity(12 + asc.len());
            user_data.extend_from_slice(&[0u8; 12]);
            user_data[2] = 0xFE; // wAudioProfileLevelIndication = 0xFE
            user_data.extend_from_slice(asc);
            in_type.SetBlob(&MF_MT_USER_DATA, &user_data)?;

            self.mft.SetInputType(0, &in_type, 0)?;
            self.select_float_output()?;

            let info = self.mft.GetOutputStreamInfo(0)?;
            self.out_provides_samples =
                (info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;
            self.out_buf_min_size = info.cbSize.max(65_536);
            if !self.out_provides_samples {
                let sample = MFCreateSample()?;
                let buf = MFCreateMemoryBuffer(self.out_buf_min_size)?;
                sample.AddBuffer(&buf)?;
                self.out_sample = sample;
            }

            self.mft
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            self.mft
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            self.configured = true;
            Ok((self.out_rate, self.out_channels))
        }
    }

    unsafe fn select_float_output(&mut self) -> Result<()> {
        unsafe {
            let mut idx = 0u32;
            loop {
                let Ok(cand) = self.mft.GetOutputAvailableType(0, idx) else {
                    bail!("CMSAACDecMFT offered no IEEE Float output type");
                };
                if let Ok(sub) = cand.GetGUID(&MF_MT_SUBTYPE)
                    && sub == MFAudioFormat_Float
                {
                    self.mft.SetOutputType(0, &cand, 0)?;
                    let cur = self.mft.GetOutputCurrentType(0)?;
                    self.out_rate = cur
                        .GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)
                        .unwrap_or(44_100);
                    self.out_channels =
                        cur.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).unwrap_or(2) as u16;
                    return Ok(());
                }
                idx += 1;
            }
        }
    }

    pub fn flush(&mut self) {
        if self.configured {
            unsafe {
                let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
                let _ = self
                    .mft
                    .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
            }
        }
    }

    pub fn decode_frame(&mut self, aac_bytes: &[u8], out_pcm: &mut Vec<f32>) -> Result<()> {
        if aac_bytes.is_empty() {
            return Ok(());
        }
        unsafe {
            let in_sample = MFCreateSample()?;
            let in_buf = MFCreateMemoryBuffer(aac_bytes.len() as u32)?;
            let mut ptr = std::ptr::null_mut();
            in_buf.Lock(&mut ptr, None, None)?;
            std::ptr::copy_nonoverlapping(aac_bytes.as_ptr(), ptr, aac_bytes.len());
            in_buf.Unlock()?;
            in_buf.SetCurrentLength(aac_bytes.len() as u32)?;
            in_sample.AddBuffer(&in_buf)?;

            self.mft.ProcessInput(0, &in_sample, 0)?;
            self.pull_outputs(out_pcm)?;
        }
        Ok(())
    }

    pub fn drain(&mut self, out_pcm: &mut Vec<f32>) -> Result<()> {
        if !self.configured {
            return Ok(());
        }
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
            self.pull_outputs(out_pcm)?;
        }
        Ok(())
    }

    unsafe fn pull_outputs(&mut self, out_pcm: &mut Vec<f32>) -> Result<()> {
        unsafe {
            loop {
                if !self.out_provides_samples
                    && let Ok(buf) = self.out_sample.GetBufferByIndex(0)
                {
                    let _ = buf.SetCurrentLength(0);
                }
                let mut odb = MFT_OUTPUT_DATA_BUFFER {
                    dwStreamID: 0,
                    pSample: if self.out_provides_samples {
                        ManuallyDrop::new(None)
                    } else {
                        ManuallyDrop::new(Some(self.out_sample.clone()))
                    },
                    dwStatus: 0,
                    pEvents: ManuallyDrop::new(None),
                };
                let mut status = 0u32;
                let res = self
                    .mft
                    .ProcessOutput(0, std::slice::from_mut(&mut odb), &mut status);
                let produced = ManuallyDrop::into_inner(odb.pSample);
                let _events = ManuallyDrop::into_inner(odb.pEvents);

                match res {
                    Ok(()) => {
                        if let Some(sample) = produced
                            && let Ok(buf) = sample.ConvertToContiguousBuffer()
                        {
                            let mut ptr = std::ptr::null_mut();
                            let mut cur_len = 0u32;
                            buf.Lock(&mut ptr, None, Some(&mut cur_len))?;
                            let n_floats = (cur_len as usize) / 4;
                            if n_floats > 0 && !ptr.is_null() {
                                let slice = std::slice::from_raw_parts(ptr as *const f32, n_floats);
                                out_pcm.extend_from_slice(slice);
                            }
                            buf.Unlock()?;
                        }
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        self.select_float_output()?;
                    }
                    Err(e) => return Err(e.into()),
                }
            }
            Ok(())
        }
    }
}

pub struct Resampler {
    src_rate: u32,
    src_ch: u16,
    dst_rate: u32,
    dst_ch: u16,
    phase: f64,
    prev: [f32; 2],
    has_prev: bool,
}

impl Resampler {
    pub fn new(src_rate: u32, src_ch: u16, dst: MixFormat) -> Self {
        Self {
            src_rate: src_rate.max(8000),
            src_ch: src_ch.max(1),
            dst_rate: dst.sample_rate.max(8000),
            dst_ch: dst.channels.max(1),
            phase: 0.0,
            prev: [0.0; 2],
            has_prev: false,
        }
    }

    pub fn reset(&mut self) {
        self.phase = 0.0;
        self.prev = [0.0; 2];
        self.has_prev = false;
    }

    #[inline]
    fn sample_stereo(src: &[f32], ch: u16, frame_idx: usize) -> [f32; 2] {
        let base = frame_idx * ch as usize;
        if ch == 1 {
            let s = src[base];
            [s, s]
        } else {
            [src[base], src[base + 1]]
        }
    }

    #[inline]
    fn push_dst(out: &mut Vec<f32>, dst_ch: u16, lr: [f32; 2]) {
        match dst_ch {
            1 => out.push((lr[0] + lr[1]) * 0.5),
            2 => {
                out.push(lr[0]);
                out.push(lr[1]);
            }
            n => {
                out.push(lr[0]);
                out.push(lr[1]);
                for _ in 2..n {
                    out.push(0.0);
                }
            }
        }
    }

    pub fn process(&mut self, src: &[f32], out: &mut Vec<f32>) {
        let src_frames = src.len() / self.src_ch as usize;
        if src_frames == 0 {
            return;
        }
        if self.src_rate == self.dst_rate && self.src_ch == self.dst_ch {
            out.extend_from_slice(src);
            return;
        }
        if self.src_rate == self.dst_rate {
            for f in 0..src_frames {
                Self::push_dst(out, self.dst_ch, Self::sample_stereo(src, self.src_ch, f));
            }
            return;
        }

        let step = self.src_rate as f64 / self.dst_rate as f64;
        if !self.has_prev {
            self.prev = Self::sample_stereo(src, self.src_ch, 0);
            self.has_prev = true;
            self.phase = 0.0;
        }

        while self.phase < src_frames as f64 {
            let idx = self.phase.floor() as isize;
            let frac = (self.phase - idx as f64) as f32;
            let a = if idx <= 0 {
                self.prev
            } else {
                Self::sample_stereo(src, self.src_ch, (idx as usize - 1).min(src_frames - 1))
            };
            let b =
                Self::sample_stereo(src, self.src_ch, (idx.max(0) as usize).min(src_frames - 1));
            let lr = [a[0] + (b[0] - a[0]) * frac, a[1] + (b[1] - a[1]) * frac];
            Self::push_dst(out, self.dst_ch, lr);
            self.phase += step;
        }

        self.prev = Self::sample_stereo(src, self.src_ch, src_frames - 1);
        self.phase -= src_frames as f64;
    }
}

pub struct WavReader {
    file: File,
    raw: Vec<u8>,
    data_start: u64,
    data_len: u64,
    pos_bytes: u64,
    pub sample_rate: u32,
    pub channels: u16,
    bits_per_sample: u16,
    is_float: bool,
    block_align: u16,
    pub duration_secs: f64,
}

impl WavReader {
    pub fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path)?;
        let mut hdr = [0u8; 12];
        file.read_exact(&mut hdr)?;
        if &hdr[0..4] != b"RIFF" || &hdr[8..12] != b"WAVE" {
            bail!("Invalid WAV header");
        }
        let mut sample_rate = 0u32;
        let mut channels = 0u16;
        let mut bits = 0u16;
        let mut fmt_tag = 0u16;
        let mut block_align = 0u16;
        let mut data_start = 0u64;
        let mut data_len = 0u64;

        let mut ch_hdr = [0u8; 8];
        while file.read_exact(&mut ch_hdr).is_ok() {
            let id = &ch_hdr[0..4];
            let sz = u32::from_le_bytes(ch_hdr[4..8].try_into().unwrap()) as u64;
            let pos = file.stream_position()?;
            if id == b"fmt " && sz >= 16 {
                let mut fbuf = vec![0u8; sz.min(64) as usize];
                file.read_exact(&mut fbuf)?;
                fmt_tag = u16::from_le_bytes([fbuf[0], fbuf[1]]);
                channels = u16::from_le_bytes([fbuf[2], fbuf[3]]);
                sample_rate = u32::from_le_bytes(fbuf[4..8].try_into().unwrap());
                block_align = u16::from_le_bytes([fbuf[12], fbuf[13]]);
                bits = u16::from_le_bytes([fbuf[14], fbuf[15]]);
                if sz > fbuf.len() as u64 {
                    file.seek(SeekFrom::Start(pos + sz + (sz & 1)))?;
                } else if sz & 1 == 1 {
                    file.seek(SeekFrom::Current(1))?;
                }
            } else if id == b"data" {
                data_start = pos;
                data_len = sz;
                break;
            } else {
                file.seek(SeekFrom::Start(pos + sz + (sz & 1)))?;
            }
        }
        if data_len == 0 || sample_rate == 0 || channels == 0 || block_align == 0 {
            bail!("WAV missing fmt or data chunk");
        }
        let is_float = fmt_tag == 3;
        if fmt_tag != WAVE_FORMAT_PCM as u16 && !is_float {
            bail!("Unsupported WAV format tag {fmt_tag}");
        }
        let total_frames = data_len / block_align as u64;
        let duration_secs = total_frames as f64 / sample_rate as f64;
        file.seek(SeekFrom::Start(data_start))?;
        Ok(Self {
            file,
            raw: Vec::new(),
            data_start,
            data_len,
            pos_bytes: 0,
            sample_rate,
            channels,
            bits_per_sample: bits,
            is_float,
            block_align,
            duration_secs,
        })
    }

    pub fn seek_secs(&mut self, secs: f64) -> Result<()> {
        let frame = (secs.max(0.0) * self.sample_rate as f64).round() as u64;
        let off = (frame * self.block_align as u64).min(self.data_len);
        self.pos_bytes = off;
        self.file.seek(SeekFrom::Start(self.data_start + off))?;
        Ok(())
    }

    pub fn read_pcm_f32(&mut self, max_frames: usize, out: &mut Vec<f32>) -> Result<bool> {
        let rem = self.data_len.saturating_sub(self.pos_bytes);
        if rem == 0 {
            return Ok(false);
        }
        let want_bytes = ((max_frames * self.block_align as usize) as u64).min(rem) as usize;
        self.raw.resize(want_bytes, 0);
        let raw = &mut self.raw;
        let n = self.file.read(raw)?;
        if n == 0 {
            return Ok(false);
        }
        let aligned = (n / self.block_align as usize) * self.block_align as usize;
        self.pos_bytes += aligned as u64;
        match (self.is_float, self.bits_per_sample) {
            (true, 32) => {
                for ch in raw[..aligned].chunks_exact(4) {
                    out.push(f32::from_le_bytes(ch.try_into().unwrap()));
                }
            }
            (false, 16) => {
                for ch in raw[..aligned].chunks_exact(2) {
                    let s = i16::from_le_bytes(ch.try_into().unwrap());
                    out.push(s as f32 / 32768.0);
                }
            }
            (false, 24) => {
                for ch in raw[..aligned].chunks_exact(3) {
                    let val =
                        ((ch[0] as i32) << 8 | (ch[1] as i32) << 16 | (ch[2] as i32) << 24) >> 8;
                    out.push(val as f32 / 8_388_608.0);
                }
            }
            (false, 32) => {
                for ch in raw[..aligned].chunks_exact(4) {
                    let s = i32::from_le_bytes(ch.try_into().unwrap());
                    out.push(s as f32 / 2_147_483_648.0);
                }
            }
            (false, 8) => {
                for &b in &raw[..aligned] {
                    out.push((b as f32 - 128.0) / 128.0);
                }
            }
            _ => bail!("Unsupported WAV bit depth {}", self.bits_per_sample),
        }
        Ok(true)
    }
}

pub enum TrackDecoder {
    Wav {
        reader: WavReader,
        resampler: Resampler,
        raw_pcm: Vec<f32>,
    },
    Mp4 {
        stream: Arc<ActiveStream>,
        moov: MoovInfo,
        sidx: Vec<SidxEntry>,
        duration_secs: f64,
        aac: AacDecoder,
        resampler: Resampler,
        file_cursor: u64,
        pending_samples: VecDeque<FragmentSample>,
        raw_pcm: Vec<f32>,
        bytes: Vec<u8>,
        priming_remaining: u32,
        skip_until_secs: Option<f64>,
        aborted: Arc<AtomicBool>,
    },
}

impl TrackDecoder {
    pub fn duration(&self) -> f64 {
        match self {
            TrackDecoder::Wav { reader, .. } => reader.duration_secs,
            TrackDecoder::Mp4 { duration_secs, .. } => *duration_secs,
        }
    }

    pub fn open_wav(path: &Path, mix: MixFormat) -> Result<Self> {
        let reader = WavReader::open(path)?;
        let resampler = Resampler::new(reader.sample_rate, reader.channels, mix);
        let raw_pcm = Vec::with_capacity(1024 * usize::from(reader.channels));
        Ok(TrackDecoder::Wav {
            reader,
            resampler,
            raw_pcm,
        })
    }

    pub fn open_mp4(
        stream: Arc<ActiveStream>,
        warm_aac: Option<AacDecoder>,
        mix: MixFormat,
        aborted: Arc<AtomicBool>,
    ) -> Result<Self> {
        // Read initial bytes until moov + sidx (if present right after moov) are parsed.
        let mut header_buf = Vec::with_capacity(8192);
        let mut cursor = 0u64;
        let moov = loop {
            let len = stream.read_into(cursor, 8192, &aborted, &mut header_buf)?;
            if len == 0 {
                bail!("EOF before MP4 moov");
            }
            cursor += len as u64;
            if let Some(m) = try_parse_moov(&header_buf)? {
                break m;
            }
            if header_buf.len() > 256 * 1024 {
                bail!("MP4 moov exceeded scan limit");
            }
        };
        if !moov.is_fragmented {
            bail!("Non-fragmented MP4 requires fallback player");
        }

        let mut box_cursor = moov.moov_end as u64;
        let mut sidx = Vec::new();
        let mut sidx_duration = None;
        let mut bytes = Vec::new();

        // Check immediately following box(es) for `sidx` (usually at byte ~723, already in header_buf).
        loop {
            let rel = box_cursor as usize;
            let avail = if rel < header_buf.len() {
                &header_buf[rel..]
            } else {
                &[]
            };
            let hdr_slice = if avail.len() >= 16 {
                avail
            } else {
                read_at_least(&stream, box_cursor, 16, &aborted, &mut bytes)?;
                &bytes
            };
            let Some((hdr, sz)) = parse_box_header(hdr_slice) else {
                break;
            };
            let typ = &hdr_slice[4..8];
            if typ == b"sidx" {
                let sidx_payload = if hdr_slice.len() >= sz {
                    &hdr_slice[hdr..sz]
                } else {
                    read_at_least(&stream, box_cursor, sz, &aborted, &mut bytes)?;
                    bytes.get(hdr..).context("Incomplete MP4 sidx")?
                };
                if let Some((entries, tot)) = parse_sidx(sidx_payload, box_cursor + sz as u64) {
                    sidx = entries;
                    sidx_duration = Some(tot);
                }
                box_cursor += sz as u64;
            } else if typ == b"free" || typ == b"skip" {
                box_cursor += sz as u64;
            } else {
                break;
            }
        }

        let duration_secs = sidx_duration.or(moov.duration_secs).unwrap_or(0.0);

        let mut aac = match warm_aac {
            Some(d) => d,
            None => AacDecoder::prewarm()?,
        };
        let (out_rate, out_ch) =
            aac.configure(moov.sample_rate, moov.channels, &moov.audio_specific_config)?;
        let resampler = Resampler::new(out_rate, out_ch, mix);

        Ok(TrackDecoder::Mp4 {
            stream,
            priming_remaining: moov.priming_samples,
            moov,
            sidx,
            duration_secs,
            aac,
            resampler,
            file_cursor: box_cursor,
            pending_samples: VecDeque::new(),
            raw_pcm: Vec::with_capacity(4096),
            bytes,
            skip_until_secs: None,
            aborted,
        })
    }

    pub fn seek(&mut self, target_secs: f64) -> Result<f64> {
        match self {
            TrackDecoder::Wav { reader, resampler, .. } => {
                let clamped = target_secs.clamp(0.0, reader.duration_secs);
                reader.seek_secs(clamped)?;
                resampler.reset();
                Ok(clamped)
            }
            TrackDecoder::Mp4 {
                moov,
                sidx,
                duration_secs,
                aac,
                resampler,
                file_cursor,
                pending_samples,
                priming_remaining,
                skip_until_secs,
                ..
            } => {
                let clamped = target_secs.clamp(0.0, *duration_secs);
                aac.flush();
                resampler.reset();
                pending_samples.clear();
                *priming_remaining = if clamped == 0.0 {
                    moov.priming_samples
                } else {
                    0
                };
                if let Some(seg) = sidx
                    .iter()
                    .rfind(|e| e.start_secs <= clamped)
                    .or_else(|| sidx.first())
                {
                    *file_cursor = seg.byte_start;
                    *skip_until_secs = (clamped > seg.start_secs + 0.025).then_some(clamped);
                } else {
                    *file_cursor = moov.moov_end as u64;
                    *skip_until_secs = (clamped > 0.025).then_some(clamped);
                }
                Ok(clamped)
            }
        }
    }

    /// Decode the next small batch of mix-format f32 PCM samples. Returns `Ok(false)` at EOF.
    pub fn decode_next(&mut self, out_mix_pcm: &mut Vec<f32>) -> Result<bool> {
        match self {
            TrackDecoder::Wav {
                reader,
                resampler,
                raw_pcm,
            } => {
                raw_pcm.clear();
                if !reader.read_pcm_f32(1024, raw_pcm)? {
                    return Ok(false);
                }
                resampler.process(raw_pcm, out_mix_pcm);
                Ok(true)
            }
            TrackDecoder::Mp4 {
                stream,
                moov,
                aac,
                resampler,
                file_cursor,
                pending_samples,
                raw_pcm,
                bytes,
                priming_remaining,
                skip_until_secs,
                aborted,
                ..
            } => {
                raw_pcm.clear();
                loop {
                    while let Some(sample) = pending_samples.pop_front() {
                        read_at_least(
                            stream,
                            sample.file_offset,
                            sample.size as usize,
                            aborted,
                            bytes,
                        )?;
                        if bytes.is_empty() {
                            break;
                        }
                        let sample_pts_secs = sample.pts_ticks as f64 / moov.timescale as f64;
                        aac.decode_frame(bytes, raw_pcm)?;
                        if !raw_pcm.is_empty() {
                            if let Some(target) = *skip_until_secs
                                && sample_pts_secs + 0.03 < target
                            {
                                raw_pcm.clear();
                                continue;
                            }
                            *skip_until_secs = None;
                            if *priming_remaining > 0 {
                                let drop_frames = (*priming_remaining as usize)
                                    .min(raw_pcm.len() / aac.out_channels as usize);
                                let drop_floats = drop_frames * aac.out_channels as usize;
                                raw_pcm.drain(..drop_floats);
                                *priming_remaining -= drop_frames as u32;
                            }
                            if !raw_pcm.is_empty() {
                                resampler.process(raw_pcm, out_mix_pcm);
                                return Ok(true);
                            }
                        }
                    }

                    // Parse the next `moof` + `mdat` header.
                    loop {
                        if aborted.load(Ordering::Relaxed) {
                            bail!("Decoder aborted");
                        }
                        if *file_cursor >= stream.total() {
                            let _ = aac.drain(raw_pcm);
                            if !raw_pcm.is_empty() {
                                resampler.process(raw_pcm, out_mix_pcm);
                                return Ok(true);
                            }
                            return Ok(false);
                        }
                        read_at_least(stream, *file_cursor, 16, aborted, bytes)?;
                        let Some((hdr, sz)) = parse_box_header(bytes) else {
                            let _ = aac.drain(raw_pcm);
                            if !raw_pcm.is_empty() {
                                resampler.process(raw_pcm, out_mix_pcm);
                                return Ok(true);
                            }
                            return Ok(false);
                        };
                        let box_start = *file_cursor;
                        let box_end = box_start + sz as u64;
                        if &bytes[4..8] == b"moof" {
                            read_at_least(stream, box_start, sz, aborted, bytes)?;
                            let moof_info = parse_moof_and_mdat(
                                bytes.get(hdr..).context("Incomplete MP4 moof")?,
                                box_start,
                                box_end,
                                moov.default_sample_duration,
                                moov.default_sample_size,
                            )?;
                            read_at_least(stream, box_end, 16, aborted, bytes)?;
                            *file_cursor = match parse_box_header(bytes) {
                                Some((_, size)) if &bytes[4..8] == b"mdat" => box_end + size as u64,
                                _ => box_end,
                            };
                            pending_samples.extend(moof_info.samples);
                            break;
                        } else {
                            *file_cursor = box_end;
                        }
                    }
                }
            }
        }
    }
}

fn read_at_least(
    stream: &Arc<ActiveStream>,
    offset: u64,
    want: usize,
    aborted: &AtomicBool,
    out: &mut Vec<u8>,
) -> Result<()> {
    out.clear();
    while out.len() < want {
        if stream.read_into(offset + out.len() as u64, want - out.len(), aborted, out)? == 0 {
            break;
        }
    }
    Ok(())
}

pub struct PreparedAudio {
    pub track_id: String,
    pub format: &'static str,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub duration: f64,
    pub lead_pcm: Vec<f32>,
    pub start_secs: f64,
    pub decoder: TrackDecoder,
    pub from_cache: bool,
}

impl PreparedAudio {
    pub fn is_usable(&self) -> bool {
        match &self.decoder {
            TrackDecoder::Mp4 { stream, .. } => stream.is_usable(),
            TrackDecoder::Wav { .. } => true,
        }
    }

    pub fn from_wav(
        track_id: String,
        path: &Path,
        mix: MixFormat,
        start_secs: f64,
        lead_secs: f64,
    ) -> Result<Self> {
        let mut decoder = TrackDecoder::open_wav(path, mix)?;
        let actual_start = if start_secs > 0.0 {
            decoder.seek(start_secs)?
        } else {
            0.0
        };
        let duration = decoder.duration();
        let target_floats = ((mix.sample_rate as f64 * lead_secs) as usize) * mix.channels as usize;
        let mut lead_pcm = Vec::with_capacity(target_floats.max(4096));
        while lead_pcm.len() < target_floats {
            if !decoder.decode_next(&mut lead_pcm)? {
                break;
            }
        }
        Ok(Self {
            track_id,
            format: "local audio",
            title: None,
            artist: None,
            duration,
            lead_pcm,
            start_secs: actual_start,
            decoder,
            from_cache: false,
        })
    }

    pub fn from_mp4(
        track_id: String,
        stream: Arc<ActiveStream>,
        warm_aac: Option<AacDecoder>,
        mix: MixFormat,
        title: Option<String>,
        artist: Option<String>,
        meta_duration: Option<f64>,
        start_secs: f64,
        lead_secs: f64,
        from_cache: bool,
    ) -> Result<Self> {
        let aborted = Arc::new(AtomicBool::new(false));
        let mut decoder = TrackDecoder::open_mp4(stream, warm_aac, mix, aborted)?;
        let actual_start = if start_secs > 0.0 {
            decoder.seek(start_secs)?
        } else {
            0.0
        };
        let duration = if decoder.duration() > 0.0 {
            decoder.duration()
        } else {
            meta_duration.unwrap_or(0.0)
        };
        let target_floats =
            ((mix.sample_rate as f64 * lead_secs) as usize).max(1024) * mix.channels as usize;
        let mut lead_pcm = Vec::with_capacity(target_floats);
        while lead_pcm.len() < target_floats {
            if !decoder.decode_next(&mut lead_pcm)? {
                break;
            }
        }
        Ok(Self {
            track_id,
            format: "audio/mp4 (AAC)",
            title,
            artist,
            duration,
            lead_pcm,
            start_secs: actual_start,
            decoder,
            from_cache,
        })
    }
}

struct RingState {
    generation: u64,
    pcm: VecDeque<f32>,
    refill_at: usize,
    playing: bool,
    volume: f32,
    seek_base_secs: f64,
    rendered_frames: u64,
    duration_secs: f64,
    eof: bool,
    seeking: bool,
    started_notified: bool,
    ended_notified: bool,
    seek_request: Option<f64>,
    sleep_requested: bool,
    wake_requested: bool,
    keep_output_until: Option<Instant>,
    quit: bool,
    level: Arc<AtomicU32>,
}

pub struct AudioEngine {
    mix: MixFormat,
    warm_aac: Mutex<Option<AacDecoder>>,
    shared: Arc<(Mutex<RingState>, Condvar)>,
    tx: Sender<Message>,
    active_gen: Arc<AtomicU64>,
    feeder_abort: Arc<Mutex<Option<Arc<AtomicBool>>>>,
    feeder_stream: Arc<Mutex<Option<Arc<ActiveStream>>>>,
    render_handle: Option<JoinHandle<()>>,
    level: Arc<AtomicU32>,
}

impl AudioEngine {
    pub fn start(tx: Sender<Message>) -> Result<Self> {
        ensure_mf()?;
        let session = WasapiSession::open()?;
        let mix = session.mix;
        let warm_aac = AacDecoder::prewarm().ok();
        let level = Arc::new(AtomicU32::new(0));

        let shared = Arc::new((
            Mutex::new(RingState {
                generation: 0,
                pcm: VecDeque::with_capacity(mix.sample_rate as usize * mix.channels as usize * 2),
                // Let the decoder refill in batches while keeping over a second of audio ready.
                refill_at: mix.sample_rate as usize * mix.channels as usize * 5 / 4,
                playing: false,
                volume: 1.0,
                seek_base_secs: 0.0,
                rendered_frames: 0,
                duration_secs: 0.0,
                eof: false,
                seeking: false,
                started_notified: false,
                ended_notified: false,
                seek_request: None,
                sleep_requested: false,
                wake_requested: false,
                keep_output_until: None,
                quit: false,
                level: level.clone(),
            }),
            Condvar::new(),
        ));

        let active_gen = Arc::new(AtomicU64::new(0));
        let sh = Arc::clone(&shared);
        let tx_render = tx.clone();

        let render_handle = thread::Builder::new()
            .name("sona-wasapi".into())
            .spawn(move || {
                ensure_com_mta();
                let mut task_index = 0;
                let mmcss = unsafe { AvSetMmThreadCharacteristicsW(w!("Audio"), &mut task_index) };
                if mmcss.is_err() {
                    unsafe {
                        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
                    }
                }
                let mut sess_opt = Some(session);
                loop {
                    let generation = {
                        let mut g = sh.0.lock().unwrap();
                        loop {
                            if g.quit {
                                break None;
                            }
                            if g.sleep_requested {
                                g.sleep_requested = false;
                                g.keep_output_until = None;
                                sess_opt = None;
                                continue;
                            }
                            if g.wake_requested {
                                g.wake_requested = false;
                                if sess_opt.is_none() {
                                    drop(g);
                                    sess_opt = WasapiSession::open().ok();
                                    g = sh.0.lock().unwrap();
                                    continue;
                                }
                            }
                            let ready = g.playing
                                && (!g.pcm.is_empty()
                                    || g.eof
                                    || sess_opt.as_ref().is_some_and(|s| s.started));
                            if ready
                                || g.keep_output_until
                                    .is_some_and(|until| Instant::now() < until)
                            {
                                break Some(g.generation);
                            }
                            if let Some(s) = sess_opt.as_mut() {
                                s.stop();
                            }
                            g = sh.1.wait(g).unwrap();
                        }
                    };
                    let Some(generation) = generation else { break };
                    if sess_opt.is_none() {
                        sess_opt = WasapiSession::open().ok();
                    }
                    let Some(sess) = sess_opt.as_mut() else {
                        let _ = tx_render.send(Message::Engine(
                            generation,
                            EngineEvent::Failed("Audio output device unavailable".into()),
                        ));
                        let mut g = sh.0.lock().unwrap();
                        if g.generation == generation {
                            g.playing = false;
                            g.keep_output_until = None;
                        }
                        continue;
                    };

                    // Pre-fill hardware buffer before calling Start() so first sample plays immediately.
                    if !sess.started {
                        if sess
                            .queued_generation
                            .is_some_and(|queued| queued != generation)
                        {
                            unsafe {
                                let _ = sess.client.Reset();
                            }
                            sess.queued_generation = None;
                        }
                        fill_wasapi_buffer(sess, &sh, &tx_render);
                        if sess.start().is_err() {
                            sess_opt = WasapiSession::open().ok();
                            continue;
                        }
                    }

                    unsafe {
                        let _ = WaitForSingleObject(sess.event, 40);
                    }
                    fill_wasapi_buffer(sess, &sh, &tx_render);
                }
                drop(sess_opt);
                if let Ok(handle) = mmcss {
                    unsafe {
                        let _ = AvRevertMmThreadCharacteristics(handle);
                    }
                }
            })?;

        Ok(Self {
            mix,
            warm_aac: Mutex::new(warm_aac),
            shared,
            tx,
            active_gen,
            feeder_abort: Arc::new(Mutex::new(None)),
            feeder_stream: Arc::new(Mutex::new(None)),
            render_handle: Some(render_handle),
            level,
        })
    }

    pub fn mix_format(&self) -> MixFormat {
        self.mix
    }

    pub fn meter(&self) -> Arc<AtomicU32> {
        self.level.clone()
    }

    pub fn take_warm_aac(&self) -> Option<AacDecoder> {
        self.warm_aac.lock().unwrap().take()
    }

    pub fn replenish_warm_aac(&self) {
        let mut g = self.warm_aac.lock().unwrap();
        if g.is_none() {
            *g = AacDecoder::prewarm().ok();
        }
    }

    pub fn stop_and_clear(&self) {
        if let Some(ab) = self.feeder_abort.lock().unwrap().take() {
            ab.store(true, Ordering::Relaxed);
        }
        if let Some(st) = self.feeder_stream.lock().unwrap().take() {
            st.wake_waiters();
        }
        self.active_gen.fetch_add(1, Ordering::AcqRel);
        {
            let mut g = self.shared.0.lock().unwrap();
            if g.playing {
                g.keep_output_until = Some(Instant::now() + OUTPUT_KEEPALIVE);
            }
            g.generation = 0;
            g.playing = false;
            g.pcm.clear();
            g.eof = false;
            g.seeking = false;
            g.started_notified = false;
            g.ended_notified = false;
            g.seek_request = None;
            self.shared.1.notify_all();
        }
    }

    pub fn sleep(&self) {
        self.stop_and_clear();
        let mut g = self.shared.0.lock().unwrap();
        g.sleep_requested = true;
        self.shared.1.notify_all();
    }

    pub fn wake(&self) {
        let mut g = self.shared.0.lock().unwrap();
        g.wake_requested = true;
        g.keep_output_until = Some(Instant::now() + OUTPUT_KEEPALIVE);
        self.shared.1.notify_all();
    }

    pub fn set_volume(&self, v: f64) {
        let mut g = self.shared.0.lock().unwrap();
        g.volume = v.clamp(0.0, 1.0) as f32;
    }

    pub fn pause(&self) {
        let mut g = self.shared.0.lock().unwrap();
        g.playing = false;
        g.keep_output_until = None;
        self.shared.1.notify_all();
    }

    pub fn resume(&self) {
        let mut g = self.shared.0.lock().unwrap();
        g.wake_requested = true;
        g.playing = true;
        self.shared.1.notify_all();
    }

    pub fn position(&self) -> f64 {
        let g = self.shared.0.lock().unwrap();
        let pos = g.seek_base_secs + (g.rendered_frames as f64 / self.mix.sample_rate as f64);
        if g.duration_secs > 0.0 {
            pos.min(g.duration_secs)
        } else {
            pos
        }
    }

    pub fn seek(&self, target_secs: f64) {
        let mut g = self.shared.0.lock().unwrap();
        g.pcm.clear();
        g.seek_base_secs = target_secs.max(0.0);
        g.rendered_frames = 0;
        g.eof = false;
        g.seeking = true;
        g.ended_notified = false;
        g.seek_request = Some(target_secs.max(0.0));
        self.shared.1.notify_all();
    }

    pub fn start_prepared(
        &self,
        mut prepared: PreparedAudio,
        generation: u64,
        volume: f64,
        autoplay: bool,
    ) {
        self.stop_and_clear();
        self.active_gen.store(generation, Ordering::Release);

        let abort = Arc::new(AtomicBool::new(false));
        if let TrackDecoder::Mp4 {
            aborted, stream, ..
        } = &mut prepared.decoder
        {
            *aborted = Arc::clone(&abort);
            *self.feeder_stream.lock().unwrap() = Some(Arc::clone(stream));
        }
        *self.feeder_abort.lock().unwrap() = Some(Arc::clone(&abort));

        let old_pcm = {
            let mut g = self.shared.0.lock().unwrap();
            g.generation = generation;
            let old_pcm = std::mem::replace(&mut g.pcm, VecDeque::from(prepared.lead_pcm));
            g.playing = autoplay;
            g.volume = volume.clamp(0.0, 1.0) as f32;
            g.seek_base_secs = prepared.start_secs;
            g.rendered_frames = 0;
            g.duration_secs = prepared.duration;
            g.eof = false;
            g.seeking = false;
            g.started_notified = false;
            g.ended_notified = false;
            g.seek_request = None;
            g.wake_requested = true;
            self.shared.1.notify_all();
            old_pcm
        };
        drop(old_pcm);

        let _ = self.tx.send(Message::Engine(
            generation,
            EngineEvent::Opened {
                duration: (prepared.duration > 0.0).then_some(prepared.duration),
            },
        ));

        self.spawn_feeder(prepared.decoder, generation, abort);
    }

    /// Cold-start streaming directly from `ActiveStream` or WAV path, pushing the very first
    /// decoded PCM chunk into WASAPI immediately without waiting for a full lead-in buffer.
    pub fn start_cold_mp4(
        &self,
        stream: Arc<ActiveStream>,
        generation: u64,
        volume: f64,
        start_secs: f64,
        meta_duration: Option<f64>,
    ) {
        self.stop_and_clear();
        self.active_gen.store(generation, Ordering::Release);
        let abort = Arc::new(AtomicBool::new(false));
        *self.feeder_abort.lock().unwrap() = Some(Arc::clone(&abort));
        *self.feeder_stream.lock().unwrap() = Some(Arc::clone(&stream));

        {
            let mut g = self.shared.0.lock().unwrap();
            g.generation = generation;
            g.pcm.clear();
            g.playing = true;
            g.volume = volume.clamp(0.0, 1.0) as f32;
            g.seek_base_secs = start_secs.max(0.0);
            g.rendered_frames = 0;
            g.duration_secs = meta_duration.unwrap_or(0.0);
            g.eof = false;
            g.seeking = false;
            g.started_notified = false;
            g.ended_notified = false;
            g.seek_request = None;
            g.wake_requested = true;
            self.shared.1.notify_all();
        }

        let warm_aac = self.take_warm_aac();
        let mix = self.mix;
        let sh = Arc::clone(&self.shared);
        let tx = self.tx.clone();
        let active_gen = Arc::clone(&self.active_gen);
        let _ = thread::Builder::new()
            .name("sona-decode".into())
            .spawn(move || {
                ensure_com_mta();
                let mut decoder =
                    match TrackDecoder::open_mp4(stream, warm_aac, mix, Arc::clone(&abort)) {
                        Ok(d) => d,
                        Err(e) => {
                            if !abort.load(Ordering::Relaxed)
                                && active_gen.load(Ordering::Acquire) == generation
                            {
                                let _ = tx.send(Message::Engine(
                                    generation,
                                    EngineEvent::Failed(format!("{e:#}")),
                                ));
                            }
                            return;
                        }
                    };
                if start_secs > 0.0
                    && let Ok(actual) = decoder.seek(start_secs)
                {
                    let mut g = sh.0.lock().unwrap();
                    if g.generation == generation {
                        g.seek_base_secs = actual;
                    }
                }
                let dur = if decoder.duration() > 0.0 {
                    Some(decoder.duration())
                } else {
                    meta_duration
                };
                if let Some(d) = dur {
                    let mut g = sh.0.lock().unwrap();
                    if g.generation == generation {
                        g.duration_secs = d;
                    }
                }
                if !abort.load(Ordering::Relaxed)
                    && active_gen.load(Ordering::Acquire) == generation
                {
                    let _ = tx.send(Message::Engine(
                        generation,
                        EngineEvent::Opened { duration: dur },
                    ));
                }
                run_feeder_loop(decoder, generation, abort, sh, tx, active_gen, mix);
            });
    }

    pub fn start_cold_wav(&self, path: PathBuf, generation: u64, volume: f64, start_secs: f64) {
        self.stop_and_clear();
        self.active_gen.store(generation, Ordering::Release);
        let abort = Arc::new(AtomicBool::new(false));
        *self.feeder_abort.lock().unwrap() = Some(Arc::clone(&abort));

        {
            let mut g = self.shared.0.lock().unwrap();
            g.generation = generation;
            g.pcm.clear();
            g.playing = true;
            g.volume = volume.clamp(0.0, 1.0) as f32;
            g.seek_base_secs = start_secs.max(0.0);
            g.rendered_frames = 0;
            g.duration_secs = 0.0;
            g.eof = false;
            g.seeking = false;
            g.started_notified = false;
            g.ended_notified = false;
            g.seek_request = None;
            g.wake_requested = true;
            self.shared.1.notify_all();
        }

        let mix = self.mix;
        let sh = Arc::clone(&self.shared);
        let tx = self.tx.clone();
        let active_gen = Arc::clone(&self.active_gen);
        let _ = thread::Builder::new()
            .name("sona-decode".into())
            .spawn(move || {
                ensure_com_mta();
                let mut decoder = match TrackDecoder::open_wav(&path, mix) {
                    Ok(d) => d,
                    Err(e) => {
                        if !abort.load(Ordering::Relaxed)
                            && active_gen.load(Ordering::Acquire) == generation
                        {
                            let _ = tx.send(Message::Engine(
                                generation,
                                EngineEvent::Failed(format!("{e:#}")),
                            ));
                        }
                        return;
                    }
                };
                if start_secs > 0.0
                    && let Ok(actual) = decoder.seek(start_secs)
                {
                    let mut g = sh.0.lock().unwrap();
                    if g.generation == generation {
                        g.seek_base_secs = actual;
                    }
                }
                let dur = decoder.duration();
                {
                    let mut g = sh.0.lock().unwrap();
                    if g.generation == generation {
                        g.duration_secs = dur;
                    }
                }
                if !abort.load(Ordering::Relaxed)
                    && active_gen.load(Ordering::Acquire) == generation
                {
                    let _ = tx.send(Message::Engine(
                        generation,
                        EngineEvent::Opened {
                            duration: (dur > 0.0).then_some(dur),
                        },
                    ));
                }
                run_feeder_loop(decoder, generation, abort, sh, tx, active_gen, mix);
            });
    }

    fn spawn_feeder(&self, decoder: TrackDecoder, generation: u64, abort: Arc<AtomicBool>) {
        let sh = Arc::clone(&self.shared);
        let tx = self.tx.clone();
        let active_gen = Arc::clone(&self.active_gen);
        let mix = self.mix;
        let _ = thread::Builder::new()
            .name("sona-decode".into())
            .spawn(move || {
                ensure_com_mta();
                run_feeder_loop(decoder, generation, abort, sh, tx, active_gen, mix);
            });
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.stop_and_clear();
        {
            let mut g = self.shared.0.lock().unwrap();
            g.quit = true;
            self.shared.1.notify_all();
        }
        if let Some(h) = self.render_handle.take() {
            let _ = h.join();
        }
    }
}

fn run_feeder_loop(
    mut decoder: TrackDecoder,
    generation: u64,
    abort: Arc<AtomicBool>,
    sh: Arc<(Mutex<RingState>, Condvar)>,
    tx: Sender<Message>,
    active_gen: Arc<AtomicU64>,
    mix: MixFormat,
) {
    let high_water_floats = (mix.sample_rate as usize * 3 / 2) * mix.channels as usize;
    let mut tmp = Vec::with_capacity(8192);
    let mut tempo = crate::mixes::TempoAnalysis::new(mix.sample_rate, mix.channels);
    let mut refilling = true;
    'feed: loop {
        if abort.load(Ordering::Relaxed) || active_gen.load(Ordering::Acquire) != generation {
            break;
        }

        let seek_req = {
            let mut g = sh.0.lock().unwrap();
            loop {
                if g.quit || g.generation != generation {
                    break 'feed;
                }
                if let Some(target) = g.seek_request.take() {
                    refilling = true;
                    break Some(target);
                }
                if !g.eof
                    && (g.pcm.len() <= g.refill_at
                        || (refilling && g.pcm.len() < high_water_floats))
                {
                    refilling = true;
                    break None;
                }
                refilling = false;
                g = sh.1.wait(g).unwrap();
            }
        };

        if let Some(target) = seek_req {
            tempo.reset_window();
            match decoder.seek(target) {
                Ok(actual) => {
                    let mut g = sh.0.lock().unwrap();
                    if g.generation == generation {
                        g.seek_base_secs = actual;
                        g.rendered_frames = 0;
                        g.eof = false;
                        g.ended_notified = false;
                    }
                    let _ = tx.send(Message::Engine(generation, EngineEvent::Seeked(actual)));
                }
                Err(e) => {
                    let _ = tx.send(Message::Engine(
                        generation,
                        EngineEvent::Failed(format!("{e:#}")),
                    ));
                    break;
                }
            }
        }

        tmp.clear();
        match decoder.decode_next(&mut tmp) {
            Ok(true) => {
                if let Some(bpm) = tempo.observe(&tmp) {
                    let _ = tx.send(Message::Engine(generation, EngineEvent::Tempo(bpm)));
                }
                let mut g = sh.0.lock().unwrap();
                if g.generation != generation {
                    break;
                }
                // Drop stale samples if a seek arrived while decode_next was running.
                if g.seek_request.is_none() {
                    let needs_audio = g.playing && g.pcm.is_empty();
                    g.pcm.extend(tmp.iter().copied());
                    g.seeking = false;
                    if needs_audio && !g.pcm.is_empty() {
                        sh.1.notify_all();
                    }
                }
            }
            Ok(false) => {
                let mut g = sh.0.lock().unwrap();
                if g.generation == generation && g.seek_request.is_none() {
                    g.eof = true;
                    sh.1.notify_all();
                }
            }
            Err(e) => {
                if !abort.load(Ordering::Relaxed)
                    && active_gen.load(Ordering::Acquire) == generation
                {
                    let _ = tx.send(Message::Engine(
                        generation,
                        EngineEvent::Failed(format!("{e:#}")),
                    ));
                }
                break;
            }
        }
    }
}

fn fill_wasapi_buffer(
    sess: &mut WasapiSession,
    sh: &Arc<(Mutex<RingState>, Condvar)>,
    tx: &Sender<Message>,
) {
    let padding = sess.padding();
    let avail_frames = sess.buffer_frames.saturating_sub(padding);
    if avail_frames == 0 {
        return;
    }

    let ch = sess.mix.channels as usize;
    let mut g = sh.0.lock().unwrap();
    if !g.playing {
        g.level.store(0, Ordering::Relaxed);
        if g.keep_output_until
            .is_some_and(|until| Instant::now() < until)
        {
            sess.queue_silence(avail_frames);
        }
        return;
    }

    let generation = g.generation;
    let avail_pcm_frames = g.pcm.len() / ch;
    let take_frames = avail_frames.min(avail_pcm_frames as u32);
    let vol = g.volume;

    if take_frames > 0 {
        let energy_samples = g
            .pcm
            .iter()
            .take(take_frames as usize * ch)
            .step_by(ch.saturating_mul(8).max(1));
        let mut energy = 0.;
        let mut count = 0;
        for sample in energy_samples {
            energy += sample * sample;
            count += 1;
        }
        if count > 0 {
            let measured = ((energy / count as f32).sqrt() * 2.5).clamp(0., 1.);
            let previous = f32::from_bits(g.level.load(Ordering::Relaxed));
            g.level.store(
                (measured * 0.55 + previous * 0.45).to_bits(),
                Ordering::Relaxed,
            );
        }
        let take_floats = take_frames as usize * ch;
        unsafe {
            if let Ok(ptr) = sess.render.GetBuffer(take_frames) {
                let (first, second) = g.pcm.as_slices();
                let first = &first[..first.len().min(take_floats)];
                let second = &second[..take_floats - first.len()];
                if sess.mix.is_float && sess.mix.bits_per_sample == 32 {
                    let dst = std::slice::from_raw_parts_mut(ptr as *mut f32, take_floats);
                    if vol == 1. {
                        let (head, tail) = dst.split_at_mut(first.len());
                        head.copy_from_slice(first);
                        tail.copy_from_slice(second);
                    } else {
                        for (dst, sample) in dst.iter_mut().zip(first.iter().chain(second)) {
                            *dst = sample * vol;
                        }
                    }
                } else if sess.mix.bits_per_sample == 16 {
                    let dst = std::slice::from_raw_parts_mut(ptr as *mut i16, take_floats);
                    for (dst, sample) in dst.iter_mut().zip(first.iter().chain(second)) {
                        let sample = (sample * vol).clamp(-1.0, 1.0);
                        *dst = (sample * 32767.0) as i16;
                    }
                }
                let before = g.pcm.len();
                g.pcm.drain(..take_floats);
                let _ = sess.render.ReleaseBuffer(take_frames, 0);
                sess.queued_generation = Some(generation);
                g.rendered_frames += take_frames as u64;
                if !g.started_notified {
                    g.started_notified = true;
                    let _ = tx.send(Message::Engine(generation, EngineEvent::Playing));
                }
                if before > g.refill_at && g.pcm.len() <= g.refill_at {
                    sh.1.notify_all();
                }
            }
        }
    } else if g.eof && padding == 0 && !g.ended_notified {
        g.ended_notified = true;
        g.playing = false;
        g.keep_output_until = Some(Instant::now() + OUTPUT_KEEPALIVE);
        let _ = tx.send(Message::Engine(generation, EngineEvent::Ended));
    } else if !g.eof {
        g.level.store(0, Ordering::Relaxed);
        if g.started_notified && !g.seeking {
            g.started_notified = false;
            let _ = tx.send(Message::Engine(generation, EngineEvent::Buffering));
        }
        sess.queue_silence(avail_frames);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wasapi_and_aac_mft_prewarm_succeed() {
        ensure_com_mta();
        let aac = AacDecoder::prewarm();
        assert!(aac.is_ok(), "AacDecoder prewarm failed: {:?}", aac.err());
        let mut dec = aac.unwrap();
        // Configure AAC-LC 44.1kHz stereo (AudioSpecificConfig = [0x12, 0x10])
        let (rate, ch) = dec
            .configure(44_100, 2, &[0x12, 0x10])
            .expect("AAC configure");
        assert_eq!(rate, 44_100);
        assert_eq!(ch, 2);
    }

    #[test]
    fn resampler_upsamples_16k_mono_to_48k_stereo() {
        let mut r = Resampler::new(
            16_000,
            1,
            MixFormat {
                sample_rate: 48_000,
                channels: 2,
                is_float: true,
                bits_per_sample: 32,
            },
        );
        let input: Vec<f32> = (0..160).map(|i| i as f32 / 160.0).collect();
        let mut out = Vec::new();
        r.process(&input, &mut out);
        // 160 frames at 16k -> ~480 stereo frames -> ~960 floats
        assert!(out.len() >= 950 && out.len() <= 970, "got {}", out.len());
    }
}
