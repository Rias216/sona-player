use crate::core::network::{NetClient, StreamResponse};
use anyhow::{Context, Result, anyhow, bail, ensure};
use m3u8_rs::AlternativeMediaType;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    fs,
    io::{Read, Seek, SeekFrom, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use url::Url;

// Public player profile also used by yt-dlp. The visitor session comes from
// YouTube itself and stays cached in memory and disk.
const CLIENT_VERSION: &str = "1.02";
pub const USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";
const PLAYER_FIELDS: &str = "playabilityStatus(status,reason),streamingData(adaptiveFormats(mimeType,url,bitrate,contentLength,audioTrack,isDrc,drmFamilies),hlsManifestUrl),videoDetails(videoId,title,author,lengthSeconds),playerConfig(audioConfig(loudnessDb))";
const MOOV_SCAN_LIMIT: usize = 64 * 1024;
const INITIAL_FETCH_SIZE: usize = 256 * 1024;
const WARM_FETCH_SIZE: usize = 64 * 1024;
const CHUNK_SIZE: usize = 256 * 1024;
const TAIL_PREFETCH_SIZE: usize = 32 * 1024;
const LOCAL_READ_AHEAD: usize = 64 * 1024;
const LOOKAHEAD_THRESHOLD: u64 = 192 * 1024;
const MAX_ACTIVE_CACHE_BYTES: usize = 6 * 1024 * 1024;
const MAX_IDLE_CACHE_BYTES: usize = 3 * 1024 * 1024;
const MAX_CACHED_TRACKS: usize = 8;
const EXPIRE_MARGIN_SECS: u64 = 90;
const VISITOR_TTL_SECS: u64 = 6 * 3600;
const VISITOR_REFRESH_SECS: u64 = 3600;
const STARTUP_CACHE_TRACKS: usize = 32;
const STARTUP_CACHE_BYTES: usize = WARM_FETCH_SIZE;
const STARTUP_HEADER_BYTES: usize = 16 * 1024;

pub enum Request {
    Track(String),
    AudioPlaylist(Url),
}

#[derive(Clone, Default, Serialize)]
pub struct ResolveTiming {
    pub api_ms: u64,
    pub cdn_hdr_ms: u64,
    pub moov_ms: u64,
    pub cdn_host: String,
}

pub struct Stream {
    pub active: Option<Arc<ActiveStream>>,
    pub url: Option<Url>,
    pub format: &'static str,
    pub alternate: Option<Url>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub duration: Option<f64>,
    pub loudness_db: Option<f32>,
    pub token: Option<u64>,
    pub from_cache: bool,
    pub timing: Option<ResolveTiming>,
}

// Windows Media Foundation rejects fragmented DASH MP4 streams that include an
// edit-list (`edts`) box inside `moov -> trak`, firing premature EOF at t=0.
// Replacing the `edts` box type with `free` preserves all byte offsets while
// unblocking native WinRT playback.
fn strip_edts(buf: &mut [u8]) {
    fn walk(buf: &mut [u8], start: usize, end: usize, depth: u8) {
        let mut off = start;
        while off + 8 <= end {
            let raw_sz =
                u32::from_be_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]) as usize;
            let (hdr, sz) = if raw_sz == 1 && off + 16 <= end {
                let ext = u64::from_be_bytes(buf[off + 8..off + 16].try_into().unwrap()) as usize;
                (16, ext)
            } else if raw_sz == 0 {
                (8, end - off)
            } else {
                (8, raw_sz)
            };
            if sz < hdr || off + sz > end {
                break;
            }
            let typ = &buf[off + 4..off + 8];
            if depth == 0 && typ == b"moov" {
                walk(buf, off + hdr, off + sz, 1);
            } else if depth == 1 && typ == b"trak" {
                walk(buf, off + hdr, off + sz, 2);
            } else if depth == 2 && typ == b"edts" {
                buf[off + 4..off + 8].copy_from_slice(b"free");
            }
            off += sz;
        }
    }
    walk(buf, 0, buf.len(), 0);
}

/// Returns the byte offset immediately after a complete top-level `moov` box, if present.
fn find_moov_end(buf: &[u8]) -> Option<usize> {
    let mut off = 0usize;
    while off + 8 <= buf.len() {
        let raw_sz =
            u32::from_be_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]) as usize;
        let (hdr, sz) = if raw_sz == 1 {
            if off + 16 > buf.len() {
                return None;
            }
            let ext = u64::from_be_bytes(buf[off + 8..off + 16].try_into().ok()?) as usize;
            (16, ext)
        } else if raw_sz == 0 {
            return None;
        } else {
            (8, raw_sz)
        };
        if sz < hdr {
            return None;
        }
        let end = off.checked_add(sz)?;
        if end > buf.len() {
            return None;
        }
        if &buf[off + 4..off + 8] == b"moov" {
            return Some(end);
        }
        off = end;
    }
    None
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn url_expire_unix(url: &Url) -> Option<u64> {
    url.query_pairs()
        .find(|(k, _)| k == "expire")
        .and_then(|(_, v)| v.parse::<u64>().ok())
}

fn range_total_parts(
    status: u16,
    content_range: Option<&str>,
    start: u64,
    end: u64,
) -> Option<u64> {
    if status != 206 {
        return None;
    }
    let (span, total) = content_range?.strip_prefix("bytes ")?.split_once('/')?;
    let (first, last) = span.split_once('-')?;
    let total: u64 = total.parse().ok()?;
    let last: u64 = last.parse().ok()?;
    if first.parse::<u64>().ok()? == start
        && start <= last
        && last == end.min(total.checked_sub(1)?)
    {
        Some(total)
    } else {
        None
    }
}

fn range_total(response: &StreamResponse, start: u64, end: u64) -> Option<u64> {
    range_total_parts(
        response.status,
        response.content_range.as_deref(),
        start,
        end,
    )
}

struct LocalReader {
    file: fs::File,
    buf: Vec<u8>,
    buf_start: u64,
    buf_len: usize,
}

impl LocalReader {
    fn new(file: fs::File) -> Self {
        Self {
            file,
            buf: vec![0u8; LOCAL_READ_AHEAD],
            buf_start: 0,
            buf_len: 0,
        }
    }

    fn read_into(
        &mut self,
        pos: u64,
        max_len: usize,
        total: u64,
        out: &mut Vec<u8>,
    ) -> Result<usize> {
        let want = ((total - pos).min(max_len as u64)) as usize;
        if want == 0 {
            return Ok(0);
        }
        let buf_end = self.buf_start + self.buf_len as u64;
        if pos >= self.buf_start && pos < buf_end {
            let off = (pos - self.buf_start) as usize;
            let take = (self.buf_len - off).min(want);
            out.extend_from_slice(&self.buf[off..off + take]);
            return Ok(take);
        }
        if want >= self.buf.len() {
            self.file.seek(SeekFrom::Start(pos))?;
            let start = out.len();
            out.resize(start + want, 0);
            if let Err(error) = self.file.read_exact(&mut out[start..]) {
                out.truncate(start);
                return Err(error.into());
            }
            return Ok(want);
        }
        self.file.seek(SeekFrom::Start(pos))?;
        let to_read = ((total - pos) as usize).min(self.buf.len());
        self.file.read_exact(&mut self.buf[..to_read])?;
        self.buf_start = pos;
        self.buf_len = to_read;
        let take = to_read.min(want);
        out.extend_from_slice(&self.buf[..take]);
        Ok(take)
    }
}

#[derive(Clone)]
enum TailState {
    Idle,
    Fetching(u64),
    Ready { start: u64, data: Vec<u8> },
    Failed,
}

struct Segment {
    start: u64,
    expected_end: u64,
    data: Vec<u8>,
    done: bool,
    failed: bool,
}

struct StreamState {
    segments: Vec<Segment>,
    in_flight_prefetches: usize,
    last_read_pos: u64,
}

pub struct ActiveStream {
    url: String,
    local_file: Option<Mutex<LocalReader>>,
    expires_at: Option<u64>,
    total: u64,
    range_size: u64,
    net: NetClient,
    pub(crate) aborted: AtomicBool,
    abort_notify: tokio::sync::Notify,
    prefetch_enabled: AtomicBool,
    url_expired: AtomicBool,
    active_sessions: AtomicUsize,
    state: Mutex<StreamState>,
    cvar: Condvar,
    tail: Arc<(Mutex<TailState>, Condvar)>,
}

