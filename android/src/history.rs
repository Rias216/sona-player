use crate::{
    catalog::Track,
    device_sync::{History as DeviceHistory, Section},
    media,
};
#[cfg(target_os = "android")]
use jni::{
    EnvUnowned,
    objects::{JClass, JString},
    sys::{jboolean, jlong},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Write},
    path::Path,
    sync::{Arc, OnceLock, RwLock, mpsc},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const LISTEN_THRESHOLD: u64 = 20_000;
const HOUR: u64 = 3_600_000;
const DAY: u64 = 24 * HOUR;
static HISTORY: OnceLock<History> = OnceLock::new();

#[derive(Serialize, Deserialize)]
struct Fragment {
    track: Track,
    from_ms: u64,
    elapsed_ms: u64,
    counted: bool,
}

#[derive(Clone, Copy, Default)]
struct Totals {
    elapsed_ms: u64,
    plays: u32,
}

#[derive(Clone, Default)]
struct Record {
    track: Track,
    last_play: u64,
    day: BTreeMap<u64, Totals>,
}

#[derive(Clone, Default)]
struct Archive {
    tracks: HashMap<String, Record>,
    hours: BTreeMap<u64, u64>,
    track_hours: BTreeMap<(u64, String), u64>,
    listens: Vec<(String, u64)>,
}

#[derive(Default)]
pub(crate) struct Overview {
    pub recent_times: Vec<(Track, u64)>,
    pub echoes: Vec<(Track, u64)>,
    pub elapsed_ms: u64,
    pub plays: u64,
    pub unique_tracks: usize,
    pub unique_artists: usize,
    pub recent: Vec<Track>,
    pub top_tracks: Vec<(Track, u32)>,
    pub top_artists: Vec<(String, u64)>,
    pub weekday_hours: [[u64; 24]; 7],
    pub activity: Vec<ActivityBucket>,
    pub activity_interval: u64,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct ActivityBucket {
    pub plays: u64,
    pub elapsed_ms: u64,
}

impl Archive {
    fn add(&mut self, fragment: Fragment) {
        let finish = fragment.from_ms.saturating_add(fragment.elapsed_ms);
        if fragment.counted {
            self.add_listen(&fragment.track, finish);
        }
        let mut start = fragment.from_ms;
        while start < finish {
            let hour = start / HOUR;
            let end = finish.min((hour + 1) * HOUR);
            let elapsed = end - start;
            self.add_time(&fragment.track, hour, elapsed);
            *self
                .track_hours
                .entry((hour, fragment.track.id.clone()))
                .or_default() += elapsed;
            start = end;
        }
    }

    fn add_listen(&mut self, track: &Track, at: u64) {
        self.listens.push((track.id.clone(), at));
        let record = self.tracks.entry(track.id.clone()).or_default();
        record.track = track.clone();
        record.last_play = record.last_play.max(at);
        record.day.entry(at / DAY).or_default().plays += 1;
    }

    fn add_time(&mut self, track: &Track, hour: u64, elapsed: u64) {
        let record = self.tracks.entry(track.id.clone()).or_default();
        record.track = track.clone();
        record.day.entry(hour / 24).or_default().elapsed_ms += elapsed;
        *self.hours.entry(hour).or_default() += elapsed;
    }

    fn merge(&mut self, history: &DeviceHistory) {
        for (id, at) in &history.listens {
            if let Some(track) = history.tracks.get(id) {
                self.add_listen(track, *at);
            }
        }
        for (id, start, end, played) in &history.spans {
            let Some(track) = history.tracks.get(id) else {
                continue;
            };
            let mut cursor = *start;
            let mut allocated = 0;
            while cursor < *end {
                let hour = cursor / HOUR;
                cursor = (*end).min((hour + 1) * HOUR);
                let total = played.saturating_mul(cursor - start) / (end - start);
                self.add_time(track, hour, total - allocated);
                allocated = total;
            }
        }
    }

