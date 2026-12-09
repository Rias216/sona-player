use crate::library::{EQ_FREQS, EqualizerPreferences};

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
pub(crate) struct EqProcessor {
    pub(crate) version: u64,
    pub(crate) active: bool,
    preamp: f32,
    coeffs: [BiquadCoeffs; 6],
    state: [[[f32; 2]; 6]; MAX_EQ_CHANNELS],
}

impl EqProcessor {
    pub(crate) fn reset(&mut self) {
        self.state = [[[0.0; 2]; 6]; MAX_EQ_CHANNELS];
    }

    pub(crate) fn update(&mut self, eq: &EqualizerPreferences, sample_rate: f32, version: u64) {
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
    pub(crate) fn process_sample(&mut self, channel: usize, sample: f32) -> f32 {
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
            let (b0_0, b1_0, b2_0, a1_0, a2_0) = (
                _mm_set1_ps(c0.b0),
                _mm_set1_ps(c0.b1),
                _mm_set1_ps(c0.b2),
                _mm_set1_ps(c0.a1),
                _mm_set1_ps(c0.a2),
            );
            let (b0_1, b1_1, b2_1, a1_1, a2_1) = (
                _mm_set1_ps(c1.b0),
                _mm_set1_ps(c1.b1),
                _mm_set1_ps(c1.b2),
                _mm_set1_ps(c1.a1),
                _mm_set1_ps(c1.a2),
            );
            let (b0_2, b1_2, b2_2, a1_2, a2_2) = (
                _mm_set1_ps(c2.b0),
                _mm_set1_ps(c2.b1),
                _mm_set1_ps(c2.b2),
                _mm_set1_ps(c2.a1),
                _mm_set1_ps(c2.a2),
            );
            let (b0_3, b1_3, b2_3, a1_3, a2_3) = (
                _mm_set1_ps(c3.b0),
                _mm_set1_ps(c3.b1),
                _mm_set1_ps(c3.b2),
                _mm_set1_ps(c3.a1),
                _mm_set1_ps(c3.a2),
            );
            let (b0_4, b1_4, b2_4, a1_4, a2_4) = (
                _mm_set1_ps(c4.b0),
                _mm_set1_ps(c4.b1),
                _mm_set1_ps(c4.b2),
                _mm_set1_ps(c4.a1),
                _mm_set1_ps(c4.a2),
            );
            let (b0_5, b1_5, b2_5, a1_5, a2_5) = (
                _mm_set1_ps(c5.b0),
                _mm_set1_ps(c5.b1),
                _mm_set1_ps(c5.b2),
                _mm_set1_ps(c5.a1),
                _mm_set1_ps(c5.a2),
            );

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

/// Converts YouTube's `loudnessDb` (relative to -14 LUFS) into a normalization gain
/// according to the user's loudness normalization settings.
pub fn track_gain_for(
    loudness_db: Option<f32>,
    enabled: bool,
    target_lufs: f64,
    boost_quiet: bool,
) -> f64 {
    if !enabled {
        return 1.0;
    }
    let Some(db) = loudness_db.filter(|v| v.is_finite()) else {
        return 1.0;
    };
    let target = if target_lufs.is_finite() {
        target_lufs.clamp(-20.0, -8.0)
    } else {
        -14.0
    };
    let delta_db = (target + 14.0) - f64::from(db);
    let clamped_db = if boost_quiet {
        delta_db.clamp(-18.0, 6.0)
    } else {
        delta_db.clamp(-18.0, 0.0)
    };
    10.0_f64.powf(clamped_db / 20.0).clamp(0.12, 2.0)
}

pub(crate) fn blend_smooth(progress: f32) -> f32 {
    let progress = progress.clamp(0., 1.);
    progress * progress * (3. - 2. * progress)
}