impl ActiveStream {
    fn new(
        url: String,
        total: u64,
        net: NetClient,
        initial_prefix: Vec<u8>,
        initial_expected_end: u64,
        initial_done: bool,
        tail: Arc<(Mutex<TailState>, Condvar)>,
    ) -> Arc<Self> {
        let seg0 = Segment {
            start: 0,
            expected_end: initial_expected_end,
            data: initial_prefix,
            done: initial_done,
            failed: false,
        };
        let expires_at = Url::parse(&url).ok().as_ref().and_then(url_expire_unix);
        Arc::new(Self {
            url,
            local_file: None,
            expires_at,
            total,
            range_size: CHUNK_SIZE as u64,
            net,
            aborted: AtomicBool::new(false),
            abort_notify: tokio::sync::Notify::new(),
            prefetch_enabled: AtomicBool::new(true),
            url_expired: AtomicBool::new(false),
            active_sessions: AtomicUsize::new(0),
            state: Mutex::new(StreamState {
                segments: vec![seg0],
                in_flight_prefetches: 0,
                last_read_pos: 0,
            }),
            cvar: Condvar::new(),
            tail,
        })
    }

    pub fn total(&self) -> u64 {
        self.total
    }

    pub fn is_usable(&self) -> bool {
        !self.aborted.load(Ordering::Relaxed)
            && !self.url_expired.load(Ordering::Relaxed)
            && self
                .expires_at
                .is_none_or(|expires| now_unix() + EXPIRE_MARGIN_SECS < expires)
    }

    pub fn acquire_session(&self) {
        self.active_sessions.fetch_add(1, Ordering::AcqRel);
        self.prefetch_enabled.store(true, Ordering::Relaxed);
    }

    pub fn release_session(&self) {
        if self.active_sessions.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.prefetch_enabled.store(false, Ordering::Relaxed);
            self.trim_cache(MAX_IDLE_CACHE_BYTES);
        }
        self.cvar.notify_all();
        self.tail.1.notify_all();
    }

    pub fn wake_waiters(&self) {
        self.cvar.notify_all();
        self.tail.1.notify_all();
        if self.aborted.load(Ordering::Relaxed) {
            self.abort_notify.notify_waiters();
        }
    }

    pub fn strip_edts_seg0(&self) {
        let mut guard = self.state.lock().unwrap();
        if let Some(seg0) = guard.segments.iter_mut().find(|s| s.start == 0) {
            strip_edts(&mut seg0.data);
        }
    }

    pub fn ensure_tail_prefetch(&self) {
        if self.local_file.is_some() || self.total <= 65_536 {
            return;
        }
        let tail_start = self.total.saturating_sub(TAIL_PREFETCH_SIZE as u64) & !4095;
        let mut guard = self.tail.0.lock().unwrap();
        if matches!(*guard, TailState::Idle) {
            *guard = TailState::Fetching(tail_start);
            spawn_tail_fetch(
                self.net.clone(),
                self.url.clone(),
                tail_start,
                self.total - 1,
                Arc::clone(&self.tail),
            );
        }
    }

    fn trim_cache(&self, max_bytes: usize) {
        let mut guard = self.state.lock().unwrap();
        let last_pos = guard.last_read_pos;
        loop {
            let total_bytes: usize = guard.segments.iter().map(|s| s.data.len()).sum();
            if total_bytes <= max_bytes {
                break;
            }
            // Keep segment 0 (`moov`) pinned; evict the completed segment farthest from last_pos.
            let victim = guard
                .segments
                .iter()
                .enumerate()
                .filter(|(_, s)| s.start != 0 && s.done)
                .max_by_key(|(_, s)| {
                    let mid = s.start + (s.data.len() as u64) / 2;
                    mid.abs_diff(last_pos)
                })
                .map(|(idx, _)| idx);
            let Some(idx) = victim else { break };
            guard.segments.remove(idx);
        }
    }

    async fn stream_into_segment_async(
        self: &Arc<Self>,
        seg_start: u64,
        seg_end: u64,
        is_prefetch: bool,
    ) {
        let mut succeeded = false;
        let mut got_auth_err = false;
        'attempts: for attempt in 0..2 {
            if self.aborted.load(Ordering::Relaxed) {
                break;
            }
            let current_len = {
                let guard = self.state.lock().unwrap();
                guard
                    .segments
                    .iter()
                    .find(|s| s.start == seg_start && s.expected_end == seg_end)
                    .map_or(0, |s| s.data.len() as u64)
            };
            let fetch_from = seg_start + current_len;
            if fetch_from > seg_end {
                succeeded = true;
                break;
            }
            let open_res = tokio::select! {
                _ = self.abort_notify.notified() => break 'attempts,
                res = self.net.open_async_stream(&self.url, Some((fetch_from, seg_end))) => res,
            };
            let mut stream = match open_res {
                Ok(r) => r,
                Err(e) => {
                    let msg = e.to_string();
                    if msg.contains("status 403") || msg.contains("status 410") {
                        got_auth_err = true;
                        break;
                    }
                    if attempt == 0 {
                        continue;
                    }
                    break;
                }
            };
            if range_total_parts(
                stream.status,
                stream.content_range.as_deref(),
                fetch_from,
                seg_end,
            ) != Some(self.total)
                && !(fetch_from == 0 && stream.status == 200)
            {
                continue;
            }
            let mut written = current_len;
            let expected_len = seg_end - seg_start + 1;
            while written < expected_len {
                if self.aborted.load(Ordering::Relaxed) {
                    break 'attempts;
                }
                let next = tokio::select! {
                    _ = self.abort_notify.notified() => break 'attempts,
                    res = stream.next_chunk() => res,
                };
                match next {
                    Ok(None) => continue 'attempts,
                    Ok(Some(chunk)) => {
                        let take = ((expected_len - written) as usize).min(chunk.len());
                        if take > 0 {
                            let mut guard = self.state.lock().unwrap();
                            if let Some(seg) = guard
                                .segments
                                .iter_mut()
                                .find(|s| s.start == seg_start && s.expected_end == seg_end)
                            {
                                seg.data.extend_from_slice(&chunk[..take]);
                            }
                            written += take as u64;
                            self.cvar.notify_all();
                        }
                    }
                    Err(_) if attempt == 0 => continue 'attempts,
                    Err(_) => break 'attempts,
                }
            }
            succeeded = true;
            break;
        }

        if got_auth_err {
            self.url_expired.store(true, Ordering::Relaxed);
        }
        {
            let mut guard = self.state.lock().unwrap();
            if is_prefetch {
                guard.in_flight_prefetches = guard.in_flight_prefetches.saturating_sub(1);
            }
            if let Some(seg) = guard
                .segments
                .iter_mut()
                .find(|s| s.start == seg_start && s.expected_end == seg_end)
            {
                if succeeded {
                    seg.done = true;
                } else {
                    seg.failed = true;
                }
            }
            self.cvar.notify_all();
        }
        self.trim_cache(MAX_ACTIVE_CACHE_BYTES);
    }

    async fn drain_initial_reader_async(
        self: &Arc<Self>,
        cur: bytes::Bytes,
        pos: usize,
        mut rx: tokio::sync::mpsc::Receiver<Result<bytes::Bytes>>,
        seg_end: u64,
        mut already: u64,
    ) {
        let expected_len = seg_end + 1;
        let mut ok = true;
        if pos < cur.len() && already < expected_len {
            let take = ((expected_len - already) as usize).min(cur.len() - pos);
            if take > 0 {
                let mut guard = self.state.lock().unwrap();
                if let Some(seg) = guard
                    .segments
                    .iter_mut()
                    .find(|s| s.start == 0 && s.expected_end == seg_end)
                {
                    seg.data.extend_from_slice(&cur[pos..pos + take]);
                }
                already += take as u64;
                self.cvar.notify_all();
            }
        }
        while already < expected_len {
            if self.aborted.load(Ordering::Relaxed) {
                ok = false;
                break;
            }
            let msg = tokio::select! {
                _ = self.abort_notify.notified() => {
                    ok = false;
                    break;
                }
                msg = rx.recv() => msg,
            };
            match msg {
                Some(Ok(chunk)) => {
                    let take = ((expected_len - already) as usize).min(chunk.len());
                    if take > 0 {
                        let mut guard = self.state.lock().unwrap();
                        if let Some(seg) = guard
                            .segments
                            .iter_mut()
                            .find(|s| s.start == 0 && s.expected_end == seg_end)
                        {
                            seg.data.extend_from_slice(&chunk[..take]);
                        }
                        already += take as u64;
                        self.cvar.notify_all();
                    }
                }
                Some(Err(_)) => {
                    ok = false;
                    break;
                }
                None => break,
            }
        }
        drop(rx);
        if ok && already == expected_len {
            let mut guard = self.state.lock().unwrap();
            if let Some(seg) = guard
                .segments
                .iter_mut()
                .find(|s| s.start == 0 && s.expected_end == seg_end)
            {
                seg.done = true;
            }
            self.cvar.notify_all();
        } else if !self.aborted.load(Ordering::Relaxed) {
            // Seamlessly resume the remaining tail of segment 0 via Range request.
            self.stream_into_segment_async(0, seg_end, false).await;
        } else {
            let mut guard = self.state.lock().unwrap();
            if let Some(seg) = guard
                .segments
                .iter_mut()
                .find(|s| s.start == 0 && s.expected_end == seg_end)
            {
                seg.failed = true;
            }
            self.cvar.notify_all();
        }
    }

    fn maybe_spawn_segment(
        self: &Arc<Self>,
        guard: &mut StreamState,
        pos: u64,
        is_prefetch: bool,
    ) -> bool {
        if pos >= self.total {
            return false;
        }
        if guard
            .segments
            .iter()
            .any(|s| pos >= s.start && pos <= s.expected_end && !s.failed)
        {
            return false;
        }
        let mut seg_end = (pos + self.range_size - 1).min(self.total.saturating_sub(1));
        for other in &guard.segments {
            if !other.failed && other.start > pos && other.start <= seg_end {
                seg_end = other.start - 1;
            }
        }
        if seg_end < pos {
            return false;
        }
        guard.segments.push(Segment {
            start: pos,
            expected_end: seg_end,
            data: Vec::with_capacity((seg_end - pos + 1) as usize),
            done: false,
            failed: false,
        });
        if is_prefetch {
            guard.in_flight_prefetches += 1;
        }
        let this = Arc::clone(self);
        self.net.spawn(async move {
            this.stream_into_segment_async(pos, seg_end, is_prefetch)
                .await;
        });
        true
    }

    /// Append available bytes at `pos` to a caller-owned buffer.
    pub fn read_into(
        self: &Arc<Self>,
        pos: u64,
        max_len: usize,
        conn_aborted: &AtomicBool,
        out: &mut Vec<u8>,
    ) -> Result<usize> {
        if pos >= self.total || max_len == 0 {
            return Ok(0);
        }
        if let Some(file) = &self.local_file {
            ensure!(
                !conn_aborted.load(Ordering::Relaxed) && !self.aborted.load(Ordering::Relaxed),
                "Stream aborted"
            );
            let mut reader = file.lock().unwrap();
            return reader.read_into(pos, max_len, self.total, out);
        }

        // Fast path: check pinned tail buffer if reading near the end of the file.
        if pos >= self.total.saturating_sub(TAIL_PREFETCH_SIZE as u64 + 4096) {
            let mut t_guard = self.tail.0.lock().unwrap();
            loop {
                if conn_aborted.load(Ordering::Relaxed) || self.aborted.load(Ordering::Relaxed) {
                    bail!("Stream aborted");
                }
                match &*t_guard {
                    TailState::Ready { start, data } if pos >= *start => {
                        let off = (pos - *start) as usize;
                        if off < data.len() {
                            let take = (data.len() - off).min(max_len);
                            out.extend_from_slice(&data[off..off + take]);
                            return Ok(take);
                        }
                        break;
                    }
                    TailState::Fetching(t_start) if pos >= *t_start => {
                        let (g, _) = self
                            .tail
                            .1
                            .wait_timeout(t_guard, Duration::from_millis(40))
                            .unwrap();
                        t_guard = g;
                    }
                    _ => break,
                }
            }
        }

        let mut retries = 0u8;
        let mut guard = self.state.lock().unwrap();
        loop {
            if conn_aborted.load(Ordering::Relaxed) || self.aborted.load(Ordering::Relaxed) {
                bail!("Stream aborted");
            }
            guard.last_read_pos = pos;

            if let Some(idx) = guard
                .segments
                .iter()
                .position(|s| pos >= s.start && pos <= s.expected_end)
            {
                let (seg_start, seg_end, seg_len, seg_done, seg_failed) = {
                    let seg = &guard.segments[idx];
                    (
                        seg.start,
                        seg.expected_end,
                        seg.data.len(),
                        seg.done,
                        seg.failed,
                    )
                };
                let avail = seg_start + seg_len as u64;
                if pos < avail {
                    let off = (pos - seg_start) as usize;
                    let take = (seg_len - off).min(max_len);
                    out.extend_from_slice(&guard.segments[idx].data[off..off + take]);
                    if self.prefetch_enabled.load(Ordering::Relaxed)
                        && guard.in_flight_prefetches < 2
                        && pos + (self.range_size - CHUNK_SIZE as u64 + LOOKAHEAD_THRESHOLD)
                            > seg_end
                        && seg_end + 1 < self.total
                    {
                        self.maybe_spawn_segment(&mut guard, seg_end + 1, true);
                    }
                    return Ok(take);
                }
                if !seg_done && !seg_failed {
                    let (g, _) = self
                        .cvar
                        .wait_timeout(guard, Duration::from_millis(40))
                        .unwrap();
                    guard = g;
                    continue;
                }
                if seg_failed {
                    if seg_start == 0 && seg_len > 0 {
                        // Preserve the stripped `moov` prefix in segment 0.
                        let seg = &mut guard.segments[idx];
                        seg.expected_end = seg_len as u64 - 1;
                        seg.done = true;
                        seg.failed = false;
                    } else {
                        guard.segments.remove(idx);
                    }
                    if retries == 0 {
                        retries += 1;
                        self.maybe_spawn_segment(&mut guard, pos, false);
                        continue;
                    }
                    bail!("Failed to fetch stream range");
                }
                // Segment completed cleanly before `pos` (EOF reached early).
                return Ok(0);
            }

            self.maybe_spawn_segment(&mut guard, pos, false);
            let (g, _) = self
                .cvar
                .wait_timeout(guard, Duration::from_millis(40))
                .unwrap();
            guard = g;
        }
    }
}

