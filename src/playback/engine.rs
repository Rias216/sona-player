use super::{
    mp4::{
        FragmentSample, MoovInfo, SidxEntry, parse_box_header, parse_moof_and_mdat, parse_sidx,
        try_parse_moov,
    },
    player::Message,
    stream::ActiveStream,
};
use crate::library::{EQ_FREQS, EqualizerPreferences};
use anyhow::{Context, Result, bail, ensure};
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

const WAVE_FORMAT_PCM: u16 = 1;
const OUTPUT_KEEPALIVE: Duration = Duration::from_secs(1);
const MAX_EQ_CHANNELS: usize = 8;

#[derive(Clone, Copy, Debug)]
struct BiquadCoeffs {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl Default for BiquadCoeffs {
    fn default() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
        }
    }
}

impl BiquadCoeffs {
    fn for_band(band: usize, gain_db: f32, sample_rate: f32) -> Self {
        let gain_db = gain_db.clamp(-12.0, 12.0);
        if gain_db.abs() < 0.01 || sample_rate <= 0.0 {
            return Self::default();
        }
        let freq = EQ_FREQS[band].min(sample_rate * 0.45).max(10.0);
        let a = 10.0_f32.powf(gain_db / 40.0);
        let w0 = std::f32::consts::TAU * freq / sample_rate;
        let (sin_w0, cos_w0) = w0.sin_cos();

        if band == 0 {
            let alpha = sin_w0 * std::f32::consts::FRAC_1_SQRT_2;
            let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
            let a0 = (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
            Self {
                b0: (a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha)) / a0,
                b1: (2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0)) / a0,
                b2: (a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha)) / a0,
                a1: (-2.0 * ((a - 1.0) + (a + 1.0) * cos_w0)) / a0,
                a2: ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha) / a0,
            }
        } else if band == 5 {
            let alpha = sin_w0 * std::f32::consts::FRAC_1_SQRT_2;
            let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
            let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
            Self {
                b0: (a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha)) / a0,
                b1: (-2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0)) / a0,
                b2: (a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha)) / a0,
                a1: (2.0 * ((a - 1.0) - (a + 1.0) * cos_w0)) / a0,
                a2: ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha) / a0,
            }
        } else {
            const Q: f32 = 1.0;
            let alpha = sin_w0 / (2.0 * Q);
            let a0 = 1.0 + alpha / a;
            Self {
                b0: (1.0 + alpha * a) / a0,
                b1: (-2.0 * cos_w0) / a0,
                b2: (1.0 - alpha * a) / a0,
                a1: (-2.0 * cos_w0) / a0,
                a2: (1.0 - alpha / a) / a0,
            }
        }
    }

    fn mag_sq_at(self, cos_w: f32, cos_2w: f32, sin_w: f32, sin_2w: f32) -> f32 {
        let num_re = self.b0 + self.b1 * cos_w + self.b2 * cos_2w;
        let num_im = -self.b1 * sin_w - self.b2 * sin_2w;
        let den_re = 1.0 + self.a1 * cos_w + self.a2 * cos_2w;
        let den_im = -self.a1 * sin_w - self.a2 * sin_2w;
        let den = (den_re * den_re + den_im * den_im).max(1e-12);
        (num_re * num_re + num_im * num_im) / den
    }
}

/// Evaluates the combined equalizer frequency response (in dB) at `freq_hz`.
pub fn eq_magnitude_db(eq: &EqualizerPreferences, freq_hz: f32, sample_rate: f32) -> f32 {
    if !eq.enabled {
        return 0.0;
    }
    let w = std::f32::consts::TAU * freq_hz.clamp(10.0, sample_rate * 0.49) / sample_rate;
    let (sin_w, cos_w) = w.sin_cos();
    let (sin_2w, cos_2w) = (2.0 * w).sin_cos();
    let mut mag_sq = 1.0_f32;
    for (band, &gain) in eq.bands.iter().enumerate() {
        let coeffs = BiquadCoeffs::for_band(band, gain, sample_rate);
        mag_sq *= coeffs.mag_sq_at(cos_w, cos_2w, sin_w, sin_2w);
    }
    10.0 * mag_sq.max(1e-12).log10() + eq.preamp_db.clamp(-12.0, 6.0)
}

#[derive(Default)]
struct EqProcessor {
    version: u64,
    active: bool,
    preamp: f32,
    coeffs: [BiquadCoeffs; 6],
    state: [[[f32; 2]; 6]; MAX_EQ_CHANNELS],
}

impl EqProcessor {
    fn reset(&mut self) {
        self.state = [[[0.0; 2]; 6]; MAX_EQ_CHANNELS];
    }

    fn update(&mut self, eq: &EqualizerPreferences, sample_rate: f32, version: u64) {
        self.version = version;
        let has_bands = eq.bands.iter().any(|&g| g.abs() >= 0.01);
        let preamp_db = eq.preamp_db.clamp(-12.0, 6.0);
        self.active = eq.enabled && (has_bands || preamp_db.abs() >= 0.01);
        if !self.active {
            self.preamp = 1.0;
            self.coeffs = [BiquadCoeffs::default(); 6];
            return;
        }
        for (band, &gain) in eq.bands.iter().enumerate() {
            self.coeffs[band] = BiquadCoeffs::for_band(band, gain, sample_rate);
        }
        let max_boost = eq.bands.iter().copied().fold(0.0_f32, f32::max);
        let auto_trim = if eq.auto_headroom {
            max_boost * 0.75
        } else {
            0.0
        };
        self.preamp = 10.0_f32.powf((preamp_db - auto_trim) / 20.0);
    }

    #[inline]
    fn process_sample(&mut self, channel: usize, sample: f32) -> f32 {
        if !self.active || channel >= MAX_EQ_CHANNELS {
            return sample;
        }
        let mut x = sample * self.preamp;
        let ch_state = &mut self.state[channel];
        for (band, coeffs) in self.coeffs.iter().enumerate() {
            let z = &mut ch_state[band];
            let y = coeffs.b0 * x + z[0];
            z[0] = coeffs.b1 * x - coeffs.a1 * y + z[1];
            z[1] = coeffs.b2 * x - coeffs.a2 * y;
            x = y;
        }
        // Soft-knee limiter above 0.96 keeps boosted peaks clean instead of hard-clipping.
        let ax = x.abs();
        if ax > 0.96 {
            let excess = ax - 0.96;
            x = x.signum() * (0.96 + 0.04 * (excess / (0.04 + excess)));
        }
        x
    }

