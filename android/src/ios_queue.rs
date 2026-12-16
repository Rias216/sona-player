//! A single consumer serializes remote controls, touch commands and player callbacks.
//! Selection acknowledgements fence off late events, even for repeated copies of one track.
use super::{sona_activate, sona_now_playing};
use crate::{
    autoplay,
    catalog::Track,
    commands::Command,
    history,
    media::{self, Snapshot},
    playback::player::{Event, Message, State},
    resume,
};
use std::{
    ffi::CString,
    path::PathBuf,
    sync::mpsc::Sender,
    time::{Duration, Instant},
};

struct Queue {
    root: PathBuf,
    tx: Sender<Message>,
    state: Snapshot,
    order: Vec<usize>,
    sequence: u64,
    acknowledged: u64,
    attempt: i64,
    last_save: Instant,
    retry: Instant,
}

pub(super) fn run(root: PathBuf, tx: Sender<Message>, rx: async_channel::Receiver<Event>) {
    let now = Instant::now();
    let mut q = Queue {
        root,
        tx,
        state: Snapshot::default(),
        order: Vec::new(),
        sequence: 0,
        acknowledged: 0,
        attempt: 0,
        last_save: now,
        retry: now,
    };
    if let Some((tracks, index, position)) = resume::restore(&q.root) {
        q.state.queue = tracks;
        q.select(index, position, false, false);
    }
    while let Ok(event) = rx.recv_blocking() {
        let mut dirty = false;
        let mut ended = false;
        let mut tick = false;
        match event {
            Event::Command(cmd) => {
                let Some(changed) = q.command(cmd) else {
                    continue;
                };
                dirty = changed;
            }
            Event::Selected(sequence) => {
                q.acknowledged = sequence;
                continue;
            }
            _ if q.acknowledged != q.sequence => continue,
            Event::Player(state) => q.update(state),
            Event::Checkpoint(state) => {
                q.update(state);
                if q.last_save.elapsed() < Duration::from_secs(8) {
                    continue;
                }
                tick = true;
            }
            Event::PlaybackFailed(reason) => {
                q.state.error = Some(reason.clone());
                q.state.wants_play = false;
                media::emit(media::Event::PlaybackError(reason));
            }
            Event::Ended => {
                ended = true;
                if let Some(index) = q.next(true) {
                    q.select(index, 0, true, false);
                } else {
                    q.state.wants_play = false;
                }
            }
            Event::Blended(_, next) => {
                if let Some(index) = q.next(true).filter(|i| q.state.queue[*i].id == next.id) {
                    q.select(index, 0, true, true);
                    ended = true;
                } else {
                    q.select(q.state.index, q.state.elapsed(), q.state.wants_play, false);
                }
            }
            _ => continue,
        }
        let s = &mut q.state;
        if autoplay::should_extend(s.queue.len(), s.index, s.wants_play, s.repeat)
            && Instant::now() >= q.retry
        {
            let more = autoplay::extend(&s.queue, s.index);
            if more.is_empty() {
                q.retry = Instant::now() + Duration::from_secs(8);
            } else {
                s.queue.extend(more);
                dirty = true;
            }
        }
        if dirty || q.order.len() != q.state.queue.len() {
            q.reorder();
        }
        q.publish(dirty, ended, tick);
    }
}

impl Queue {
    fn reorder(&mut self) {
        self.order = (0..self.state.queue.len()).collect();
        if self.state.shuffle && !self.order.is_empty() {
            self.order.swap(0, self.state.index);
            fastrand::shuffle(&mut self.order[1..]);
        }
    }

    fn next(&self, automatic: bool) -> Option<usize> {
        let pos = self.order.iter().position(|&i| i == self.state.index)?;
        if automatic && self.state.repeat == 1 {
            return Some(self.state.index);
        }
        self.order
            .get(pos + 1)
            .copied()
            .or_else(|| (self.state.repeat == 2).then(|| self.order[0]))
    }

    fn select(&mut self, index: usize, position: u64, play: bool, blended: bool) {
        self.attempt += 1;
        self.retry = Instant::now();
        let s = &mut self.state;
        s.index = index;
        let track = s.track().cloned();
        s.duration = track.as_ref().map_or(0, |t| u64::from(t.duration) * 1000);
        s.position = position;
        s.sampled_at = Some(Instant::now());
        s.error = None;
        s.ended = false;
        s.wants_play = play && track.is_some() && (blended || unsafe { sona_activate() });
        if play && track.is_some() && !s.wants_play {
            s.error = Some("Audio session unavailable".into());
        }
        s.playing = blended;
        s.buffering = s.wants_play && !blended;
        if !blended {
            self.sequence += 1;
            let _ = self.tx.send(Message::Select(
                self.sequence,
                track,
                position as f64 / 1000.,
                s.wants_play,
            ));
        }
    }