struct Session {
    stream: Arc<ActiveStream>,
    aborted: Arc<AtomicBool>,
}

struct Bridge {
    port: u16,
    sessions: Arc<Mutex<HashMap<u64, Session>>>,
}

impl Bridge {
    fn start() -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let sessions: Arc<Mutex<HashMap<u64, Session>>> = Arc::new(Mutex::new(HashMap::new()));
        let state = sessions.clone();
        thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(stream) = conn else { break };
                let st = state.clone();
                thread::spawn(move || serve_conn(stream, st));
            }
        });
        Ok(Self { port, sessions })
    }

    fn register(&self, stream: Arc<ActiveStream>) -> (u64, Url) {
        let token = fastrand::u64(1..);
        stream.active_sessions.fetch_add(1, Ordering::AcqRel);
        stream.prefetch_enabled.store(true, Ordering::Relaxed);
        let session = Session {
            stream,
            aborted: Arc::new(AtomicBool::new(false)),
        };
        self.sessions.lock().unwrap().insert(token, session);
        let url = Url::parse(&format!("http://127.0.0.1:{}/{token}.m4a", self.port)).unwrap();
        (token, url)
    }

    fn unregister(&self, token: u64) {
        let removed = self.sessions.lock().unwrap().remove(&token);
        if let Some(session) = removed {
            session.aborted.store(true, Ordering::Relaxed);
            if session
                .stream
                .active_sessions
                .fetch_sub(1, Ordering::AcqRel)
                == 1
            {
                session
                    .stream
                    .prefetch_enabled
                    .store(false, Ordering::Relaxed);
                session.stream.trim_cache(MAX_IDLE_CACHE_BYTES);
            }
            session.stream.cvar.notify_all();
            session.stream.tail.1.notify_all();
        }
    }
}