    pub(crate) fn process_slice(&mut self, channels: usize, samples: &mut [f32]) {
        if !self.active || channels == 0 || samples.is_empty() {
            return;
        }
        let mut active = [0usize; 6];
        let mut active_len = 0usize;
        for (i, c) in self.coeffs.iter().enumerate() {
            if c.b0 != 1.0 || c.b1 != 0.0 || c.b2 != 0.0 || c.a1 != 0.0 || c.a2 != 0.0 {
                active[active_len] = i;
                active_len += 1;
            }
        }
        if channels == 2 && active_len == 6 {
            #[cfg(target_arch = "x86_64")]
            {
                self.process_stereo_all6_sse2(samples);
                return;
            }
        }
        if channels == 2 {
            let preamp = self.preamp;
            let bands = &active[..active_len];
            for pair in samples.chunks_exact_mut(2) {
                let mut xl = pair[0] * preamp;
                let mut xr = pair[1] * preamp;
                for &band in bands {
                    let c = self.coeffs[band];
                    let zl = &mut self.state[0][band];
                    let yl = c.b0 * xl + zl[0];
                    zl[0] = c.b1 * xl - c.a1 * yl + zl[1];
                    zl[1] = c.b2 * xl - c.a2 * yl;
                    xl = yl;

                    let zr = &mut self.state[1][band];
                    let yr = c.b0 * xr + zr[0];
                    zr[0] = c.b1 * xr - c.a1 * yr + zr[1];
                    zr[1] = c.b2 * xr - c.a2 * yr;
                    xr = yr;
                }
                let al = xl.abs();
                if al > 0.96 {
                    let excess = al - 0.96;
                    xl = xl.signum() * (0.96 + 0.04 * (excess / (0.04 + excess)));
                }
                pair[0] = xl;

                let ar = xr.abs();
                if ar > 0.96 {
                    let excess = ar - 0.96;
                    xr = xr.signum() * (0.96 + 0.04 * (excess / (0.04 + excess)));
                }
                pair[1] = xr;
            }
            return;
        }
        for (i, s) in samples.iter_mut().enumerate() {
            *s = self.process_sample(i % channels, *s);
        }
    }

    #[cfg(target_arch = "x86_64")]
    fn process_stereo_all6_sse2(&mut self, samples: &mut [f32]) {
        #[inline]
        unsafe fn step(
            x: std::arch::x86_64::__m128,
            b0: std::arch::x86_64::__m128,
            b1: std::arch::x86_64::__m128,
            b2: std::arch::x86_64::__m128,
            a1: std::arch::x86_64::__m128,
            a2: std::arch::x86_64::__m128,
            z0: &mut std::arch::x86_64::__m128,
            z1: &mut std::arch::x86_64::__m128,
        ) -> std::arch::x86_64::__m128 {
            unsafe {
                use std::arch::x86_64::*;
                let y = _mm_add_ps(_mm_mul_ps(b0, x), *z0);
                *z0 = _mm_add_ps(_mm_sub_ps(_mm_mul_ps(b1, x), _mm_mul_ps(a1, y)), *z1);
                *z1 = _mm_sub_ps(_mm_mul_ps(b2, x), _mm_mul_ps(a2, y));
                y
            }
        }
        unsafe {
            use std::arch::x86_64::*;
            let preamp = _mm_set1_ps(self.preamp);
            let thresh = _mm_set1_ps(0.96);
            let sign_mask = _mm_set1_ps(-0.0);
            let c0 = self.coeffs[0];
            let c1 = self.coeffs[1];
            let c2 = self.coeffs[2];
            let c3 = self.coeffs[3];
            let c4 = self.coeffs[4];
            let c5 = self.coeffs[5];
            let (b0_0, b1_0, b2_0, a1_0, a2_0) = (_mm_set1_ps(c0.b0), _mm_set1_ps(c0.b1), _mm_set1_ps(c0.b2), _mm_set1_ps(c0.a1), _mm_set1_ps(c0.a2));
            let (b0_1, b1_1, b2_1, a1_1, a2_1) = (_mm_set1_ps(c1.b0), _mm_set1_ps(c1.b1), _mm_set1_ps(c1.b2), _mm_set1_ps(c1.a1), _mm_set1_ps(c1.a2));
            let (b0_2, b1_2, b2_2, a1_2, a2_2) = (_mm_set1_ps(c2.b0), _mm_set1_ps(c2.b1), _mm_set1_ps(c2.b2), _mm_set1_ps(c2.a1), _mm_set1_ps(c2.a2));
            let (b0_3, b1_3, b2_3, a1_3, a2_3) = (_mm_set1_ps(c3.b0), _mm_set1_ps(c3.b1), _mm_set1_ps(c3.b2), _mm_set1_ps(c3.a1), _mm_set1_ps(c3.a2));
            let (b0_4, b1_4, b2_4, a1_4, a2_4) = (_mm_set1_ps(c4.b0), _mm_set1_ps(c4.b1), _mm_set1_ps(c4.b2), _mm_set1_ps(c4.a1), _mm_set1_ps(c4.a2));
            let (b0_5, b1_5, b2_5, a1_5, a2_5) = (_mm_set1_ps(c5.b0), _mm_set1_ps(c5.b1), _mm_set1_ps(c5.b2), _mm_set1_ps(c5.a1), _mm_set1_ps(c5.a2));

            let mut z0_0 = _mm_set_ps(0., 0., self.state[1][0][0], self.state[0][0][0]);
            let mut z1_0 = _mm_set_ps(0., 0., self.state[1][0][1], self.state[0][0][1]);
            let mut z0_1 = _mm_set_ps(0., 0., self.state[1][1][0], self.state[0][1][0]);
            let mut z1_1 = _mm_set_ps(0., 0., self.state[1][1][1], self.state[0][1][1]);
            let mut z0_2 = _mm_set_ps(0., 0., self.state[1][2][0], self.state[0][2][0]);
            let mut z1_2 = _mm_set_ps(0., 0., self.state[1][2][1], self.state[0][2][1]);
            let mut z0_3 = _mm_set_ps(0., 0., self.state[1][3][0], self.state[0][3][0]);
            let mut z1_3 = _mm_set_ps(0., 0., self.state[1][3][1], self.state[0][3][1]);
            let mut z0_4 = _mm_set_ps(0., 0., self.state[1][4][0], self.state[0][4][0]);
            let mut z1_4 = _mm_set_ps(0., 0., self.state[1][4][1], self.state[0][4][1]);
            let mut z0_5 = _mm_set_ps(0., 0., self.state[1][5][0], self.state[0][5][0]);
            let mut z1_5 = _mm_set_ps(0., 0., self.state[1][5][1], self.state[0][5][1]);

            for pair in samples.chunks_exact_mut(2) {
                let mut x = _mm_mul_ps(_mm_set_ps(0., 0., pair[1], pair[0]), preamp);
                x = step(x, b0_0, b1_0, b2_0, a1_0, a2_0, &mut z0_0, &mut z1_0);
                x = step(x, b0_1, b1_1, b2_1, a1_1, a2_1, &mut z0_1, &mut z1_1);
                x = step(x, b0_2, b1_2, b2_2, a1_2, a2_2, &mut z0_2, &mut z1_2);
                x = step(x, b0_3, b1_3, b2_3, a1_3, a2_3, &mut z0_3, &mut z1_3);
                x = step(x, b0_4, b1_4, b2_4, a1_4, a2_4, &mut z0_4, &mut z1_4);
                x = step(x, b0_5, b1_5, b2_5, a1_5, a2_5, &mut z0_5, &mut z1_5);

                let abs_x = _mm_andnot_ps(sign_mask, x);
                let over = _mm_movemask_ps(_mm_cmpgt_ps(abs_x, thresh));
                let mut out = [0f32; 4];
                _mm_storeu_ps(out.as_mut_ptr(), x);
                if (over & 3) == 0 {
                    pair[0] = out[0];
                    pair[1] = out[1];
                } else {
                    let mut xl = out[0];
                    let al = xl.abs();
                    if al > 0.96 {
                        let excess = al - 0.96;
                        xl = xl.signum() * (0.96 + 0.04 * (excess / (0.04 + excess)));
                    }
                    let mut xr = out[1];
                    let ar = xr.abs();
                    if ar > 0.96 {
                        let excess = ar - 0.96;
                        xr = xr.signum() * (0.96 + 0.04 * (excess / (0.04 + excess)));
                    }
                    pair[0] = xl;
                    pair[1] = xr;
                }
            }
            let z0 = [z0_0, z0_1, z0_2, z0_3, z0_4, z0_5];
            let z1 = [z1_0, z1_1, z1_2, z1_3, z1_4, z1_5];
            for b in 0..6 {
                let mut s0 = [0f32; 4];
                let mut s1 = [0f32; 4];
                _mm_storeu_ps(s0.as_mut_ptr(), z0[b]);
                _mm_storeu_ps(s1.as_mut_ptr(), z1[b]);
                self.state[0][b][0] = s0[0];
                self.state[1][b][0] = s0[1];
                self.state[0][b][1] = s1[0];
                self.state[1][b][1] = s1[1];
            }
        }
    }
}