    fn overview(&self, days: Option<u64>) -> Overview {
        let day = unix_ms() / DAY;
        let since = days.map_or(0, |days| day.saturating_sub(days.saturating_sub(1)));
        let mut overview = Overview::default();
        let activity_start = days.map_or_else(
            || {
                self.tracks
                    .values()
                    .filter_map(|record| record.day.first_key_value().map(|(&date, _)| date))
                    .min()
                    .unwrap_or(day)
                    .min(day)
            },
            |_| since,
        );
        let activity_days = day - activity_start + 1;
        let interval = activity_days.div_ceil(12);
        overview.activity =
            vec![ActivityBucket::default(); activity_days.div_ceil(interval) as usize];
        overview.activity_interval = interval;
        let mut recent = Vec::new();
        let mut artists = HashMap::<String, (String, u64)>::new();
        for record in self.tracks.values() {
            if record.last_play > 0 {
                recent.push((record.last_play, &record.track));
            }
            let mut range = record.day.range(since..=day).peekable();
            if range.peek().is_none() {
                continue;
            }
            overview.unique_tracks += 1;
            let mut plays = 0u32;
            for (&date, total) in range {
                overview.elapsed_ms = overview.elapsed_ms.saturating_add(total.elapsed_ms);
                plays = plays.saturating_add(total.plays);
                let bucket = &mut overview.activity[((date - activity_start) / interval) as usize];
                bucket.plays = bucket.plays.saturating_add(u64::from(total.plays));
                bucket.elapsed_ms = bucket.elapsed_ms.saturating_add(total.elapsed_ms);
            }
            overview.plays += u64::from(plays);
            let credits = record.track.credits_cow();
            let mut credited = std::collections::HashSet::with_capacity(credits.len());
            for credit in credits.iter() {
                let key = crate::ranking::identity(&credit.name);
                if key.is_empty() || !credited.insert(key.clone()) {
                    continue;
                }
                let (_, count) = artists
                    .entry(key)
                    .or_insert_with(|| (credit.name.clone(), 0));
                *count += u64::from(plays);
            }
            if plays > 0 {
                overview.top_tracks.push((record.track.clone(), plays));
            }
        }
        for (&hour, &elapsed) in self.hours.range(since.saturating_mul(24)..) {
            let seconds = (hour * 3_600) as libc::time_t;
            // Android's local clock follows the system time-zone and daylight-saving configuration.
            let mut local = std::mem::MaybeUninit::<libc::tm>::uninit();
            let (weekday, slot) =
                if unsafe { libc::localtime_r(&seconds, local.as_mut_ptr()) }.is_null() {
                    // The Unix epoch began on Thursday.
                    (((hour / 24 + 3) % 7) as usize, (hour % 24) as usize)
                } else {
                    let local = unsafe { local.assume_init() };
                    (
                        ((local.tm_wday + 6) % 7) as usize,
                        local.tm_hour.clamp(0, 23) as usize,
                    )
                };
            overview.weekday_hours[weekday][slot] += elapsed;
        }
        recent.sort_unstable_by_key(|(time, _)| std::cmp::Reverse(*time));
        overview.recent_times = recent
            .iter()
            .take(12)
            .map(|(at, track)| ((*track).clone(), *at))
            .collect();
        overview.recent = recent
            .into_iter()
            .take(100)
            .map(|(_, track)| track.clone())
            .collect();
        let mut echoes: Vec<_> = self
            .listens
            .iter()
            .filter(|(_, at)| (since..=day).contains(&(*at / DAY)))
            .collect();
        let newest_first = |entry: &&(String, u64)| std::cmp::Reverse(entry.1);
        if echoes.len() > 50 {
            echoes.select_nth_unstable_by_key(50, newest_first);
            echoes.truncate(50);
        }
        echoes.sort_unstable_by_key(newest_first);
        overview.echoes = echoes
            .into_iter()
            .filter_map(|(id, at)| Some((self.tracks.get(id)?.track.clone(), *at)))
            .collect();
        overview
            .top_tracks
            .sort_by(|(a, ap), (b, bp)| bp.cmp(ap).then_with(|| a.title.cmp(&b.title)));
        overview.unique_artists = artists.len();
        overview.top_artists = artists
            .into_values()
            .filter(|(_, plays)| *plays > 0)
            .collect();
        overview
            .top_artists
            .sort_by(|(a, ap), (b, bp)| bp.cmp(ap).then_with(|| a.cmp(b)));
        overview.top_artists.truncate(10);
        overview
    }
}

struct Sample {
    track: Option<Track>,
    attempt: i64,
    playing: bool,
    ended: bool,
    at: Instant,
    unix_ms: u64,
}

struct History {
    samples: mpsc::Sender<Sample>,
    archive: Arc<RwLock<Archive>>,
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn history(directory: &Path) -> &'static History {
    HISTORY.get_or_init(|| {
        let path = directory.join("listening-history.jsonl");
        let (samples, updates) = mpsc::channel::<Sample>();
        let archive = Arc::new(RwLock::new(Archive::default()));
        let storage = archive.clone();
        std::thread::spawn(move || {
            if let Ok(file) = File::open(&path) {
                let mut loaded = Archive::default();
                for line in BufReader::new(file).lines().map_while(Result::ok) {
                    if let Ok(fragment) = serde_json::from_str::<Fragment>(&line)
                        && fragment.elapsed_ms <= 30_000
                    {
                        loaded.add(fragment);
                    }
                }
                *storage.write().unwrap() = loaded;
                media::emit(media::Event::HistoryChanged);
            }
            let mut previous: Option<Sample> = None;
            let mut listened: u64 = 0;
            while let Ok(sample) = updates.recv() {
                if let Some(previous) = previous.take() {
                    if previous.playing
                        && let Some(track) = previous.track
                    {
                        let time = sample.at.saturating_duration_since(previous.at);
                        let delta = time.min(Duration::from_secs(30)).as_millis() as u64;
                        if delta > 0 {
                            let counted =
                                listened < LISTEN_THRESHOLD && listened + delta >= LISTEN_THRESHOLD;
                            listened = listened.saturating_add(delta);
                            let fragment = Fragment {
                                track,
                                from_ms: previous.unix_ms,
                                elapsed_ms: delta,
                                counted,
                            };
                            let saved = (|| -> anyhow::Result<()> {
                                let mut bytes = serde_json::to_vec(&fragment)?;
                                bytes.push(b'\n');
                                OpenOptions::new()
                                    .create(true)
                                    .append(true)
                                    .open(&path)?
                                    .write_all(&bytes)?;
                                Ok(())
                            })();
                            if let Err(error) = saved {
                                log::error!("Could not record listening time: {error:#}");
                            }
                            storage.write().unwrap().add(fragment);
                            if counted {
                                media::emit(media::Event::HistoryChanged);
                            }
                        }
                    }
                    if previous.attempt != sample.attempt {
                        crate::autoplay::sample(
                            sample.track.as_ref(),
                            sample.attempt,
                            listened as f64 / 1000.,
                            sample.ended,
                        );
                        listened = 0;
                    }
                } else {
                    crate::autoplay::sample(sample.track.as_ref(), sample.attempt, 0., false);
                }
                previous = Some(sample);
            }
        });
        History { samples, archive }
    })
}

pub(crate) fn synced_overviews<'a, const N: usize>(
    directory: &Path,
    remote: impl IntoIterator<Item = &'a DeviceHistory>,
    days: [Option<u64>; N],
) -> [Overview; N] {
    let mut archive = history(directory).archive.read().unwrap().clone();
    for history in remote {
        archive.merge(history);
    }
    days.map(|days| archive.overview(days))
}