fn read_http_head(stream: &mut TcpStream) -> Option<String> {
    let mut buf = Vec::with_capacity(1024);
    let mut byte = [0u8; 1024];
    loop {
        let n = stream.read(&mut byte).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&byte[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() > 16384 {
            break;
        }
    }
    String::from_utf8(buf).ok()
}

fn parse_range(hdr: &str, total: u64) -> Option<(u64, u64)> {
    let spec = hdr.trim().strip_prefix("bytes=")?;
    let (s, e) = spec.split_once('-')?;
    if s.is_empty() {
        let suffix: u64 = e.trim().parse().ok()?;
        if suffix == 0 || total == 0 {
            return None;
        }
        return Some((total.saturating_sub(suffix), total - 1));
    }
    let start: u64 = s.trim().parse().ok()?;
    let end = if e.trim().is_empty() {
        total.saturating_sub(1)
    } else {
        e.trim().parse::<u64>().ok()?.min(total.saturating_sub(1))
    };
    (start <= end && start < total).then_some((start, end))
}

fn serve_conn(mut conn: TcpStream, sessions: Arc<Mutex<HashMap<u64, Session>>>) {
    let mut bytes = Vec::new();
    let _ = conn.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = conn.set_nodelay(true);
    while let Some(req) = read_http_head(&mut conn) {
        let mut lines = req.lines();
        let Some(req_line) = lines.next() else { break };
        let mut parts = req_line.split_whitespace();
        let method = parts.next().unwrap_or("");
        let path = parts.next().unwrap_or("");
        let mut range_hdr = None;
        let mut close = false;
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                if k.eq_ignore_ascii_case("range") {
                    range_hdr = Some(v.trim().to_owned());
                } else if k.eq_ignore_ascii_case("connection") && v.eq_ignore_ascii_case("close") {
                    close = true;
                }
            }
        }
        let token = path
            .trim_start_matches('/')
            .strip_suffix(".m4a")
            .and_then(|s| s.parse::<u64>().ok());
        let session = token.and_then(|tok| {
            sessions
                .lock()
                .unwrap()
                .get(&tok)
                .map(|s| (s.stream.clone(), s.aborted.clone()))
        });
        let Some((active, conn_aborted)) = session else {
            let _ = conn.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
            break;
        };
        let total = active.total;
        if method == "HEAD" {
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: audio/mp4\r\nAccept-Ranges: bytes\r\nContent-Length: {total}\r\n\r\n"
            );
            if conn.write_all(hdr.as_bytes()).is_err() {
                break;
            }
            if close {
                break;
            }
            continue;
        }
        if method != "GET" {
            let _ = conn.write_all(b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            break;
        }
        let (start, end, status, extra) = if let Some(rh) = range_hdr {
            match parse_range(&rh, total) {
                Some((s, e)) => (
                    s,
                    e,
                    "206 Partial Content",
                    format!("Content-Range: bytes {s}-{e}/{total}\r\n"),
                ),
                None => {
                    let hdr = format!(
                        "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = conn.write_all(hdr.as_bytes());
                    break;
                }
            }
        } else {
            (0, total.saturating_sub(1), "200 OK", String::new())
        };
        let len = if total == 0 { 0 } else { end - start + 1 };
        let hdr = format!(
            "HTTP/1.1 {status}\r\nContent-Type: audio/mp4\r\nAccept-Ranges: bytes\r\n{extra}Content-Length: {len}\r\n\r\n"
        );
        if conn.write_all(hdr.as_bytes()).is_err() {
            break;
        }
        let mut pos = start;
        while pos <= end
            && !conn_aborted.load(Ordering::Relaxed)
            && !active.aborted.load(Ordering::Relaxed)
        {
            let want = ((end - pos + 1).min(65_536)) as usize;
            bytes.clear();
            let Ok(len) = active.read_into(pos, want, &conn_aborted, &mut bytes) else {
                break;
            };
            if len == 0 || conn.write_all(&bytes).is_err() {
                break;
            }
            pos += len as u64;
        }
        if pos <= end || close {
            break;
        }
    }
}

#[derive(Clone)]
struct CachedTrack {
    id: String,
    stream: Option<Arc<ActiveStream>>,
    hls_url: Option<Url>,
    format: &'static str,
    alternate: Option<Url>,
    title: Option<String>,
    artist: Option<String>,
    duration: Option<f64>,
    loudness_db: Option<f32>,
    expires_at: Option<u64>,
    timing: Option<ResolveTiming>,
}

impl CachedTrack {
    fn is_valid(&self) -> bool {
        if let Some(exp) = self.expires_at
            && now_unix() + EXPIRE_MARGIN_SECS >= exp
        {
            return false;
        }
        if let Some(s) = &self.stream
            && s.url_expired.load(Ordering::Relaxed)
        {
            return false;
        }
        true
    }
}

struct InFlight {
    done: Mutex<Option<Result<(CachedTrack, bool), String>>>,
    cvar: Condvar,
}

struct ResolverCore {
    net: NetClient,
    data_dir: Option<PathBuf>,
    base_client: Value,
    visitor_data: Mutex<Option<(String, u64)>>,
    visitor_lock: Mutex<()>,
    bridge: Mutex<Option<Bridge>>,
    cache: Mutex<VecDeque<CachedTrack>>,
    in_flight: Mutex<HashMap<String, Arc<InFlight>>>,
    startup_files: Mutex<()>,
}

#[derive(Serialize, Deserialize)]
struct StartupMetadata {
    url: Url,
    alternate: Option<Url>,
    title: Option<String>,
    artist: Option<String>,
    duration: Option<f64>,
    #[serde(default)]
    loudness_db: Option<f32>,
    total: u64,
}

#[derive(Serialize, Deserialize)]
struct CachedVisitor {
    visitor_data: String,
    fetched_at: u64,
}

#[derive(Clone)]
pub struct Resolver {
    core: Arc<ResolverCore>,
}

fn https_url(value: &Value) -> Option<Url> {
    Url::parse(value.as_str()?)
        .ok()
        .filter(|u| u.scheme() == "https")
}

fn spawn_tail_fetch(
    net: NetClient,
    url: String,
    tail_start: u64,
    tail_end: u64,
    tail_slot: Arc<(Mutex<TailState>, Condvar)>,
) {
    let spawner = net.clone();
    spawner.spawn(async move {
        let mut fetched = None;
        let expected_len = (tail_end - tail_start + 1) as usize;
        for attempt in 0..2 {
            match net
                .open_async_stream(&url, Some((tail_start, tail_end)))
                .await
            {
                Ok(mut stream)
                    if range_total_parts(
                        stream.status,
                        stream.content_range.as_deref(),
                        tail_start,
                        tail_end,
                    ) == Some(tail_end + 1) =>
                {
                    let mut data = Vec::with_capacity(expected_len);
                    while data.len() < expected_len {
                        match stream.next_chunk().await {
                            Ok(Some(chunk)) => {
                                let take = (expected_len - data.len()).min(chunk.len());
                                data.extend_from_slice(&chunk[..take]);
                            }
                            Ok(None) => break,
                            Err(_) => {
                                data.clear();
                                break;
                            }
                        }
                    }
                    if data.len() == expected_len {
                        fetched = Some(data);
                        break;
                    }
                    if attempt == 0 {
                        continue;
                    }
                }
                Err(_) if attempt == 0 => continue,
                _ => break,
            }
        }
        let mut guard = tail_slot.0.lock().unwrap();
        *guard = match fetched {
            Some(data) => TailState::Ready {
                start: tail_start,
                data,
            },
            None => TailState::Failed,
        };
        tail_slot.1.notify_all();
    });
}

impl Resolver {
    #[allow(dead_code)]
    pub fn new() -> Self {
        let net = NetClient::new(USER_AGENT).expect("NetClient init");
        Self::new_with(net, None)
    }

    pub fn new_with(net: NetClient, data_dir: Option<PathBuf>) -> Self {
        let cached_visitor = data_dir
            .as_ref()
            .and_then(|d| fs::read(d.join("visitor.json")).ok())
            .and_then(|b| serde_json::from_slice::<CachedVisitor>(&b).ok())
            .filter(|v| !v.visitor_data.is_empty() && now_unix() < v.fetched_at + VISITOR_TTL_SECS)
            .map(|v| (v.visitor_data, v.fetched_at));

        Self {
            core: Arc::new(ResolverCore {
                net,
                data_dir,
                base_client: json!({
                    "clientName":"VISIONOS", "clientVersion":CLIENT_VERSION, "hl":"en",
                    "deviceMake":"Apple", "deviceModel":"RealityDevice17,1",
                    "osName":"visionOS", "osVersion":"26.5.23O471", "userAgent":USER_AGENT
                }),
                visitor_data: Mutex::new(cached_visitor),
                visitor_lock: Mutex::new(()),
                bridge: Mutex::new(None),
                cache: Mutex::new(VecDeque::new()),
                in_flight: Mutex::new(HashMap::new()),
                startup_files: Mutex::new(()),
            }),
        }
    }