#[derive(Clone)]
pub enum EngineEvent {
    Opened { duration: Option<f64> },
    Playing,
    Buffering,
    Seeked(f64),
    Tempo(f32),
    BlendReady,
    Ended,
    Failed(String),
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

/// Exercise the actual OS decoder, rather than only checking DLL presence.
pub(crate) fn check_media_foundation() -> Result<()> {
    let mut decoder = AacDecoder::prewarm()?;
    decoder
        .configure(44_100, 2, &[0x12, 0x10])
        .context("configuring Windows AAC-LC decoder")?;
    Ok(())
}

fn ensure_mf() -> Result<()> {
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
    eq: EqProcessor,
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
                eq: EqProcessor::default(),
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
        ensure_mf()?;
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
        let src_ch = self.src_ch as usize;
        let src_frames = src.len() / src_ch;
        if src_frames == 0 {
            return;
        }
        if self.src_rate == self.dst_rate && self.src_ch == self.dst_ch {
            out.extend_from_slice(src);
            return;
        }
        let expected_out_frames =
            ((src_frames as f64 * self.dst_rate as f64 / self.src_rate as f64).ceil() as usize) + 2;
        out.reserve(expected_out_frames * self.dst_ch as usize);
        if self.src_rate == self.dst_rate {
            if self.src_ch == 1 && self.dst_ch == 2 {
                for &s in src {
                    out.push(s);
                    out.push(s);
                }
            } else {
                for f in 0..src_frames {
                    Self::push_dst(out, self.dst_ch, Self::sample_stereo(src, self.src_ch, f));
                }
            }
            return;
        }

        let step = self.src_rate as f64 / self.dst_rate as f64;
        if !self.has_prev {
            self.prev = Self::sample_stereo(src, self.src_ch, 0);
            self.has_prev = true;
            self.phase = 0.0;
        }

        if self.src_ch == 2 && self.dst_ch == 2 {
            let last_idx = src_frames - 1;
            let frames_f64 = src_frames as f64;
            while self.phase < 1.0 && self.phase < frames_f64 {
                let frac = self.phase as f32;
                let a = self.prev;
                let b = [src[0], src[1]];
                out.push(a[0] + (b[0] - a[0]) * frac);
                out.push(a[1] + (b[1] - a[1]) * frac);
                self.phase += step;
            }
            while self.phase < frames_f64 {
                let idx = self.phase as usize;
                let frac = (self.phase - idx as f64) as f32;
                let a_base = (idx - 1).min(last_idx) * 2;
                let b_base = idx.min(last_idx) * 2;
                let a0 = src[a_base];
                let a1 = src[a_base + 1];
                out.push(a0 + (src[b_base] - a0) * frac);
                out.push(a1 + (src[b_base + 1] - a1) * frac);
                self.phase += step;
            }
            let tail = last_idx * 2;
            self.prev = [src[tail], src[tail + 1]];
            self.phase -= frames_f64;
            return;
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
    file: std::io::BufReader<File>,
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
            file: std::io::BufReader::with_capacity(64 * 1024, file),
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
                out.reserve(aligned / 4);
                for ch in raw[..aligned].chunks_exact(4) {
                    out.push(f32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]));
                }
            }
            (false, 16) => {
                const INV_I16: f32 = 1.0 / 32768.0;
                out.reserve(aligned / 2);
                for ch in raw[..aligned].chunks_exact(2) {
                    let s = i16::from_le_bytes([ch[0], ch[1]]);
                    out.push(f32::from(s) * INV_I16);
                }
            }
            (false, 24) => {
                const INV_I24: f32 = 1.0 / 8_388_608.0;
                out.reserve(aligned / 3);
                for ch in raw[..aligned].chunks_exact(3) {
                    let val =
                        ((ch[0] as i32) << 8 | (ch[1] as i32) << 16 | (ch[2] as i32) << 24) >> 8;
                    out.push(val as f32 * INV_I24);
                }
            }
            (false, 32) => {
                const INV_I32: f32 = 1.0 / 2_147_483_648.0;
                out.reserve(aligned / 4);
                for ch in raw[..aligned].chunks_exact(4) {
                    let s = i32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]);
                    out.push(s as f32 * INV_I32);
                }
            }
            (false, 8) => {
                const INV_I8: f32 = 1.0 / 128.0;
                out.reserve(aligned);
                for &b in &raw[..aligned] {
                    out.push((b as f32 - 128.0) * INV_I8);
                }
            }
            _ => bail!("Unsupported WAV bit depth {}", self.bits_per_sample),
        }
        Ok(true)
    }
}

