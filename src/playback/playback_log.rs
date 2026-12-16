use crate::library::{Collection, PlaybackSpan, catalog::Track};
use anyhow::Result;
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
pub(crate) struct PlaybackLog(Arc<Mutex<PlaybackUpdates>>);

#[derive(Default)]
struct PlaybackUpdates {
    spans: Vec<(Track, PlaybackSpan)>,
    unreported_ms: u64,
}

impl PlaybackLog {
    pub(super) fn record(&self, track: &Track, end_ms: u64, played_ms: u64) {
        let span = PlaybackSpan {
            origin: 0,
            track_id: Arc::from(track.id.as_str()),
            start_ms: end_ms.saturating_sub(played_ms),
            end_ms,
            played_ms,
        };
        let mut updates = self.0.lock().unwrap();
        updates.unreported_ms += played_ms;
        if !updates
            .spans
            .last_mut()
            .is_some_and(|(_, last)| last.merge(&span))
        {
            updates.spans.push((track.clone(), span));
        }
    }

    pub(super) fn report_due(&self, flush: bool) -> bool {
        let mut updates = self.0.lock().unwrap();
        if updates.unreported_ms >= 5000 || (flush && updates.unreported_ms > 0) {
            updates.unreported_ms = 0;
            true
        } else {
            false
        }
    }

    pub(crate) fn has_pending(&self) -> bool {
        !self.0.lock().unwrap().spans.is_empty()
    }

    pub(crate) fn save(&self, library: &mut Collection) -> Result<bool> {
        let spans = std::mem::take(&mut self.0.lock().unwrap().spans);
        if spans.is_empty() {
            return Ok(false);
        }
        let result = library.edit(|library| {
            let listener = Arc::make_mut(&mut library.listener);
            for (track, span) in &spans {
                if !listener.tracks.contains_key(&track.id) {
                    listener.tracks.insert(track.id.clone(), track.clone());
                }
                if !listener
                    .playback_time
                    .last_mut()
                    .is_some_and(|last| last.merge(span))
                {
                    listener.playback_time.push(span.clone());
                }
            }
            Ok(())
        });
        if result.is_err() {
            let mut updates = self.0.lock().unwrap();
            updates.unreported_ms += spans.iter().map(|(_, span)| span.played_ms).sum::<u64>();
            let newer = std::mem::take(&mut updates.spans);
            updates.spans = spans.into_iter().chain(newer).collect();
        }
        result.map(|()| true)
    }
}