    /// Pre-warm HTTP/2 TLS socket to `www.youtube.com` and load/refresh `visitorData`.
    pub fn warm_up(&self) {
        self.core.net.prewarm_host("www.youtube.com");
        let need_refresh = {
            let guard = self.core.visitor_data.lock().unwrap();
            match guard.as_ref() {
                Some((_, fetched_at)) => now_unix() >= fetched_at + VISITOR_REFRESH_SECS,
                None => true,
            }
        };
        if need_refresh {
            let _ = self.fetch_and_store_visitor_data();
        }
    }

    pub fn release_token(&self, token: u64) {
        if let Some(bridge) = self.core.bridge.lock().unwrap().as_ref() {
            bridge.unregister(token);
        }
    }

    pub fn register_fallback(&self, active: &Arc<ActiveStream>) -> Result<(u64, Url)> {
        self.register_stream(Arc::clone(active))
    }

    pub fn invalidate(&self, id: &str) {
        let _files = self.core.startup_files.lock().unwrap();
        if let Some(path) = self.startup_path(id) {
            let _ = fs::remove_file(path);
        }
        let mut cache = self.core.cache.lock().unwrap();
        let mut i = 0;
        while i < cache.len() {
            if cache[i].id == id {
                if let Some(old) = cache.remove(i)
                    && let Some(stream) = old.stream
                {
                    stream.url_expired.store(true, Ordering::Relaxed);
                    if stream.active_sessions.load(Ordering::Acquire) == 0 {
                        stream.aborted.store(true, Ordering::Relaxed);
                        stream.wake_waiters();
                    }
                }
            } else {
                i += 1;
            }
        }
    }