pub struct StreamCache {
    buf: Vec<u8>,
    offset: u64,
}

impl StreamCache {
    fn new() -> Self {
        Self {
            buf: Vec::with_capacity(64 * 1024),
            offset: 0,
        }
    }

    fn read_slice(
        &mut self,
        stream: &Arc<ActiveStream>,
        pos: u64,
        want: usize,
        aborted: &AtomicBool,
    ) -> Result<&[u8]> {
        let end = self.offset + self.buf.len() as u64;
        if pos >= self.offset && pos.saturating_add(want as u64) <= end {
            let rel = (pos - self.offset) as usize;
            return Ok(&self.buf[rel..rel + want]);
        }
        self.buf.clear();
        self.offset = pos;
        let fetch_target = want.max(64 * 1024);
        while self.buf.len() < fetch_target {
            let read_pos = pos + self.buf.len() as u64;
            let n = stream.read_into(
                read_pos,
                fetch_target - self.buf.len(),
                aborted,
                &mut self.buf,
            )?;
            if n == 0 {
                break;
            }
            if self.buf.len() >= want {
                // Keep whatever contiguous chunk `read_into` delivered without forcing extra waits.
                break;
            }
        }
        let avail = self.buf.len().min(want);
        Ok(&self.buf[..avail])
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
        cache: StreamCache,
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
        profile_scope!("open_wav");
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
        profile_scope!("open_mp4");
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
            cache: StreamCache::new(),
            skip_until_secs: None,
            aborted,
        })
    }

    pub fn seek(&mut self, target_secs: f64) -> Result<f64> {
        match self {
            TrackDecoder::Wav {
                reader, resampler, ..
            } => {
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
        profile_scope!("decode_next");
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
                cache,
                priming_remaining,
                skip_until_secs,
                aborted,
                ..
            } => {
                raw_pcm.clear();
                loop {
                    while let Some(sample) = pending_samples.pop_front() {
                        let sample_bytes = cache.read_slice(
                            stream,
                            sample.file_offset,
                            sample.size as usize,
                            aborted,
                        )?;
                        if sample_bytes.is_empty() {
                            break;
                        }
                        let sample_pts_secs = sample.pts_ticks as f64 / moov.timescale as f64;
                        aac.decode_frame(sample_bytes, raw_pcm)?;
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
                        let box_start = *file_cursor;
                        let hdr_bytes = cache.read_slice(stream, box_start, 16, aborted)?;
                        let Some((hdr, sz)) = parse_box_header(hdr_bytes) else {
                            let _ = aac.drain(raw_pcm);
                            if !raw_pcm.is_empty() {
                                resampler.process(raw_pcm, out_mix_pcm);
                                return Ok(true);
                            }
                            return Ok(false);
                        };
                        let is_moof = &hdr_bytes[4..8] == b"moof";
                        let box_end = box_start + sz as u64;
                        if is_moof {
                            let moof_info = {
                                let moof_bytes =
                                    cache.read_slice(stream, box_start, sz, aborted)?;
                                parse_moof_and_mdat(
                                    moof_bytes.get(hdr..).context("Incomplete MP4 moof")?,
                                    box_start,
                                    box_end,
                                    moov.default_sample_duration,
                                    moov.default_sample_size,
                                )?
                            };
                            let mdat_hdr = cache.read_slice(stream, box_end, 16, aborted)?;
                            *file_cursor = match parse_box_header(mdat_hdr) {
                                Some((_, size)) if &mdat_hdr[4..8] == b"mdat" => {
                                    box_end + size as u64
                                }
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

pub(crate) const WAVEFORM_BARS: usize = 96;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Waveform {
    pub duration_ms: u32,
    pub peaks: Vec<u8>,
}

impl Waveform {
    pub(crate) const MIX: MixFormat = MixFormat {
        sample_rate: 8_000,
        channels: 2,
        is_float: true,
        bits_per_sample: 32,
    };

    pub(crate) fn decode(mut decoder: TrackDecoder, aborted: &AtomicBool) -> Result<Self> {
        // Measure 20 ms windows of centered, vocal-band energy with a little
        // full-band stereo energy to keep instrumental passages visible.
        let rate = Self::MIX.sample_rate as usize;
        let channels = Self::MIX.channels as usize;
        let bucket_frames = rate / 50;
        let pole = |hz: f32| 1. - (-std::f32::consts::TAU * hz / rate as f32).exp();
        let bass_pole = pole(240.);
        let vocal_pole = pole(2_800.);
        let (mut bass, mut vocal, mut energy) = (0_f32, 0_f32, 0_f32);
        let (mut frames, mut buffered) = (0_usize, 0_usize);
        let mut buckets = Vec::new();
        let mut pcm = Vec::new();
        loop {
            ensure!(!aborted.load(Ordering::Relaxed), "Waveform cancelled");
            pcm.clear();
            if !decoder.decode_next(&mut pcm)? {
                break;
            }
            let mut remaining = pcm.as_slice();
            while remaining.len() >= channels {
                let count = (remaining.len() / channels).min(bucket_frames - buffered);
                let (window, rest) = remaining.split_at(count * channels);
                for frame in window.chunks_exact(channels) {
                    let (left, right) = (frame[0], frame[1]);
                    let mid = (left + right) * 0.5;
                    bass += bass_pole * (mid - bass);
                    vocal += vocal_pole * (mid - bass - vocal);
                    energy += vocal * vocal + 0.04 * (left * left + right * right);
                }
                remaining = rest;
                frames += count;
                buffered += count;
                if buffered == bucket_frames {
                    buckets.push(energy / bucket_frames as f32);
                    energy = 0.;
                    buffered = 0;
                }
            }
        }
        ensure!(frames > 0, "The song contained no decoded audio");
        if buffered > 0 {
            buckets.push(energy / buffered as f32);
        }
        let duration_ms = (frames as u64 * 1_000 / rate as u64).max(1);
        ensure!(
            duration_ms <= crate::social::MAX_DURATION_MS,
            "Audio is too long"
        );
        let levels: Vec<_> = (0..WAVEFORM_BARS)
            .map(|index| {
                let first = index * buckets.len() / WAVEFORM_BARS;
                let last = ((index + 1) * buckets.len() / WAVEFORM_BARS).max(first + 1);
                let windows = &buckets[first..last];
                let (sum, strongest) = windows
                    .iter()
                    .fold((0., 0_f32), |(sum, strongest), &energy| {
                        (sum + energy, strongest.max(energy))
                    });
                (0.82 * sum / windows.len() as f32 + 0.18 * strongest).sqrt()
            })
            .collect();
        // Use the song's typical quiet and loud passages as references so
        // heavily mastered tracks still show changes in the arrangement.
        let mut active: Vec<_> = levels
            .iter()
            .copied()
            .filter(|&level| level > 0.004)
            .collect();
        active.sort_unstable_by(f32::total_cmp);
        let loud = active
            .get(active.len() * 94 / 100)
            .copied()
            .unwrap_or(0.)
            .max(0.08);
        let soft = active.get(active.len() / 5).copied().unwrap_or(0.);
        let contrast = ((loud - soft) / (loud * 0.20)).clamp(0., 1.);
        let floor = (0.78 * soft * contrast).min(0.74 * loud);
        let headroom = active.last().copied().unwrap_or(loud) - loud;
        let reserve = (headroom / loud).clamp(0., 0.05);
        let peaks = levels
            .into_iter()
            .map(|level| {
                let quiet = 0.10 * (level / floor.max(0.004)).min(1.);
                let body = ((level - floor) / (loud - floor)).clamp(0., 1.).powf(0.88);
                let peak = ((level - loud) / headroom.max(0.01)).clamp(0., 1.);
                ((quiet + (1. - reserve - quiet) * body + reserve * peak) * 255.).round() as u8
            })
            .collect();
        Ok(Self {
            duration_ms: duration_ms as u32,
            peaks,
        })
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
    pub loudness_db: Option<f32>,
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
            loudness_db: None,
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
            loudness_db: None,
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
    blend_frames: usize,
    blend_notified: bool,
    playing: bool,
    volume: f32,
    seek_base_secs: f64,
    rendered_frames: u64,
    // Audio submitted for this source, independent of seeks and media position.
    listening_frames: u64,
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
    eq: EqualizerPreferences,
    eq_version: u64,
}

enum DecodeJob {
    Prepared {
        decoder: TrackDecoder,
        generation: u64,
        abort: Arc<AtomicBool>,
    },
    ColdMp4 {
        stream: Arc<ActiveStream>,
        warm_aac: Option<AacDecoder>,
        generation: u64,
        start_secs: f64,
        meta_duration: Option<f64>,
        abort: Arc<AtomicBool>,
    },
    ColdWav {
        path: PathBuf,
        generation: u64,
        start_secs: f64,
        abort: Arc<AtomicBool>,
    },
    Quit,
}

pub struct AudioEngine {
    mix: MixFormat,
    warm_aac: Mutex<Option<AacDecoder>>,
    shared: Arc<(Mutex<RingState>, Condvar)>,
    tx: Sender<Message>,
    active_gen: Arc<AtomicU64>,
    feeder_abort: Arc<Mutex<Option<Arc<AtomicBool>>>>,
    feeder_stream: Arc<Mutex<Option<Arc<ActiveStream>>>>,
    decode_tx: Sender<DecodeJob>,
    decode_handle: Option<JoinHandle<()>>,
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
                blend_frames: 0,
                blend_notified: false,
                playing: false,
                volume: 1.0,
                seek_base_secs: 0.0,
                rendered_frames: 0,
                listening_frames: 0,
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
                eq: EqualizerPreferences::default(),
                eq_version: 0,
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

        let (decode_tx, decode_rx) = std::sync::mpsc::channel::<DecodeJob>();
        let decode_sh = Arc::clone(&shared);
        let decode_reply = tx.clone();
        let decode_gen = Arc::clone(&active_gen);
        let decode_handle = thread::Builder::new()
            .name("sona-decode".into())
            .spawn(move || {
                ensure_com_mta();
                while let Ok(job) = decode_rx.recv() {
                    match job {
                        DecodeJob::Quit => break,
                        DecodeJob::Prepared {
                            decoder,
                            generation,
                            abort,
                        } => {
                            run_feeder_loop(
                                decoder,
                                generation,
                                abort,
                                Arc::clone(&decode_sh),
                                decode_reply.clone(),
                                Arc::clone(&decode_gen),
                                mix,
                            );
                        }
                        DecodeJob::ColdMp4 {
                            stream,
                            warm_aac,
                            generation,
                            start_secs,
                            meta_duration,
                            abort,
                        } => {
                            if abort.load(Ordering::Relaxed)
                                || decode_gen.load(Ordering::Acquire) != generation
                            {
                                continue;
                            }
                            let mut decoder = match TrackDecoder::open_mp4(
                                stream,
                                warm_aac,
                                mix,
                                Arc::clone(&abort),
                            ) {
                                Ok(d) => d,
                                Err(e) => {
                                    if !abort.load(Ordering::Relaxed)
                                        && decode_gen.load(Ordering::Acquire) == generation
                                    {
                                        let _ = decode_reply.send(Message::Engine(
                                            generation,
                                            EngineEvent::Failed(format!("{e:#}")),
                                        ));
                                    }
                                    continue;
                                }
                            };
                            if start_secs > 0.0
                                && let Ok(actual) = decoder.seek(start_secs)
                            {
                                let mut g = decode_sh.0.lock().unwrap();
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
                                let mut g = decode_sh.0.lock().unwrap();
                                if g.generation == generation {
                                    g.duration_secs = d;
                                }
                            }
                            if !abort.load(Ordering::Relaxed)
                                && decode_gen.load(Ordering::Acquire) == generation
                            {
                                let _ = decode_reply.send(Message::Engine(
                                    generation,
                                    EngineEvent::Opened { duration: dur },
                                ));
                            }
                            run_feeder_loop(
                                decoder,
                                generation,
                                abort,
                                Arc::clone(&decode_sh),
                                decode_reply.clone(),
                                Arc::clone(&decode_gen),
                                mix,
                            );
                        }
                        DecodeJob::ColdWav {
                            path,
                            generation,
                            start_secs,
                            abort,
                        } => {
                            if abort.load(Ordering::Relaxed)
                                || decode_gen.load(Ordering::Acquire) != generation
                            {
                                continue;
                            }
                            let mut decoder = match TrackDecoder::open_wav(&path, mix) {
                                Ok(d) => d,
                                Err(e) => {
                                    if !abort.load(Ordering::Relaxed)
                                        && decode_gen.load(Ordering::Acquire) == generation
                                    {
                                        let _ = decode_reply.send(Message::Engine(
                                            generation,
                                            EngineEvent::Failed(format!("{e:#}")),
                                        ));
                                    }
                                    continue;
                                }
                            };
                            if start_secs > 0.0
                                && let Ok(actual) = decoder.seek(start_secs)
                            {
                                let mut g = decode_sh.0.lock().unwrap();
                                if g.generation == generation {
                                    g.seek_base_secs = actual;
                                }
                            }
                            let dur = decoder.duration();
                            {
                                let mut g = decode_sh.0.lock().unwrap();
                                if g.generation == generation {
                                    g.duration_secs = dur;
                                }
                            }
                            if !abort.load(Ordering::Relaxed)
                                && decode_gen.load(Ordering::Acquire) == generation
                            {
                                let _ = decode_reply.send(Message::Engine(
                                    generation,
                                    EngineEvent::Opened {
                                        duration: (dur > 0.0).then_some(dur),
                                    },
                                ));
                            }
                            run_feeder_loop(
                                decoder,
                                generation,
                                abort,
                                Arc::clone(&decode_sh),
                                decode_reply.clone(),
                                Arc::clone(&decode_gen),
                                mix,
                            );
                        }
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
            decode_tx,
            decode_handle: Some(decode_handle),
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

    fn cancel_decoder(&self) {
        if let Some(ab) = self.feeder_abort.lock().unwrap().take() {
            ab.store(true, Ordering::Relaxed);
        }
        if let Some(st) = self.feeder_stream.lock().unwrap().take() {
            st.wake_waiters();
        }
    }

    pub fn stop_and_clear(&self) {
        self.cancel_decoder();
        self.active_gen.fetch_add(1, Ordering::AcqRel);
        {
            let mut g = self.shared.0.lock().unwrap();
            if g.playing {
                g.keep_output_until = Some(Instant::now() + OUTPUT_KEEPALIVE);
            }
            g.generation = 0;
            g.blend_frames = 0;
            g.blend_notified = false;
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
        g.volume = v.clamp(0.0, 2.0) as f32;
    }

    pub fn set_equalizer(&self, eq: EqualizerPreferences) {
        let mut g = self.shared.0.lock().unwrap();
        g.eq = eq;
        g.eq_version = g.eq_version.wrapping_add(1);
    }

    pub fn arm_blend(&self, seconds: f64) {
        let frames = (seconds * f64::from(self.mix.sample_rate)) as usize;
        let mut g = self.shared.0.lock().unwrap();
        if g.blend_frames != frames {
            g.blend_frames = frames;
            g.blend_notified = false;
            self.shared.1.notify_all();
        }
    }

    pub fn blend_ready(&self) -> bool {
        let g = self.shared.0.lock().unwrap();
        g.playing && g.eof && g.blend_notified && !g.pcm.is_empty()
    }

    pub fn pause(&self) {
        let mut g = self.shared.0.lock().unwrap();
        g.playing = false;
        g.blend_notified = false;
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

    pub fn listened_seconds(&self, generation: u64) -> Option<f64> {
        let state = self.shared.0.lock().unwrap();
        (state.generation == generation)
            .then(|| state.listening_frames as f64 / f64::from(self.mix.sample_rate))
    }

    pub fn seek(&self, target_secs: f64) {
        let mut g = self.shared.0.lock().unwrap();
        g.pcm.clear();
        g.seek_base_secs = target_secs.max(0.0);
        g.rendered_frames = 0;
        g.eof = false;
        g.seeking = true;
        g.blend_notified = false;
        g.ended_notified = false;
        g.seek_request = Some(target_secs.max(0.0));
        self.shared.1.notify_all();
    }

    pub fn start_prepared(
        &self,
        mut prepared: PreparedAudio,
        generation: u64,
        volume: f64,
        blend_seconds: f64,
    ) {
        self.cancel_decoder();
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

        {
            let mut g = self.shared.0.lock().unwrap();
            let volume = volume.clamp(0.0, 2.0) as f32;
            if g.playing && !g.seeking && blend_seconds > 0. {
                blend_pcm(
                    &g.pcm,
                    &mut prepared.lead_pcm,
                    self.mix,
                    blend_seconds,
                    g.volume,
                    volume,
                );
            }
            g.generation = generation;
            g.pcm = VecDeque::from(prepared.lead_pcm);
            g.blend_frames = 0;
            g.blend_notified = false;
            g.playing = true;
            g.volume = volume;
            g.seek_base_secs = prepared.start_secs;
            g.rendered_frames = 0;
            g.listening_frames = 0;
            g.duration_secs = prepared.duration;
            g.eof = false;
            g.seeking = false;
            g.started_notified = false;
            g.ended_notified = false;
            g.seek_request = None;
            g.wake_requested = true;
            self.shared.1.notify_all();
        }

        let _ = self.tx.send(Message::Engine(
            generation,
            EngineEvent::Opened {
                duration: (prepared.duration > 0.0).then_some(prepared.duration),
            },
        ));

        let _ = self.decode_tx.send(DecodeJob::Prepared {
            decoder: prepared.decoder,
            generation,
            abort,
        });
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
            g.volume = volume.clamp(0.0, 2.0) as f32;
            g.seek_base_secs = start_secs.max(0.0);
            g.rendered_frames = 0;
            g.listening_frames = 0;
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
        let _ = self.decode_tx.send(DecodeJob::ColdMp4 {
            stream,
            warm_aac,
            generation,
            start_secs,
            meta_duration,
            abort,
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
            g.volume = volume.clamp(0.0, 2.0) as f32;
            g.seek_base_secs = start_secs.max(0.0);
            g.rendered_frames = 0;
            g.listening_frames = 0;
            g.duration_secs = 0.0;
            g.eof = false;
            g.seeking = false;
            g.started_notified = false;
            g.ended_notified = false;
            g.seek_request = None;
            g.wake_requested = true;
            self.shared.1.notify_all();
        }

        let _ = self.decode_tx.send(DecodeJob::ColdWav {
            path,
            generation,
            start_secs,
            abort,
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
        let _ = self.decode_tx.send(DecodeJob::Quit);
        if let Some(h) = self.decode_handle.take() {
            let _ = h.join();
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
    const BATCH_FLOATS: usize = 8192;
    let normal_high_water = (mix.sample_rate as usize * 3 / 2) * mix.channels as usize;
    let mut tmp = Vec::with_capacity(BATCH_FLOATS + 4096);
    let mut tempo = crate::mixes::TempoAnalysis::new(mix.sample_rate, mix.channels);
    let mut refilling = true;
    let mut need_immediate = true;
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
                    need_immediate = true;
                    break Some(target);
                }
                let refill_at = g.refill_at + g.blend_frames * mix.channels as usize;
                if !g.eof
                    && (g.pcm.len() <= refill_at
                        || (refilling
                            && g.pcm.len()
                                < normal_high_water + g.blend_frames * mix.channels as usize))
                {
                    refilling = true;
                    if g.pcm.is_empty() {
                        need_immediate = true;
                    }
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
                    drop(g);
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
        let target_batch = if need_immediate { 1 } else { BATCH_FLOATS };
        let mut hit_eof = false;
        let mut decode_err = None;
        loop {
            if abort.load(Ordering::Relaxed) || active_gen.load(Ordering::Acquire) != generation {
                break 'feed;
            }
            match decoder.decode_next(&mut tmp) {
                Ok(true) => {
                    if tmp.len() >= target_batch {
                        break;
                    }
                }
                Ok(false) => {
                    hit_eof = true;
                    break;
                }
                Err(e) => {
                    decode_err = Some(e);
                    break;
                }
            }
        }
        if let Some(e) = decode_err {
            if !abort.load(Ordering::Relaxed) && active_gen.load(Ordering::Acquire) == generation {
                let _ = tx.send(Message::Engine(
                    generation,
                    EngineEvent::Failed(format!("{e:#}")),
                ));
            }
            break;
        }
        if !tmp.is_empty() {
            need_immediate = false;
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
                if hit_eof {
                    g.eof = true;
                }
                if (needs_audio && !g.pcm.is_empty()) || hit_eof {
                    sh.1.notify_all();
                }
            }
        } else if hit_eof {
            let mut g = sh.0.lock().unwrap();
            if g.generation == generation && g.seek_request.is_none() {
                g.eof = true;
                sh.1.notify_all();
            }
        }
    }
}

fn blend_pcm(
    outgoing: &VecDeque<f32>,
    incoming: &mut [f32],
    mix: MixFormat,
    seconds: f64,
    old_volume: f32,
    new_volume: f32,
) {
    let channels = mix.channels as usize;
    let rate = mix.sample_rate as f32;
    let frames = ((seconds * f64::from(mix.sample_rate)) as usize)
        .min(outgoing.len() / channels)
        .min(incoming.len() / channels);
    if frames < 2 || new_volume == 0. {
        return;
    }
    let relative_gain = old_volume / new_volume;
    let low_pass = 1. - (-std::f32::consts::TAU * 165. / rate).exp();
    let smooth = |t: f32| {
        let t = t.clamp(0., 1.);
        t * t * (3. - 2. * t)
    };

    // Find a quiet pocket in the bass across both songs to trade the low end.
    // Sample the envelope at a lower rate so longer blends stay cheap.
    let mut exchange = 0.56;
    let mut best_cost = f32::INFINITY;
    let envelope_filter = 1. - (1. - low_pass).powi(8);
    let mut old_bass = 0.;
    let mut new_bass = 0.;
    let mut energy = 0.;
    let mut count = 0;
    let window = (rate / 32.) as usize / 8;
    for frame in (0..(frames * 3 / 4)).step_by(8) {
        let i = frame * channels;
        old_bass += envelope_filter * (outgoing[i] * relative_gain - old_bass);
        new_bass += envelope_filter * (incoming[i] - new_bass);
        energy += old_bass * old_bass + new_bass * new_bass;
        count += 1;
        if count >= window.max(1) {
            let phase = frame as f32 / (frames - 1) as f32;
            if phase >= 0.39 {
                let cost = energy / count as f32 + 0.08 * (phase - 0.56).powi(2);
                if cost < best_cost {
                    best_cost = cost;
                    exchange = phase;
                }
            }
            energy = 0.;
            count = 0;
        }
    }

    let mut old_lows = vec![0.; channels];
    let mut new_lows = vec![0.; channels];
    for (frame, samples) in incoming[..frames * channels]
        .chunks_exact_mut(channels)
        .enumerate()
    {
        let progress = frame as f32 / (frames - 1) as f32;
        let fade = smooth(progress);
        let (out_gain, in_gain) = ((1. - fade).sqrt(), fade.sqrt());
        let bass_in = smooth((progress - exchange + 0.19) / 0.38);
        let mut peak: f32 = 0.;
        for (ch, sample) in samples.iter_mut().enumerate() {
            let old = outgoing[frame * channels + ch] * relative_gain;
            let new = *sample;
            old_lows[ch] += low_pass * (old - old_lows[ch]);
            new_lows[ch] += low_pass * (new - new_lows[ch]);
            *sample = out_gain * (old - old_lows[ch])
                + in_gain * (new - new_lows[ch])
                + (1. - bass_in) * old_lows[ch]
                + bass_in * new_lows[ch];
            peak = peak.max(sample.abs());
        }
        // Leave the ends at their original levels and contain peaks where the songs overlap.
        let headroom = (1. - 0.06 * out_gain * in_gain) / new_volume;
        if peak > headroom && frame > 0 && frame + 1 < frames {
            let scale = headroom / peak;
            for sample in samples {
                *sample *= scale;
            }
        }
    }
}

fn fill_wasapi_buffer(
    sess: &mut WasapiSession,
    sh: &Arc<(Mutex<RingState>, Condvar)>,
    tx: &Sender<Message>,
) {
    profile_scope!("fill_wasapi_buffer");
    let padding = sess.padding();
    let avail_frames = sess.buffer_frames.saturating_sub(padding);
    if avail_frames == 0 {
        return;
    }

    let ch = sess.mix.channels as usize;
    let mut notify_event: Option<(u64, EngineEvent)> = None;
    {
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
        if sess.queued_generation != Some(generation) || g.seeking {
            sess.eq.reset();
        }
        if sess.eq.version != g.eq_version {
            sess.eq
                .update(&g.eq, sess.mix.sample_rate as f32, g.eq_version);
        }

        if take_frames > 0 {
            if g.eof
                && g.blend_frames > 0
                && !g.blend_notified
                && g.started_notified
                && avail_pcm_frames <= g.blend_frames
                && avail_pcm_frames > (sess.mix.sample_rate / 20) as usize
            {
                g.blend_notified = true;
                notify_event = Some((generation, EngineEvent::BlendReady));
            }
            let take_floats = take_frames as usize * ch;
            let step = ch.saturating_mul(8).max(1);
            let (first, second) = g.pcm.as_slices();
            let first = &first[..first.len().min(take_floats)];
            let second = &second[..take_floats - first.len()];

            let mut energy = 0.0f32;
            let mut count = 0usize;
            for &sample in first.iter().step_by(step) {
                energy += sample * sample;
                count += 1;
            }
            if !second.is_empty() {
                let skip = (step - (first.len() % step)) % step;
                if skip < second.len() {
                    for &sample in second[skip..].iter().step_by(step) {
                        energy += sample * sample;
                        count += 1;
                    }
                }
            }
            if count > 0 {
                let measured = ((energy / count as f32).sqrt() * 2.5).clamp(0., 1.);
                let previous = f32::from_bits(g.level.load(Ordering::Relaxed));
                g.level.store(
                    (measured * 0.55 + previous * 0.45).to_bits(),
                    Ordering::Relaxed,
                );
            }
            unsafe {
                if let Ok(ptr) = sess.render.GetBuffer(take_frames) {
                    if sess.mix.is_float && sess.mix.bits_per_sample == 32 {
                        let dst = std::slice::from_raw_parts_mut(ptr as *mut f32, take_floats);
                        let (head, tail) = dst.split_at_mut(first.len());
                        head.copy_from_slice(first);
                        tail.copy_from_slice(second);
                        if sess.eq.active {
                            sess.eq.process_slice(ch, dst);
                        }
                        if vol > 1. {
                            for d in dst.iter_mut() {
                                *d = (*d * vol).clamp(-1.0, 1.0);
                            }
                        } else if vol != 1. {
                            for d in dst.iter_mut() {
                                *d *= vol;
                            }
                        }
                    } else if sess.mix.bits_per_sample == 16 {
                        let dst = std::slice::from_raw_parts_mut(ptr as *mut i16, take_floats);
                        let eq = &mut sess.eq;
                        for (i, (dst, &sample)) in
                            dst.iter_mut().zip(first.iter().chain(second)).enumerate()
                        {
                            let s = if eq.active {
                                eq.process_sample(i % ch, sample)
                            } else {
                                sample
                            };
                            let sample = (s * vol).clamp(-1.0, 1.0);
                            *dst = (sample * 32767.0) as i16;
                        }
                    }
                    let before = g.pcm.len();
                    g.pcm.drain(..take_floats);
                    if sess.render.ReleaseBuffer(take_frames, 0).is_ok() {
                        g.listening_frames += u64::from(take_frames);
                    }
                    sess.queued_generation = Some(generation);
                    g.rendered_frames += take_frames as u64;
                    if !g.started_notified {
                        g.started_notified = true;
                        notify_event = Some((generation, EngineEvent::Playing));
                    }
                    let refill_at = g.refill_at + g.blend_frames * ch;
                    if before > refill_at && g.pcm.len() <= refill_at {
                        sh.1.notify_all();
                    }
                }
            }
        } else if g.eof && padding == 0 && !g.ended_notified {
            g.ended_notified = true;
            g.playing = false;
            g.keep_output_until = Some(Instant::now() + OUTPUT_KEEPALIVE);
            notify_event = Some((generation, EngineEvent::Ended));
        } else if !g.eof {
            g.level.store(0, Ordering::Relaxed);
            if g.started_notified && !g.seeking {
                g.started_notified = false;
                notify_event = Some((generation, EngineEvent::Buffering));
            }
            sess.queue_silence(avail_frames);
        }
    }
    if let Some((generation, event)) = notify_event {
        let _ = tx.send(Message::Engine(generation, event));
    }
}

#[cfg(feature = "profiling")]
pub(crate) fn bench_audio_pipeline(
    wav_path: &Path,
    eq_prefs: &EqualizerPreferences,
) -> Result<(usize, f32, usize)> {
    let mix = MixFormat::default();
    let mut decoder = TrackDecoder::open_wav(wav_path, mix)?;
    let mut eq = EqProcessor::default();
    eq.update(eq_prefs, mix.sample_rate as f32, 1);
    let mut tempo = crate::mixes::TempoAnalysis::new(mix.sample_rate, mix.channels);
    let mut pcm = Vec::with_capacity(8192);
    let mut total_samples = 0usize;
    let mut bpm = 0.0f32;
    let ch = mix.channels as usize;
    while {
        pcm.clear();
        decoder.decode_next(&mut pcm)?
    } {
        if let Some(detected) = tempo.observe(&pcm) {
            bpm = detected;
        }
        eq.process_slice(ch, &mut pcm);
        total_samples += pcm.len();
    }
    let wf_decoder = TrackDecoder::open_wav(wav_path, Waveform::MIX)?;
    let aborted = AtomicBool::new(false);
    let wf = Waveform::decode(wf_decoder, &aborted)?;
    Ok((total_samples, bpm, wf.peaks.len()))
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

    #[test]
    fn equalizer_biquad_boosts_and_attenuates_target_band() {
        let eq = EqualizerPreferences {
            enabled: true,
            preset: crate::library::EqPreset::BassBoost,
            bands: [6.0, 0.0, 0.0, 0.0, 0.0, -6.0],
            preamp_db: 0.0,
            auto_headroom: false,
        };
        let sub = eq_magnitude_db(&eq, 25.0, 48_000.0);
        let low = eq_magnitude_db(&eq, 60.0, 48_000.0);
        let mid = eq_magnitude_db(&eq, 1000.0, 48_000.0);
        let high = eq_magnitude_db(&eq, 15_000.0, 48_000.0);
        assert!(
            sub > 5.0,
            "25Hz low-shelf boost should be near +6dB, got {sub}"
        );
        assert!(low > 2.5, "60Hz shelf corner should be ~+3dB, got {low}");
        assert!(mid.abs() < 1.0, "1kHz should remain near 0 dB, got {mid}");
        assert!(
            high < -2.5,
            "15kHz high-shelf cut should be ~-3dB, got {high}"
        );

        let mut proc = EqProcessor::default();
        proc.update(&eq, 48_000.0, 1);
        assert!(proc.active);
        let mut max_out = 0.0_f32;
        for i in 0..4800 {
            let x = 0.2 * (std::f32::consts::TAU * 30.0 * i as f32 / 48_000.0).sin();
            let y = proc.process_sample(0, x);
            if i > 2400 {
                max_out = max_out.max(y.abs());
            }
        }
        assert!(max_out > 0.34 && max_out <= 1.0, "max_out={max_out}");
    }
}
