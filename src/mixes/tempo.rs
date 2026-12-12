pub struct TempoAnalysis {
    channels: usize,
    stride: usize,
    hop: usize,
    observed: usize,
    squares: f32,
    previous: f32,
    onsets: Vec<f32>,
    scratch: Vec<f32>,
    complete: bool,
    attempts: u8,
}

impl TempoAnalysis {
    pub fn new(sample_rate: u32, channels: u16) -> Self {
        Self {
            channels: usize::from(channels).max(1),
            stride: 8,
            hop: (sample_rate as usize / 800).max(1),
            observed: 0,
            squares: 0.,
            previous: 0.,
            onsets: Vec::with_capacity(2400),
            scratch: Vec::with_capacity(2400),
            complete: false,
            attempts: 0,
        }
    }

    pub fn reset_window(&mut self) {
        self.observed = 0;
        self.squares = 0.;
        self.previous = 0.;
        self.onsets.clear();
    }

    pub fn observe(&mut self, pcm: &[f32]) -> Option<f32> {
        if self.complete {
            return None;
        }
        if self.channels == 2 {
            for frame in pcm.chunks_exact(2).step_by(self.stride) {
                self.squares += (frame[0] * frame[0] + frame[1] * frame[1]) * 0.5;
                self.observed += 1;
                if self.observed < self.hop {
                    continue;
                }
                let energy = (self.squares / self.observed as f32).sqrt().ln_1p();
                self.onsets.push((energy - self.previous).max(0.));
                self.previous = energy;
                self.observed = 0;
                self.squares = 0.;
            }
        } else {
            let inv_ch = 1.0 / self.channels as f32;
            for frame in pcm.chunks_exact(self.channels).step_by(self.stride) {
                self.squares += frame.iter().map(|sample| sample * sample).sum::<f32>() * inv_ch;
                self.observed += 1;
                if self.observed < self.hop {
                    continue;
                }
                let energy = (self.squares / self.observed as f32).sqrt().ln_1p();
                self.onsets.push((energy - self.previous).max(0.));
                self.previous = energy;
                self.observed = 0;
                self.squares = 0.;
            }
        }
        if self.onsets.len() < 1800 {
            return None;
        }
        self.attempts += 1;
        let estimate = self.estimate();
        if estimate.is_some() || self.attempts >= 3 {
            self.complete = true;
        } else {
            self.onsets.drain(..900);
        }
        estimate
    }

    fn estimate(&mut self) -> Option<f32> {
        let len = self.onsets.len();
        let mean = self.onsets.iter().sum::<f32>() / len as f32;
        self.scratch.clear();
        self.scratch
            .extend(self.onsets.iter().map(|&onset| (onset - mean).max(0.)));
        let onsets = &self.scratch;
        let norm: f32 = onsets.iter().map(|&onset| onset * onset).sum();
        if norm < 0.0001 {
            return None;
        }
        let inv_norm = 1.0 / norm;
        let correlate = |lag: usize| {
            let n = len - lag;
            let a = &onsets[..n];
            let b = &onsets[lag..lag + n];
            let mut sum = 0.0f32;
            for i in 0..n {
                sum += a[i] * b[i];
            }
            sum * inv_norm
        };
        let mut base = [0.0f32; 105];
        for lag in 29..=103 {
            base[lag] = correlate(lag);
        }
        let mut scores = [0.0f32; 105];
        for lag in 29..=103 {
            let double = lag * 2;
            let c2 = if double <= 103 {
                base[double]
            } else {
                correlate(double)
            };
            scores[lag] = base[lag] + c2 * 0.44;
        }
        let best = (30..=102)
            .filter(|&lag| scores[lag] >= scores[lag - 1] && scores[lag] >= scores[lag + 1])
            .max_by(|&a, &b| scores[a].total_cmp(&scores[b]))?;
        if scores[best] < 0.19 {
            return None;
        }
        let [left, peak, right] = [scores[best - 1], scores[best], scores[best + 1]];
        let shift = if left + right == 2. * peak {
            0.
        } else {
            0.5 * (left - right) / (left - 2. * peak + right)
        };
        Some(6000. / (best as f32 + shift.clamp(-0.5, 0.5)))
    }
}