pub(crate) fn transition_mix(
    directory: &Path,
    remote: &[Arc<DeviceHistory>],
    input: crate::ranking::Inputs<'_>,
) -> Vec<Track> {
    let archive = history(directory).archive.read().unwrap();
    let local = archive
        .listens
        .iter()
        .rev()
        .take(4001)
        .filter_map(|(id, at)| Some((&archive.tracks.get(id)?.track, *at)));
    let remote = remote.iter().flat_map(|history| {
        history
            .listens
            .iter()
            .filter_map(|(id, at)| Some((history.tracks.get(id)?, *at)))
    });
    let mut plays: Vec<_> = local.chain(remote).collect();
    plays.sort_unstable_by_key(|(_, at)| *at);
    let tracks: HashMap<_, _> = plays
        .iter()
        .map(|(track, _)| (track.id.as_str(), *track))
        .collect();
    crate::ranking::transition_mix(
        input,
        plays
            .into_iter()
            .map(|(track, at)| (track.id.as_str(), at / 1000)),
        |id| tracks.get(id).copied(),
        crate::ranking::current_day(),
    )
}

pub(crate) fn sync_history(directory: &Path) -> BTreeMap<Section, DeviceHistory> {
    let archive = history(directory).archive.read().unwrap();
    let mut history: BTreeMap<Section, DeviceHistory> = BTreeMap::new();
    for (id, at) in &archive.listens {
        let week = history.entry(Section::history(*at)).or_default();
        week.tracks
            .entry(id.clone())
            .or_insert_with(|| archive.tracks[id].track.clone());
        week.listens.push((id.clone(), *at));
    }
    for ((hour, id), elapsed) in &archive.track_hours {
        let start = hour * HOUR;
        let elapsed = (*elapsed).min(HOUR);
        let week = history.entry(Section::history(start)).or_default();
        week.tracks
            .entry(id.clone())
            .or_insert_with(|| archive.tracks[id].track.clone());
        week.spans
            .push((id.clone(), start, start + elapsed, elapsed));
    }
    history
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_PlaybackService_nativeListen<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    directory: JString<'local>,
    track: JString<'local>,
    attempt: jlong,
    playing: jboolean,
    ended: jboolean,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let directory = std::path::PathBuf::from(directory.try_to_string(env)?);
        #[cfg(feature = "benchmark")]
        let directory = crate::benchmark::directory(directory);
        let text = track.try_to_string(env)?;
        listen(&directory, serde_json::from_str(&text).ok(), attempt, playing, ended);
        Ok(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
}

pub(crate) fn listen(directory: &Path, track: Option<Track>, attempt: i64, playing: bool, ended: bool) {
    let _ = history(directory).samples.send(Sample {track, attempt, playing, ended, at: Instant::now(), unix_ms: unix_ms()});
}