    fn command(&mut self, command: Command) -> Option<bool> {
        use Command::*;
        let s = &mut self.state;
        let n = s.queue.len();
        let current = s.index;
        let mut dirty = false;
        match command {
            Snapshot => dirty = true,
            Replace(items, index, position, play) => {
                s.queue = items;
                self.select(index, position.unwrap_or(0), play, false);
                dirty = true;
            }
            Append(items, next) if !items.is_empty() => {
                let at = if next && n > 0 { current + 1 } else { n };
                s.queue.splice(at..at, items);
                if n == 0 {
                    self.select(0, 0, false, false);
                }
                dirty = true;
            }
            Jump(i) if i < n => self.select(i, 0, true, false),
            Remove(i) if i < n => {
                s.queue.remove(i);
                if i < current {
                    s.index -= 1;
                } else if i == current {
                    let play = s.wants_play && i < n - 1;
                    self.select(i.min(n.saturating_sub(2)), 0, play, false);
                }
                dirty = true;
            }
            Move(i, j) if i < n && j < n => {
                let track = s.queue.remove(i);
                s.queue.insert(j, track);
                s.index = if current == i {
                    j
                } else {
                    current + usize::from(j <= current && current < i)
                        - usize::from(i < current && current <= j)
                };
                dirty = true;
            }
            ClearUpcoming => {
                s.queue.truncate(current + 1);
                dirty = true;
            }
            Toggle | Play | Pause if n > 0 => {
                let play = matches!(command, Play)
                    || matches!(command, Toggle) && (!s.wants_play || s.ended);
                if play && (s.ended || s.error.is_some()) {
                    self.select(current, 0, true, false);
                } else {
                    if play && !unsafe { sona_activate() } {
                        media::emit(media::Event::PlaybackError(
                            "Audio session unavailable".into(),
                        ));
                        return None;
                    }
                    s.wants_play = play;
                    let _ = self.tx.send(Message::SetPlaying(play));
                }
            }
            Seek(ms) if n > 0 => {
                let _ = self.tx.send(Message::SeekTo(ms as f64 / 1000.));
                return None;
            }
            Next => self.select(self.next(false)?, 0, true, false),
            Previous if n > 0 => {
                let pos = self.order.iter().position(|&i| i == current)?;
                let index = if s.elapsed() > 3000 {
                    current
                } else if pos > 0 {
                    self.order[pos - 1]
                } else if s.repeat == 2 {
                    self.order[n - 1]
                } else {
                    current
                };
                self.select(index, 0, true, false);
            }
            Shuffle(on) => {
                if s.shuffle != on {
                    s.shuffle = on;
                    self.reorder();
                }
            }
            Repeat(mode) => s.repeat = mode,
            Volume(value) => {
                let _ = self.tx.send(Message::Volume(value.into()));
                return None;
            }
            _ => return None,
        }
        Some(dirty)
    }

    fn update(&mut self, state: State) {
        let s = &mut self.state;
        if state.track.as_ref().map(|t| &t.id) != s.track().map(|t| &t.id) {
            return;
        }
        s.position = (state.position * 1000.).round() as u64;
        if state.duration > 0. {
            s.duration = (state.duration * 1000.).round() as u64;
        }
        s.sampled_at = Some(state.sampled_at);
        s.playing = state.playing;
        s.buffering = state.status.starts_with("Loading") || state.status == "Buffering";
        s.ended = state.status == "Ended";
        if state.playing {
            s.wants_play = true;
            s.error = None;
        }
    }

    fn publish(&mut self, dirty: bool, ended: bool, tick: bool) {
        let next = self.next(true);
        self.state.has_next = self.next(false).is_some();
        let s = &self.state;
        if !tick {
            let preload = next
                .filter(|&i| s.wants_play && i != s.index)
                .map(|i| s.queue[i].clone());
            let _ = self.tx.send(Message::Preload(preload));
        }
        history::listen(
            &self.root,
            s.track().cloned(),
            self.attempt,
            s.playing,
            ended,
        );
        if dirty || !s.playing || ended || tick {
            self.last_save = Instant::now();
            resume::save(
                &self.root,
                &s.queue,
                s.index,
                if s.ended { 0 } else { s.elapsed() },
                dirty,
            );
        }
        let metadata = s
            .track()
            .and_then(|track: &Track| CString::new(serde_json::to_string(track).ok()?).ok());
        unsafe {
            sona_now_playing(
                metadata.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
                s.elapsed() as f64 / 1000.,
                s.duration as f64 / 1000.,
                s.playing,
            )
        };
        let snapshot = media::Snapshot {
            queue: if dirty { s.queue.clone() } else { Vec::new() },
            index: s.index,
            playing: s.playing,
            wants_play: s.wants_play,
            buffering: s.buffering,
            ended: s.ended,
            has_next: s.has_next,
            position: s.position,
            duration: s.duration,
            shuffle: s.shuffle,
            repeat: s.repeat,
            error: s.error.clone(),
            sampled_at: s.sampled_at,
        };
        media::emit(media::Event::Playback {
            snapshot,
            queue_changed: dirty,
        });
    }
}
