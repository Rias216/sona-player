pub(crate) const WAVEFORM_BARS: usize = 96;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Waveform {
    pub duration_ms: u32,
    pub peaks: Vec<u8>,
}

pub(crate) struct WaveformMeasure {
    rate: u32,
    bucket_frames: usize,
    bass_pole: f32,
    vocal_pole: f32,
    bass: f32,
    vocal: f32,
    energy: f32,
    frames: u64,
    buffered: usize,
    buckets: Vec<f32>,
}

impl WaveformMeasure {
    pub fn new(rate: u32) -> Self {
        let rate = rate.max(50);
        let pole = |hz: f32| 1. - (-std::f32::consts::TAU * hz / rate as f32).exp();
        Self {
            rate,
            bucket_frames: rate as usize / 50,
            bass_pole: pole(240.),
            vocal_pole: pole(2_800.),
            bass: 0.,
            vocal: 0.,
            energy: 0.,
            frames: 0,
            buffered: 0,
            buckets: Vec::new(),
        }
    }

    pub fn add(&mut self, pcm: impl IntoIterator<Item = (f32, f32)>) {
        // Measure 20 ms windows of centered vocal-band energy with a little
        // full-band stereo energy to keep instrumental passages visible.
        for (left, right) in pcm {
            let mid = (left + right) * 0.5;
            self.bass += self.bass_pole * (mid - self.bass);
            self.vocal += self.vocal_pole * (mid - self.bass - self.vocal);
            self.energy += self.vocal * self.vocal + 0.04 * (left * left + right * right);
            self.frames += 1;
            self.buffered += 1;
            if self.buffered == self.bucket_frames {
                self.buckets.push(self.energy / self.bucket_frames as f32);
                self.energy = 0.;
                self.buffered = 0;
            }
        }
    }

    pub fn finish(mut self, limit_ms: u64) -> anyhow::Result<Waveform> {
        anyhow::ensure!(self.frames > 0, "The song contained no decoded audio");
        if self.buffered > 0 {
            self.buckets.push(self.energy / self.buffered as f32);
        }
        let duration_ms = (self.frames * 1_000 / u64::from(self.rate)).max(1);
        anyhow::ensure!(duration_ms <= limit_ms, "Audio is too long");
        let levels: Vec<_> = (0..WAVEFORM_BARS)
            .map(|index| {
                let first = index * self.buckets.len() / WAVEFORM_BARS;
                let last = ((index + 1) * self.buckets.len() / WAVEFORM_BARS).max(first + 1);
                let windows = &self.buckets[first..last];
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
        Ok(Waveform {
            duration_ms: duration_ms as u32,
            peaks,
        })
    }
}