    fn startup_path(&self, id: &str) -> Option<PathBuf> {
        if id.len() != 11
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return None;
        }
        Some(
            self.core
                .data_dir
                .as_ref()?
                .join("startup-v1")
                .join(format!("{id}.bin")),
        )
    }

    fn startup_get(&self, id: &str) -> Option<CachedTrack> {
        let path = self.startup_path(id)?;
        let file = fs::File::open(path).ok()?;
        let max_bytes = STARTUP_HEADER_BYTES + 1 + STARTUP_CACHE_BYTES;
        let file_len = file.metadata().ok()?.len();
        if file_len > max_bytes as u64 {
            return None;
        }
        let mut bytes = Vec::with_capacity(file_len as usize);
        file.take(max_bytes as u64 + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        let split = bytes.iter().position(|&b| b == b'\n')?;
        if split > STARTUP_HEADER_BYTES || bytes.len() > max_bytes {
            return None;
        }
        let meta: StartupMetadata = serde_json::from_slice(&bytes[..split]).ok()?;
        let expires_at = url_expire_unix(&meta.url)?;
        if now_unix() + EXPIRE_MARGIN_SECS >= expires_at || meta.url.scheme() != "https" {
            return None;
        }
        let prefix = bytes.split_off(split + 1);
        if prefix.len() as u64 != meta.total.min(STARTUP_CACHE_BYTES as u64)
            || find_moov_end(&prefix).is_none()
        {
            return None;
        }
        let end = prefix.len() as u64 - 1;
        let active = ActiveStream::new(
            meta.url.into(),
            meta.total,
            self.core.net.clone(),
            prefix,
            end,
            true,
            Arc::new((Mutex::new(TailState::Idle), Condvar::new())),
        );
        Some(CachedTrack {
            id: id.to_owned(),
            stream: Some(active),
            hls_url: None,
            format: "audio/mp4 (AAC)",
            alternate: meta.alternate,
            title: meta.title,
            artist: meta.artist,
            duration: meta.duration,
            loudness_db: meta.loudness_db,
            expires_at: Some(expires_at),
            timing: None,
        })
    }

    fn startup_put(&self, id: &str, meta: StartupMetadata, active: &ActiveStream) -> Result<()> {
        let Some(path) = self.startup_path(id) else {
            return Ok(());
        };
        let header = serde_json::to_vec(&meta)?;
        let len = meta.total.min(STARTUP_CACHE_BYTES as u64) as usize;
        if header.len() > STARTUP_HEADER_BYTES || len == 0 {
            return Ok(());
        }
        let mut bytes = header;
        bytes.push(b'\n');
        {
            let state = active.state.lock().unwrap();
            let Some(prefix) = state
                .segments
                .iter()
                .find(|s| s.start == 0)
                .and_then(|s| s.data.get(..len))
                .filter(|prefix| find_moov_end(prefix).is_some())
            else {
                return Ok(());
            };
            bytes.extend_from_slice(prefix);
        }
        let _files = self.core.startup_files.lock().unwrap();
        if !active.is_usable() {
            return Ok(());
        }
        let dir = path.parent().context("Missing startup cache directory")?;
        fs::create_dir_all(dir)?;
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        if let Err(err) = fs::write(&temp, bytes).and_then(|()| fs::rename(&temp, &path)) {
            let _ = fs::remove_file(temp);
            return Err(err.into());
        }

        let mut entries: Vec<_> = fs::read_dir(dir)?
            .filter_map(|file| {
                let file = file.ok()?;
                let name = file.file_name();
                let stem = name.to_str()?.strip_suffix(".bin")?;
                if stem.len() != 11
                    || !stem
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                {
                    return None;
                }
                Some((file.metadata().ok()?.modified().ok()?, file.path()))
            })
            .collect();
        entries.sort_unstable();
        let excess = entries.len().saturating_sub(STARTUP_CACHE_TRACKS);
        for (_, path) in entries.into_iter().take(excess) {
            let _ = fs::remove_file(path);
        }
        Ok(())
    }

    fn fetch_and_store_visitor_data(&self) -> Result<String> {
        let _guard = self.core.visitor_lock.lock().unwrap();
        if let Some((v, fetched_at)) = self.core.visitor_data.lock().unwrap().clone()
            && now_unix() < fetched_at + VISITOR_REFRESH_SECS
        {
            return Ok(v);
        }
        let session = self.post_raw(
            "visitor_id",
            "responseContext(visitorData)",
            "101",
            self.core.base_client.clone(),
            json!({}),
            None,
        )?;
        let visitor = session["responseContext"]["visitorData"]
            .as_str()
            .context("YouTube did not provide a visitor session")?
            .to_owned();
        let now = now_unix();
        *self.core.visitor_data.lock().unwrap() = Some((visitor.clone(), now));
        if let Some(dir) = &self.core.data_dir
            && let Ok(bytes) = serde_json::to_vec(&CachedVisitor {
                visitor_data: visitor.clone(),
                fetched_at: now,
            })
        {
            let _ = fs::write(dir.join("visitor.json"), bytes);
        }
        Ok(visitor)
    }

    fn ensure_visitor_data(&self) -> Result<String> {
        if let Some((v, fetched_at)) = self.core.visitor_data.lock().unwrap().clone()
            && now_unix() < fetched_at + VISITOR_TTL_SECS
        {
            return Ok(v);
        }
        self.fetch_and_store_visitor_data()
    }

    fn post_raw(
        &self,
        method: &str,
        fields: &str,
        client_id: &str,
        mut client: Value,
        mut body: Value,
        visitor: Option<&str>,
    ) -> Result<Value> {
        if let Some(v) = visitor {
            client["visitorData"] = json!(v);
        }
        body["context"] = json!({"client": client});
        let version = body["context"]["client"]["clientVersion"]
            .as_str()
            .context("Missing YouTube client version")?;
        let user_agent = body["context"]["client"]["userAgent"]
            .as_str()
            .unwrap_or(USER_AGENT);
        let endpoint = format!(
            "https://www.youtube.com/youtubei/v1/{method}?prettyPrint=false&fields={fields}"
        );
        let payload = serde_json::to_vec(&body)?;
        let raw = self.core.net.post_json(
            &endpoint,
            &[
                ("X-YouTube-Client-Name", client_id),
                ("X-YouTube-Client-Version", version),
                ("User-Agent", user_agent),
            ],
            payload,
        )?;
        Ok(serde_json::from_slice(&raw)?)
    }

    fn audio_playlist(&self, master_url: Url) -> Result<Stream> {
        let text = self
            .core
            .net
            .get_text(master_url.as_str())
            .map_err(|_| anyhow!("Could not open the YouTube audio playlist"))?;
        let master = m3u8_rs::parse_master_playlist_res(text.as_bytes())
            .map_err(|_| anyhow!("Invalid YouTube audio playlist"))?;
        let rendition = master
            .alternatives
            .iter()
            .filter(|a| a.media_type == AlternativeMediaType::Audio && a.uri.is_some())
            .max_by_key(|a| (a.default, a.group_id == "234", a.autoselect))
            .and_then(|a| a.uri.as_deref())
            .context("YouTube offered no audio-only HLS rendition")?;
        let url = master_url.join(rendition)?;
        ensure!(url.scheme() == "https", "Invalid audio playlist URL");
        Ok(Stream {
            active: None,
            url: Some(url),
            format: "audio-only HLS",
            alternate: None,
            title: None,
            artist: None,
            duration: None,
            loudness_db: None,
            token: None,
            from_cache: false,
            timing: None,
        })
    }

    fn open_proxied(
        &self,
        remote: Url,
        hint_len: Option<u64>,
        initial_fetch: usize,
        startup: Option<(String, StartupMetadata)>,
    ) -> Result<(Arc<ActiveStream>, u64, u64, String)> {
        let cdn_host = remote.host_str().unwrap_or_default().to_owned();

        let initial_end = match hint_len {
            Some(h) if h > 0 => (initial_fetch as u64 - 1).min(h - 1),
            _ => initial_fetch as u64 - 1,
        };
        let t_hdr = Instant::now();
        let resp = self
            .core
            .net
            .get_stream(remote.as_str(), Some((0, initial_end)))?;
        let cdn_hdr_ms = t_hdr.elapsed().as_millis() as u64;
        let total_from_range = if resp.status == 206 {
            Some(
                range_total(&resp, 0, initial_end)
                    .context("Unexpected initial audio byte range")?,
            )
        } else {
            resp.content_length
        };

        let t_moov = Instant::now();
        let mut reader = resp.reader;
        let mut prefix = Vec::with_capacity(16 * 1024);
        let mut buf = [0u8; 8192];
        let mut eof = false;
        while prefix.len() < MOOV_SCAN_LIMIT {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                eof = true;
                break;
            }
            prefix.extend_from_slice(&buf[..n]);
            if find_moov_end(&prefix).is_some() {
                break;
            }
        }
        let moov_ms = t_moov.elapsed().as_millis() as u64;

        let total = total_from_range.or(hint_len).unwrap_or(prefix.len() as u64);
        ensure!(!prefix.is_empty() && total > 0, "Empty audio stream");

        let initial_expected_end = initial_end.min(total - 1);
        let prefix_len = prefix.len() as u64;
        let initial_done = eof || prefix_len > initial_expected_end;
        let tail = Arc::new((Mutex::new(TailState::Idle), Condvar::new()));

        let active = ActiveStream::new(
            remote.into(),
            total,
            self.core.net.clone(),
            prefix,
            initial_expected_end,
            initial_done,
            tail,
        );

        if !initial_done || startup.is_some() {
            let worker_stream = Arc::clone(&active);
            let resolver = self.clone();
            if !initial_done {
                let (cur, pos, rx) = reader.into_async();
                self.core.net.spawn(async move {
                    worker_stream
                        .drain_initial_reader_async(cur, pos, rx, initial_expected_end, prefix_len)
                        .await;
                    if let Some((id, mut meta)) = startup {
                        meta.total = total;
                        tokio::task::spawn_blocking(move || {
                            let _ = resolver.startup_put(&id, meta, &worker_stream);
                        });
                    }
                });
            } else if let Some((id, mut meta)) = startup {
                meta.total = total;
                self.core.net.spawn_blocking(move || {
                    let _ = resolver.startup_put(&id, meta, &worker_stream);
                });
            }
        }
        Ok((active, cdn_hdr_ms, moov_ms, cdn_host))
    }

    fn register_stream(&self, active: Arc<ActiveStream>) -> Result<(u64, Url)> {
        active.strip_edts_seg0();
        active.ensure_tail_prefetch();
        let mut guard = self.core.bridge.lock().unwrap();
        if guard.is_none() {
            *guard = Some(Bridge::start()?);
        }
        Ok(guard.as_ref().unwrap().register(active))
    }

    fn materialize(&self, entry: &CachedTrack, from_cache: bool) -> Result<Stream> {
        Ok(Stream {
            active: entry.stream.clone(),
            url: entry.hls_url.clone(),
            format: entry.format,
            alternate: entry.alternate.clone(),
            title: entry.title.clone(),
            artist: entry.artist.clone(),
            duration: entry.duration,
            loudness_db: entry.loudness_db,
            token: None,
            from_cache,
            timing: entry.timing.clone(),
        })
    }

    fn cache_get(&self, id: &str) -> Option<CachedTrack> {
        let mut cache = self.core.cache.lock().unwrap();
        let pos = cache.iter().position(|e| e.id == id)?;
        let entry = cache.remove(pos)?;
        if entry.is_valid() {
            let copy = entry.clone();
            cache.push_back(entry);
            Some(copy)
        } else {
            if let Some(stream) = entry.stream
                && stream.active_sessions.load(Ordering::Acquire) == 0
            {
                stream.aborted.store(true, Ordering::Relaxed);
                stream.cvar.notify_all();
            }
            None
        }
    }

    fn cache_put(&self, entry: CachedTrack) {
        let mut cache = self.core.cache.lock().unwrap();
        cache.retain(|e| e.id != entry.id);
        cache.push_back(entry);
        while cache.len() > MAX_CACHED_TRACKS {
            cache.pop_front();
        }
    }

    fn resolve_uncached(&self, id: &str, initial_fetch: usize) -> Result<CachedTrack> {
        let visitor = self.ensure_visitor_data()?;
        let t_api = Instant::now();
        let mut reply = self.post_raw(
            "player",
            PLAYER_FIELDS,
            "101",
            self.core.base_client.clone(),
            json!({"videoId": id}),
            Some(&visitor),
        )?;
        let status = &reply["playabilityStatus"];
        let status_code = status["status"].as_str();
        let reason = status["reason"].as_str();
        let age_restricted = matches!(
            status_code,
            Some("AGE_CHECK_REQUIRED" | "AGE_VERIFICATION_REQUIRED")
        ) || reason.is_some_and(|reason| {
            let reason = reason.to_ascii_lowercase();
            reason.contains("confirm your age") || reason.contains("verify your age")
        });
        let login_required = status_code == Some("LOGIN_REQUIRED");
        if (age_restricted || login_required || status_code == Some("UNPLAYABLE"))
            && let Ok(fallback) = self.post_raw(
                "player",
                PLAYER_FIELDS,
                "92",
                json!({
                    "clientName": "IOS_PRODUCER",
                    "clientVersion": "0.147.945",
                    "hl": "en",
                    "deviceMake": "Apple",
                    "deviceModel": "iPhone16,2",
                    "osName": "iPhone",
                    "osVersion": "18.3.2.22D82",
                    "userAgent": "com.google.ios.youtubeproducer/0.147.945 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)"
                }),
                json!({"videoId": id}),
                Some(&visitor),
            )
            && fallback["playabilityStatus"]["status"] == "OK"
            && fallback["videoDetails"]["videoId"] == id
        {
            reply = fallback;
        } else if status_code != Some("OK") {
            if age_restricted {
                bail!("YouTube has age-restricted this upload");
            }
            if login_required {
                bail!("YouTube requires an account to play this upload");
            }
            bail!(
                "{}",
                reason
                    .or(status_code)
                    .unwrap_or("YouTube could not play this track")
            );
        }
        let api_ms = t_api.elapsed().as_millis() as u64;
        let details = &reply["videoDetails"];
        ensure!(
            details["videoId"] == id,
            "YouTube returned a different track"
        );
        let data = &reply["streamingData"];
        let alternate = https_url(&data["hlsManifestUrl"]);
        let direct = data["adaptiveFormats"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|f| {
                f["mimeType"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("audio/mp4") && s.contains("mp4a"))
                    && f["drmFamilies"].is_null()
            })
            .filter_map(|f| {
                let url = https_url(&f["url"])?;
                let clen = f["contentLength"]
                    .as_str()
                    .and_then(|s| s.parse::<u64>().ok())
                    .or_else(|| f["contentLength"].as_u64());
                Some((f, url, clen))
            })
            .max_by_key(|(f, _, _)| {
                (
                    f["audioTrack"]["audioIsDefault"].as_bool().unwrap_or(true),
                    f["isDrc"] != true,
                    f["bitrate"].as_u64().unwrap_or(0),
                )
            });

        let title = details["title"].as_str().map(str::to_owned);
        let artist = details["author"].as_str().map(str::to_owned);
        let duration = details["lengthSeconds"]
            .as_str()
            .and_then(|s| s.parse::<u64>().ok())
            .map(|s| s as f64);
        let loudness_db = reply["playerConfig"]["audioConfig"]["loudnessDb"]
            .as_f64()
            .filter(|v| v.is_finite())
            .map(|v| v as f32);

        let entry = if let Some((_, url, clen)) = direct {
            let expires_at = url_expire_unix(&url);
            let startup = expires_at.and(self.startup_path(id)).map(|_| {
                (
                    id.to_owned(),
                    StartupMetadata {
                        url: url.clone(),
                        alternate: alternate.clone(),
                        title: title.clone(),
                        artist: artist.clone(),
                        duration,
                        loudness_db,
                        total: 0,
                    },
                )
            });
            let (active, cdn_hdr_ms, moov_ms, cdn_host) =
                self.open_proxied(url, clen, initial_fetch, startup)?;
            CachedTrack {
                id: id.to_owned(),
                stream: Some(active),
                hls_url: None,
                format: "audio/mp4 (AAC)",
                alternate,
                title,
                artist,
                duration,
                loudness_db,
                expires_at,
                timing: Some(ResolveTiming {
                    api_ms,
                    cdn_hdr_ms,
                    moov_ms,
                    cdn_host,
                }),
            }
        } else {
            let hls = self.audio_playlist(
                alternate
                    .clone()
                    .context("YouTube offered no playable audio-only stream")?,
            )?;
            let hls_url = hls.url.context("Missing HLS URL")?;
            let expires_at = url_expire_unix(&hls_url);
            CachedTrack {
                id: id.to_owned(),
                stream: None,
                hls_url: Some(hls_url),
                format: hls.format,
                alternate,
                title,
                artist,
                duration,
                loudness_db,
                expires_at,
                timing: None,
            }
        };
        Ok(entry)
    }

    /// Resolve a track into cache using a small initial fetch (ideal for hover/preload warmup).
    pub fn warm_track(&self, id: &str) -> Result<Stream> {
        let (entry, from_cache) = self.resolve_track_entry(id, WARM_FETCH_SIZE)?;
        self.materialize(&entry, from_cache)
    }

    fn resolve_track_entry(&self, id: &str, initial_fetch: usize) -> Result<(CachedTrack, bool)> {
        profile_scope!("resolve_track_entry");
        if let Some(cached) = self.cache_get(id) {
            return Ok((cached, true));
        }

        // Single-flight deduplication: join an already in-flight resolve for the same track ID.
        let (flight, is_leader) = {
            let mut map = self.core.in_flight.lock().unwrap();
            if let Some(existing) = map.get(id) {
                (Arc::clone(existing), false)
            } else {
                if let Some(cached) = self.cache_get(id) {
                    return Ok((cached, true));
                }
                let created = Arc::new(InFlight {
                    done: Mutex::new(None),
                    cvar: Condvar::new(),
                });
                map.insert(id.to_owned(), Arc::clone(&created));
                (created, true)
            }
        };

        if !is_leader {
            let mut guard = flight.done.lock().unwrap();
            while guard.is_none() {
                guard = flight.cvar.wait(guard).unwrap();
            }
            return match guard.as_ref().unwrap() {
                Ok(entry) => Ok(entry.clone()),
                Err(msg) => bail!("{msg}"),
            };
        }

        let disk = self.startup_get(id);
        let from_disk = disk.is_some();
        let res = disk.map_or_else(|| self.resolve_uncached(id, initial_fetch), Ok);
        let cached_res = match res {
            Ok(entry) => {
                self.cache_put(entry.clone());
                Ok(entry)
            }
            Err(e) => Err(format!("{e:#}")),
        };
        {
            let mut guard = flight.done.lock().unwrap();
            *guard = Some(cached_res.clone().map(|entry| (entry, from_disk)));
            flight.cvar.notify_all();
        }
        self.core.in_flight.lock().unwrap().remove(id);
        match cached_res {
            Ok(entry) => Ok((entry, from_disk)),
            Err(msg) => bail!("{msg}"),
        }
    }

    pub fn resolve(&self, request: Request) -> Result<Stream> {
        let id = match request {
            Request::AudioPlaylist(url) => return self.audio_playlist(url),
            Request::Track(id) => id,
        };
        let (entry, from_cache) = self.resolve_track_entry(&id, INITIAL_FETCH_SIZE)?;
        self.materialize(&entry, from_cache)
    }

    pub(crate) fn open_waveform_stream(&self, id: &str) -> Result<Arc<ActiveStream>> {
        let (entry, _) = self.resolve_track_entry(id, INITIAL_FETCH_SIZE)?;
        let stream = entry
            .stream
            .context("No supported audio stream for this waveform")?;
        // Keep the decoder's reads out of the live player's seek and cache state.
        // The resolver already has a usable header and may have fetched the tail.
        let prefix = stream
            .state
            .lock()
            .unwrap()
            .segments
            .iter()
            .find(|segment| segment.start == 0 && !segment.data.is_empty())
            .map(|segment| segment.data.clone())
            .context("The audio stream has no header")?;
        let prefix_end = prefix.len() as u64 - 1;
        let mut waveform = ActiveStream::new(
            stream.url.clone(),
            stream.total,
            stream.net.clone(),
            prefix,
            prefix_end,
            true,
            Arc::clone(&stream.tail),
        );
        // Waveforms scan forward through the entire file. Larger sequential
        // reads cut round trips while keeping playback's range size unchanged.
        Arc::get_mut(&mut waveform).unwrap().range_size = 3 * CHUNK_SIZE as u64;
        Ok(waveform)
    }

    pub fn download_aac(&self, id: &str, output: &mut impl Write) -> Result<()> {
        profile_scope!("download_aac");
        let (entry, _) = self.resolve_track_entry(id, INITIAL_FETCH_SIZE)?;
        let stream = entry
            .stream
            .context("This track has no downloadable AAC stream")?;
        stream.acquire_session();
        let result = (|| {
            let aborted = AtomicBool::new(false);
            let mut position = 0;
            let total = stream.total();
            ensure!(total > 0, "The audio stream is empty");
            let header_limit = total.min(MOOV_SCAN_LIMIT as u64);
            let mut header = Vec::with_capacity(header_limit as usize);
            while position < header_limit {
                let len = stream.read_into(
                    position,
                    (header_limit - position) as usize,
                    &aborted,
                    &mut header,
                )?;
                ensure!(len != 0, "The audio header ended early");
                position += len as u64;
            }
            strip_edts(&mut header);
            output.write_all(&header)?;
            while position < total {
                let count = (total - position).min(65_536) as usize;
                header.clear();
                let len = stream.read_into(position, count, &aborted, &mut header)?;
                ensure!(len != 0, "The audio stream ended early");
                output.write_all(&header)?;
                position += len as u64;
            }
            Ok(())
        })();
        stream.release_session();
        result
    }

    pub fn open_local_aac(&self, path: &Path) -> Result<Arc<ActiveStream>> {
        profile_scope!("open_local_aac");
        let file = fs::File::open(path)?;
        let total = file.metadata()?.len();
        ensure!(total > 0, "The downloaded audio file is empty");
        let mut stream = ActiveStream::new(
            String::new(),
            total,
            self.core.net.clone(),
            Vec::new(),
            0,
            true,
            Arc::new((Mutex::new(TailState::Idle), Condvar::new())),
        );
        Arc::get_mut(&mut stream)
            .expect("new stream is unshared")
            .local_file = Some(Mutex::new(LocalReader::new(file)));
        Ok(stream)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn make_box(typ: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let total = (8 + payload.len()) as u32;
        let mut out = Vec::with_capacity(total as usize);
        out.extend_from_slice(&total.to_be_bytes());
        out.extend_from_slice(typ);
        out.extend_from_slice(payload);
        out
    }

    fn make_synthetic_mp4(total_size: usize) -> Vec<u8> {
        let ftyp = make_box(b"ftyp", b"dash\0\0\0\0iso6mp41");
        let edts = make_box(b"edts", &[0u8; 16]);
        let trak = make_box(b"trak", &edts);
        let moov = make_box(b"moov", &trak);
        let mdat_payload_len = total_size.saturating_sub(ftyp.len() + moov.len() + 8);
        let mut mdat_payload = vec![0u8; mdat_payload_len];
        for (i, b) in mdat_payload.iter_mut().enumerate() {
            *b = (i.wrapping_mul(31).wrapping_add(7) & 0xff) as u8;
        }
        let mdat = make_box(b"mdat", &mdat_payload);
        let mut out = Vec::with_capacity(ftyp.len() + moov.len() + mdat.len());
        out.extend_from_slice(&ftyp);
        out.extend_from_slice(&moov);
        out.extend_from_slice(&mdat);
        out
    }

    #[test]
    fn find_moov_end_and_strip_edts_handle_boxes_accurately() {
        let mut mp4 = make_synthetic_mp4(128);
        let ftyp_end = 24usize;
        let moov_end = find_moov_end(&mp4).expect("complete moov should be detected");
        assert!(moov_end > ftyp_end);
        // Truncated before moov completes must return None.
        assert_eq!(find_moov_end(&mp4[..moov_end - 1]), None);

        // Verify `edts` inside `moov -> trak` is patched to `free`, preserving length.
        assert!(mp4[..moov_end].windows(4).any(|w| w == b"edts"));
        strip_edts(&mut mp4[..moov_end]);
        assert!(!mp4[..moov_end].windows(4).any(|w| w == b"edts"));
        assert!(mp4[..moov_end].windows(4).any(|w| w == b"free"));
    }

    #[test]
    fn find_moov_end_supports_extended_64bit_box_size() {
        let mut buf = Vec::new();
        // 64-bit extended ftyp box (size=1, ext=24)
        buf.extend_from_slice(&1u32.to_be_bytes());
        buf.extend_from_slice(b"ftyp");
        buf.extend_from_slice(&24u64.to_be_bytes());
        buf.extend_from_slice(&[0u8; 8]);
        let moov = make_box(b"moov", b"abcd");
        buf.extend_from_slice(&moov);
        assert_eq!(find_moov_end(&buf), Some(24 + moov.len()));
        assert_eq!(find_moov_end(&buf[..20]), None);
    }

    #[test]
    fn parse_range_valid_and_invalid_cases() {
        assert_eq!(parse_range("bytes=0-99", 1000), Some((0, 99)));
        assert_eq!(parse_range("bytes=500-", 1000), Some((500, 999)));
        assert_eq!(parse_range("bytes=500-5000", 1000), Some((500, 999)));
        assert_eq!(parse_range("bytes=-128", 1000), Some((872, 999)));
        assert_eq!(parse_range("bytes=1000-1200", 1000), None);
        assert_eq!(parse_range("bytes=200-100", 1000), None);
        assert_eq!(parse_range("bytes=-0", 1000), None);
        assert_eq!(parse_range("bytes=0-0", 0), None);
    }

    #[test]
    fn url_expire_and_cache_invalidation_work() {
        let u = Url::parse("https://example.com/videoplayback?expire=9999999999&itag=140").unwrap();
        assert_eq!(url_expire_unix(&u), Some(9_999_999_999));

        let resolver = Resolver::new();
        let entry = CachedTrack {
            id: "track1".into(),
            stream: None,
            hls_url: Some(u),
            format: "audio-only HLS",
            alternate: None,
            title: Some("Title".into()),
            artist: Some("Artist".into()),
            duration: Some(120.0),
            loudness_db: None,
            expires_at: Some(9_999_999_999),
            timing: None,
        };
        resolver.cache_put(entry);
        assert!(resolver.cache_get("track1").is_some());
        resolver.invalidate("track1");
        assert!(resolver.cache_get("track1").is_none());

        // Expired timestamp must not be served from cache.
        let expired_entry = CachedTrack {
            id: "track_old".into(),
            stream: None,
            hls_url: Some(Url::parse("https://example.com/a").unwrap()),
            format: "audio-only HLS",
            alternate: None,
            title: None,
            artist: None,
            duration: None,
            loudness_db: None,
            expires_at: Some(1),
            timing: None,
        };
        resolver.cache_put(expired_entry);
        assert!(resolver.cache_get("track_old").is_none());
    }

    #[test]
    fn open_proxied_streams_early_and_preserves_initial_and_tail_cache() {
        let raw_mp4 = Arc::new(make_synthetic_mp4(700 * 1024));
        let mut expected_mp4 = (*raw_mp4).clone();
        strip_edts(&mut expected_mp4[..256]);
        let upstream_gets = Arc::new(AtomicUsize::new(0));

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let data_ref = Arc::clone(&raw_mp4);
        let hits_ref = Arc::clone(&upstream_gets);
        thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(mut sock) = conn else { break };
                let data = Arc::clone(&data_ref);
                let hits = Arc::clone(&hits_ref);
                thread::spawn(move || {
                    while let Some(head) = read_http_head(&mut sock) {
                        let range_hdr = head.lines().find_map(|l| {
                            l.split_once(':')
                                .filter(|(k, _)| k.eq_ignore_ascii_case("range"))
                                .map(|(_, v)| v.trim().to_owned())
                        });
                        let total = data.len() as u64;
                        let (s, e) = range_hdr
                            .as_deref()
                            .and_then(|r| parse_range(r, total))
                            .unwrap_or((0, total - 1));
                        hits.fetch_add(1, Ordering::Relaxed);
                        let body = &data[s as usize..=e as usize];
                        let hdr = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {s}-{e}/{total}\r\nContent-Length: {}\r\n\r\n",
                            body.len()
                        );
                        if sock.write_all(hdr.as_bytes()).is_err() || sock.write_all(body).is_err()
                        {
                            break;
                        }
                    }
                });
            }
        });

        let resolver = Resolver::new();
        let remote = Url::parse(&format!("http://127.0.0.1:{port}/audio.m4a")).unwrap();
        let (active, _, _, _) = resolver
            .open_proxied(remote, Some(raw_mp4.len() as u64), INITIAL_FETCH_SIZE, None)
            .unwrap();
        let (tok1, local1) = resolver.register_stream(Arc::clone(&active)).unwrap();

        // Fetch full stream and tail over the local HTTP Bridge like MediaPlayer does.
        let net = &resolver.core.net;
        let tail_start = raw_mp4.len() - 8192;
        let mut tail_buf = Vec::new();
        net.get_stream(
            local1.as_str(),
            Some((tail_start as u64, (raw_mp4.len() - 1) as u64)),
        )
        .unwrap()
        .reader
        .read_to_end(&mut tail_buf)
        .unwrap();
        assert_eq!(tail_buf, expected_mp4[tail_start..]);

        let mut full_buf = Vec::new();
        net.get_stream(local1.as_str(), None)
            .unwrap()
            .reader
            .read_to_end(&mut full_buf)
            .unwrap();
        assert_eq!(full_buf.len(), expected_mp4.len());
        assert_eq!(full_buf, expected_mp4);

        // Re-reading 0..512KB with a new token after unregistering the first must hit cache cleanly.
        resolver.release_token(tok1);
        let gets_before_replay = upstream_gets.load(Ordering::Relaxed);
        let (tok2, local2) = resolver.register_stream(Arc::clone(&active)).unwrap();
        let mut head_again = Vec::new();
        net.get_stream(local2.as_str(), Some((0, 262143)))
            .unwrap()
            .reader
            .read_to_end(&mut head_again)
            .unwrap();
        assert_eq!(head_again, expected_mp4[..262144]);
        assert_eq!(upstream_gets.load(Ordering::Relaxed), gets_before_replay);
        resolver.release_token(tok2);
    }
}
