use std::{
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::Instant,
};

pub(crate) fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("SONA_GPUI_PROFILE").is_some())
}

pub(crate) struct Counter {
    calls: AtomicU64,
    ns: AtomicU64,
}

impl Counter {
    pub const fn new() -> Self {
        Self {
            calls: AtomicU64::new(0),
            ns: AtomicU64::new(0),
        }
    }

    #[inline(always)]
    pub fn record(&self, start: Option<Instant>) {
        if let Some(start) = start {
            self.calls.fetch_add(1, Relaxed);
            self.ns.fetch_add(start.elapsed().as_nanos() as u64, Relaxed);
        }
    }

    #[inline(always)]
    pub fn inc(&self) {
        if enabled() {
            self.calls.fetch_add(1, Relaxed);
        }
    }

    #[inline(always)]
    pub fn enter(&'static self) -> Span {
        if enabled() {
            Span(self, Some(Instant::now()))
        } else {
            Span(self, None)
        }
    }

    pub fn read(&self) -> (u64, u64) {
        (self.calls.load(Relaxed), self.ns.load(Relaxed))
    }
}

pub(crate) struct Span(&'static Counter, Option<Instant>);

impl Drop for Span {
    #[inline(always)]
    fn drop(&mut self) {
        self.0.record(self.1);
    }
}

pub(crate) static DRAW_FRAME: Counter = Counter::new();
pub(crate) static DRAW_ROOTS: Counter = Counter::new();
pub(crate) static PREPAINT: Counter = Counter::new();
pub(crate) static PAINT: Counter = Counter::new();
pub(crate) static TAFFY_LAYOUT: Counter = Counter::new();
pub(crate) static SCENE_FINISH: Counter = Counter::new();
pub(crate) static SCENE_DAMAGE: Counter = Counter::new();
pub(crate) static PRESENT: Counter = Counter::new();
pub(crate) static DX_DRAW: Counter = Counter::new();
pub(crate) static DX_QUADS: Counter = Counter::new();
pub(crate) static DX_PATHS: Counter = Counter::new();
pub(crate) static DX_MONO: Counter = Counter::new();
pub(crate) static DX_POLY: Counter = Counter::new();
pub(crate) static DX_SHADOWS: Counter = Counter::new();
pub(crate) static DX_PRESENT: Counter = Counter::new();
pub(crate) static DWRITE_LAYOUT: Counter = Counter::new();
pub(crate) static DWRITE_RASTER: Counter = Counter::new();
pub(crate) static SVG_RENDER: Counter = Counter::new();
pub(crate) static LYON_BUILD: Counter = Counter::new();
pub(crate) static ATLAS_GLYPH_HIT: Counter = Counter::new();
pub(crate) static ATLAS_GLYPH_MISS: Counter = Counter::new();

/// Snapshot GPUI internal timing counters as `(name, calls, ns)`.
pub fn gpui_perf_snapshot() -> Vec<(&'static str, u64, u64)> {
    let items: [(&'static str, &Counter); 21] = [
        ("draw_frame", &DRAW_FRAME),
        ("draw_roots", &DRAW_ROOTS),
        ("prepaint", &PREPAINT),
        ("paint", &PAINT),
        ("taffy_layout", &TAFFY_LAYOUT),
        ("scene_finish", &SCENE_FINISH),
        ("scene_damage", &SCENE_DAMAGE),
        ("present", &PRESENT),
        ("dx_draw", &DX_DRAW),
        ("dx_quads", &DX_QUADS),
        ("dx_paths", &DX_PATHS),
        ("dx_mono", &DX_MONO),
        ("dx_poly", &DX_POLY),
        ("dx_shadows", &DX_SHADOWS),
        ("dx_present", &DX_PRESENT),
        ("dwrite_layout", &DWRITE_LAYOUT),
        ("dwrite_raster", &DWRITE_RASTER),
        ("svg_render", &SVG_RENDER),
        ("lyon_build", &LYON_BUILD),
        ("atlas_glyph_hit", &ATLAS_GLYPH_HIT),
        ("atlas_glyph_miss", &ATLAS_GLYPH_MISS),
    ];
    items
        .into_iter()
        .map(|(name, c)| {
            let (calls, ns) = c.read();
            (name, calls, ns)
        })
        .collect()
}
