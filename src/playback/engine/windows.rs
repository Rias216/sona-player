use super::MixFormat;
use anyhow::{Result, bail};
use std::{mem::ManuallyDrop, sync::OnceLock};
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
                CMSAACDecMFT, IMFMediaBuffer, IMFMediaType, IMFSample, IMFTransform,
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
            LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
            Threading::{
                AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW,
                GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
                WaitForSingleObject,
            },
        },
    },
    core::{Interface, w},
};

pub(super) struct OutputThread(Option<HANDLE>);

impl OutputThread {
    pub(super) fn new() -> Self {
        initialize_decoder_thread();
        let mut task_index = 0;
        let mmcss = unsafe { AvSetMmThreadCharacteristicsW(w!("Audio"), &mut task_index) }.ok();
        if mmcss.is_none() {
            unsafe {
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
            }
        }
        Self(mmcss)
    }
}

impl Drop for OutputThread {
    fn drop(&mut self) {
        if let Some(handle) = self.0 {
            unsafe {
                let _ = AvRevertMmThreadCharacteristics(handle);
            }
        }
    }
}

fn media_foundation_available() -> bool {
    // mfplat.dll is delay-loaded so that the application can start on Windows
    // N editions without the Media Feature Pack.  Load it from System32 before
    // the first MF call: if it is missing we return a normal error instead of
    // triggering the delay-load failure exception.
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| unsafe {
        LoadLibraryExW(w!("mfplat.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).is_ok()
    })
}

pub(super) fn initialize_decoder() -> Result<()> {
    static INIT: OnceLock<Result<(), String>> = OnceLock::new();
    let res = INIT.get_or_init(|| {
        if !media_foundation_available() {
            return Err(
                "Windows Media Foundation is not installed. Install the Media Feature Pack \
                 (Windows N editions) or use a Windows edition that includes Media Foundation."
                    .to_string(),
            );
        }
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_LITE).map_err(|e| format!("MFStartup failed: {e}"))
        }
    });
    match res {
        Ok(()) => Ok(()),
        Err(msg) => bail!("{msg}"),
    }
}

pub(in crate::playback) fn initialize_decoder_thread() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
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

pub(super) struct Output {
    client: IAudioClient,
    render: IAudioRenderClient,
    event: HANDLE,
    buffer_frames: u32,
    pub(super) mix: MixFormat,
    pub(super) started: bool,
}

impl Output {
    pub(super) fn open() -> Result<Self> {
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
            })
        }
    }

    pub(super) fn start(&mut self) -> Result<()> {
        if !self.started {
            unsafe { self.client.Start()? };
            self.started = true;
        }
        Ok(())
    }

    pub(super) fn pause(&mut self) {
        if self.started {
            unsafe {
                let _ = self.client.Stop();
            }
            self.started = false;
        }
    }

    pub(super) fn queue_silence(&self, frames: u32) {
        unsafe {
            if self.render.GetBuffer(frames).is_ok() {
                let _ = self
                    .render
                    .ReleaseBuffer(frames, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32);
            }
        }
    }

    pub(super) fn available_frames(&self) -> u32 {
        self.buffer_frames.saturating_sub(self.padding())
    }

    pub(super) fn drained(&mut self) -> bool {
        self.padding() == 0
    }

    pub(super) fn write(&mut self, frames: u32, fill: impl FnOnce(*mut u8)) -> bool {
        unsafe {
            let Ok(ptr) = self.render.GetBuffer(frames) else {
                return false;
            };
            fill(ptr);
            self.render.ReleaseBuffer(frames, 0).is_ok()
        }
    }

    pub(super) fn reset(&mut self) {
        unsafe {
            let _ = self.client.Reset();
        }
    }

    pub(super) fn wait(&self) {
        unsafe {
            let _ = WaitForSingleObject(self.event, 40);
        }
    }

    fn padding(&self) -> u32 {
        unsafe { self.client.GetCurrentPadding().unwrap_or(0) }
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        self.pause();
        unsafe {
            let _ = CloseHandle(self.event);
        }
    }
}

pub struct AacDecoder {
    mft: IMFTransform,
    in_sample: IMFSample,
    in_buf: IMFMediaBuffer,
    in_buf_cap: u32,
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
        initialize_decoder()?;
        unsafe {
            let mft: IMFTransform = CoCreateInstance(&CMSAACDecMFT, None, CLSCTX_INPROC_SERVER)?;
            let in_buf_cap = 4096u32;
            let in_sample = MFCreateSample()?;
            let in_buf = MFCreateMemoryBuffer(in_buf_cap)?;
            in_sample.AddBuffer(&in_buf)?;
            let out_sample = MFCreateSample()?;
            let buf = MFCreateMemoryBuffer(65_536)?;
            out_sample.AddBuffer(&buf)?;
            Ok(Self {
                mft,
                in_sample,
                in_buf,
                in_buf_cap,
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
        initialize_decoder_thread();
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
        let len = aac_bytes.len() as u32;
        unsafe {
            if len > self.in_buf_cap {
                let new_cap = len.next_power_of_two().max(4096);
                let new_buf = MFCreateMemoryBuffer(new_cap)?;
                self.in_sample.RemoveAllBuffers()?;
                self.in_sample.AddBuffer(&new_buf)?;
                self.in_buf = new_buf;
                self.in_buf_cap = new_cap;
            }
            let mut ptr = std::ptr::null_mut();
            self.in_buf.Lock(&mut ptr, None, None)?;
            std::ptr::copy_nonoverlapping(aac_bytes.as_ptr(), ptr, aac_bytes.len());
            self.in_buf.Unlock()?;
            self.in_buf.SetCurrentLength(len)?;

            self.mft.ProcessInput(0, &self.in_sample, 0)?;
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
