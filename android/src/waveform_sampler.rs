use crate::{
    downloads::Downloads,
    media,
    stream::ActiveStream,
    waveform::{Waveform, WaveformMeasure},
};
use anyhow::{Context, Result, ensure};
use std::{
    io::{self, Read, Seek, SeekFrom},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use symphonia::core::{
    audio::SampleBuffer,
    errors::Error,
    io::{MediaSource, MediaSourceStream},
    probe::Hint,
};

const MAX_SECONDS: u64 = 20 * 60;
static CURRENT: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);
static WORKER: Mutex<()> = Mutex::new(());

pub(crate) fn request(id: &str, request: u64) -> Result<()> {
    let cancelled = Arc::new(AtomicBool::new(false));
    if let Some(previous) = CURRENT.lock().unwrap().replace(cancelled.clone()) {
        previous.store(true, Ordering::Release);
    }
    if id.is_empty() {
        return Ok(());
    }
    let id = id.to_owned();
    std::thread::Builder::new()
        .name("Sona waveform".into())
        .spawn(move || {
            let _worker = WORKER.lock().unwrap();
            if cancelled.load(Ordering::Acquire) {
                return;
            }
            let waveform = decode(&id, cancelled.clone())
                .map(Arc::new)
                .map_err(|error| {
                    log::debug!("Could not measure waveform: {error:#}");
                })
                .ok();
            if !cancelled.load(Ordering::Acquire) {
                media::emit(media::Event::Waveform { request, waveform });
            }
        })?;
    Ok(())
}

struct Source {
    stream: Arc<ActiveStream>,
    cancelled: Arc<AtomicBool>,
    position: u64,
    scratch: Vec<u8>,
}
impl MediaSource for Source {
    fn is_seekable(&self) -> bool {
        true
    }
    fn byte_len(&self) -> Option<u64> {
        Some(self.stream.total())
    }
}
impl Read for Source {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.scratch.clear();
        let size = self
            .stream
            .read_into(self.position, buf.len(), &self.cancelled, &mut self.scratch)
            .map_err(io::Error::other)?;
        buf[..size].copy_from_slice(&self.scratch);
        self.position += size as u64;
        Ok(size)
    }
}
impl Seek for Source {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        self.position = match from {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::Current(n) => self.position.checked_add_signed(n),
            SeekFrom::End(n) => self.stream.total().checked_add_signed(n),
        }
        .ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.position)
    }
}

fn decode(id: &str, cancelled: Arc<AtomicBool>) -> Result<Waveform> {
    let directory = media::DIRECTORY.get().context("No library")?;
    let source: Box<dyn MediaSource> = if let Some(path) = Downloads::new(directory).path(id) {
        Box::new(std::fs::File::open(path)?)
    } else {
        let stream = media::resolver(directory)?.open_waveform_stream(id)?;
        Box::new(Source {
            stream,
            cancelled: cancelled.clone(),
            position: 0,
            scratch: Vec::new(),
        })
    };
    let input = MediaSourceStream::new(source, Default::default());
    let mut format = symphonia::default::get_probe()
        .format(
            &Hint::new(),
            input,
            &Default::default(),
            &Default::default(),
        )?
        .format;
    let track = format.default_track().context("No audio track")?;
    let track_id = track.id;
    let params = &track.codec_params;
    let hz = params.sample_rate.context("Missing audio rate")?;
    ensure!(
        (8000..=192000).contains(&hz)
            && params.n_frames.unwrap_or(0) <= MAX_SECONDS * u64::from(hz),
        "Unsupported audio length or rate"
    );
    let mut decoder = symphonia::default::get_codecs().make(params, &Default::default())?;
    let mut measure = WaveformMeasure::new(hz);
    let deadline = Instant::now() + Duration::from_secs(18);
    let mut samples = None;
    loop {
        ensure!(
            !cancelled.load(Ordering::Acquire) && Instant::now() < deadline,
            "Waveform cancelled or timed out"
        );
        let packet = match format.next_packet() {
            Err(Error::IoError(err)) if err.kind() == io::ErrorKind::UnexpectedEof => break,
            other => other?,
        };
        if packet.track_id() != track_id {
            continue;
        }
        let audio = decoder.decode(&packet)?;
        let channels = audio.spec().channels.count();
        ensure!(
            (1..=8).contains(&channels) && audio.spec().rate == hz,
            "Unsupported audio format"
        );
        let buffer = samples.get_or_insert_with(|| {
            SampleBuffer::<f32>::new(audio.capacity() as u64, *audio.spec())
        });
        if buffer.capacity() < audio.frames() * channels {
            *buffer = SampleBuffer::new(audio.capacity() as u64, *audio.spec());
        }
        buffer.copy_interleaved_ref(audio);
        measure.add(
            buffer
                .samples()
                .chunks_exact(channels)
                .map(|frame| (frame[0], frame[1.min(channels - 1)])),
        );
    }
    measure.finish(MAX_SECONDS * 1000)
}
