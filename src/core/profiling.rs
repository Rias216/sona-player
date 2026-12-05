use std::{
    sync::{
        LazyLock, Mutex, Once,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    time::Instant,
};

use windows::Win32::System::{
    Threading::GetCurrentThread, WindowsProgramming::QueryThreadCycleTime,
};

static SITES: LazyLock<Mutex<Vec<&'static Site>>> = LazyLock::new(Default::default);
static OFFLINE: AtomicBool = AtomicBool::new(false);

pub fn set_offline() {
    OFFLINE.store(true, Relaxed);
}

pub fn offline() -> bool {
    OFFLINE.load(Relaxed)
}

pub struct Site {
    name: &'static str,
    register: Once,
    calls: AtomicU64,
    nanos: AtomicU64,
    cycles: AtomicU64,
}

impl Site {
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            register: Once::new(),
            calls: AtomicU64::new(0),
            nanos: AtomicU64::new(0),
            cycles: AtomicU64::new(0),
        }
    }

    pub fn enter(&'static self) -> Span {
        self.register.call_once(|| SITES.lock().unwrap().push(self));
        Span(self, Instant::now(), cycles())
    }
}

fn cycles() -> u64 {
    let mut value = 0;
    unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut value) }.expect("read thread cycles");
    value
}

pub struct Span(&'static Site, Instant, u64);

impl Drop for Span {
    fn drop(&mut self) {
        self.0.cycles.fetch_add(cycles() - self.2, Relaxed);
        self.0
            .nanos
            .fetch_add(self.1.elapsed().as_nanos() as u64, Relaxed);
        self.0.calls.fetch_add(1, Relaxed);
    }
}

// Both the renderer and the benchmark command run on the UI thread. Start
// a fresh interval on each snapshot to exclude the gap before a workload.
thread_local! {
    static DRAW_TIMES: std::cell::RefCell<(Option<Instant>, Vec<u64>)> = const {
        std::cell::RefCell::new((None, Vec::new()))
    };
}

pub fn record_draw() {
    DRAW_TIMES.with_borrow_mut(|(last, intervals)| {
        let now = Instant::now();
        if let Some(previous) = last.replace(now) {
            if intervals.len() < 65_536 {
                intervals.push(now.duration_since(previous).as_micros() as u64);
            }
        }
    });
}

pub fn take_draw_intervals() -> Vec<u64> {
    DRAW_TIMES.with_borrow_mut(|(last, intervals)| {
        *last = None;
        std::mem::take(intervals)
    })
}

pub fn snapshot() -> serde_json::Value {
    let mut scopes = serde_json::Map::new();
    for site in SITES.lock().unwrap().iter() {
        scopes.insert(
            site.name.into(),
            serde_json::json!({
                "calls": site.calls.load(Relaxed),
                "ns": site.nanos.load(Relaxed),
                "cycles": site.cycles.load(Relaxed),
            }),
        );
    }
    scopes.into()
}
