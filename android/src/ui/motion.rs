use super::theme::{Palette, alpha_rgba, palette};
use gpui::{prelude::*, *};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    hash::{Hash, Hasher},
    ops::Range,
    rc::Rc,
    time::{Duration, Instant},
};

pub(super) const SHEET_OPEN_MS: u64 = 260;
pub(super) const THEME_FADE_MS: u64 = 260;
pub(super) const COVER_FADE_MS: u64 = 140;

#[inline]
pub(super) fn clamp01(value: f32) -> f32 {
    value.clamp(0.0, 1.0)
}

#[inline]
pub(super) fn lerp(from: f32, to: f32, t: f32) -> f32 {
    from + (to - from) * clamp01(t)
}

#[inline]
pub(super) fn ease_out_cubic(t: f32) -> f32 {
    let inv = 1.0 - clamp01(t);
    1.0 - inv * inv * inv
}

#[inline]
pub(super) fn ease_out_quint_val(t: f32) -> f32 {
    let inv = 1.0 - clamp01(t);
    1.0 - inv * inv * inv * inv * inv
}

#[inline]
pub(super) fn smoothstep(t: f32) -> f32 {
    let t = clamp01(t);
    t * t * (3. - 2. * t)
}

// Cubic Hermite with a controlled launch speed and a zero-velocity landing.
#[inline]
fn settle_progress(t: f32, start_slope: f32) -> f32 {
    let t = clamp01(t);
    smoothstep(t) + start_slope * t * (1. - t) * (1. - t)
}

fn settle_slope(t: f32, start_slope: f32) -> f32 {
    let t = clamp01(t);
    (1. - t) * (6. * t + start_slope * (1. - 3. * t))
}

#[derive(Clone, Copy)]
struct SpringReturn {
    from: f32,
    velocity: f32,
    started_at: Instant,
}

impl SpringReturn {
    const DAMPING: f32 = 24.;

    fn new(from: f32, velocity: f32, started_at: Instant) -> Self {
        Self {
            from,
            velocity,
            started_at,
        }
    }

    fn sample(self, now: Instant) -> (f32, f32) {
        let t = now.saturating_duration_since(self.started_at).as_secs_f32();
        let damping = Self::DAMPING;
        let c = self.velocity + damping * self.from;
        let decay = (-damping * t).exp();
        let position = (self.from + c * t) * decay;
        let velocity = (self.velocity - damping * c * t) * decay;
        if position.abs() <= 0.15 && velocity.abs() < 5. {
            (0., 0.)
        } else {
            (position, velocity)
        }
    }
}

#[inline]
pub(super) fn rgba_f32(rgb: u32, alpha: f32) -> Rgba {
    alpha_rgba(rgb, (clamp01(alpha) * 255.0).round() as u8)
}

/// Scalar tween supporting interruption and smooth retargeting.
#[derive(Clone, Debug)]
pub(super) struct Tween {
    from: f32,
    pub(super) to: f32,
    started_at: Instant,
    duration: Duration,
    start_slope: f32,
}

impl Tween {
    pub(super) fn settled(value: f32) -> Self {
        Self {
            from: value,
            to: value,
            started_at: Instant::now(),
            duration: Duration::ZERO,
            start_slope: 0.,
        }
    }

    pub(super) fn start(&mut self, to: f32, duration: Duration, reduce_motion: bool) {
        let now = Instant::now();
        if reduce_motion || duration.is_zero() {
            *self = Self::settled(to);
            return;
        }
        if (self.to - to).abs() <= 0.0005 {
            return;
        }
        let current = self.value_at(now, false);
        let distance = to - current;
        let start_slope = if distance.abs() <= 0.0005 {
            *self = Self::settled(to);
            return;
        } else if self.active_at(now, false) {
            let velocity = self.velocity_at(now, false);
            (velocity * duration.as_secs_f32() / distance).clamp(0., 3.)
        } else {
            1.85
        };
        self.from = current;
        self.to = to;
        self.started_at = now;
        self.duration = duration;
        self.start_slope = start_slope;
    }

    pub(super) fn value_at(&self, now: Instant, reduce_motion: bool) -> f32 {
        if reduce_motion || self.duration.is_zero() || (self.from - self.to).abs() <= 0.0005 {
            return self.to;
        }
        lerp(
            self.from,
            self.to,
            settle_progress(self.progress_at(now), self.start_slope),
        )
    }

    pub(super) fn active_at(&self, now: Instant, reduce_motion: bool) -> bool {
        !reduce_motion
            && !self.duration.is_zero()
            && now.saturating_duration_since(self.started_at) < self.duration
            && (self.from - self.to).abs() > 0.0005
    }

    pub(super) fn velocity_at(&self, now: Instant, reduce_motion: bool) -> f32 {
        if !self.active_at(now, reduce_motion) {
            return 0.;
        }
        let slope = settle_slope(self.progress_at(now), self.start_slope);
        (self.to - self.from) * slope / self.duration.as_secs_f32()
    }

    fn progress_at(&self, now: Instant) -> f32 {
        clamp01(
            now.saturating_duration_since(self.started_at).as_secs_f32()
                / self.duration.as_secs_f32(),
        )
    }
}

/// Smoothly interpolates `Palette` colors across theme & custom hue changes.
pub(super) struct ThemeMotion {
    from: Palette,
    to: Palette,
    started_at: Instant,
    duration: Duration,
    initialized: bool,
}

impl ThemeMotion {
    pub(super) fn new() -> Self {
        let initial = palette();
        Self {
            from: initial,
            to: initial,
            started_at: Instant::now(),
            duration: Duration::ZERO,
            initialized: false,
        }
    }

    pub(super) fn set_target(&mut self, target: Palette, reduce_motion: bool) {
        let now = Instant::now();
        if !self.initialized {
            self.from = target;
            self.to = target;
            self.duration = Duration::ZERO;
            self.started_at = now;
            self.initialized = true;
            return;
        }
        if self.to == target {
            if reduce_motion {
                self.from = target;
                self.duration = Duration::ZERO;
            }
            return;
        }
        if reduce_motion {
            self.from = target;
            self.to = target;
            self.duration = Duration::ZERO;
            self.started_at = now;
            return;
        }
        let current = self.sample(now, false);
        self.from = current;
        self.to = target;
        self.started_at = now;
        self.duration = Duration::from_millis(THEME_FADE_MS);
    }

    pub(super) fn current(&mut self, window: &mut Window, reduce_motion: bool) -> Palette {
        let now = Instant::now();
        let active = !reduce_motion
            && !self.duration.is_zero()
            && now.duration_since(self.started_at) < self.duration;
        if active {
            window.request_animation_frame();
        }
        self.sample(now, reduce_motion)
    }

    fn sample(&self, now: Instant, reduce_motion: bool) -> Palette {
        if reduce_motion || self.duration.is_zero() {
            return self.to;
        }
        let raw = now.duration_since(self.started_at).as_secs_f32() / self.duration.as_secs_f32();
        if raw >= 1.0 {
            self.to
        } else {
            Palette::blend(self.from, self.to, ease_out_quint_val(raw))
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum NavDirection {
    Instant,
    Tab(i8),
    Push,
    Pop,
    ModalUp,
    ModalReturn,
}

impl NavDirection {
    fn style(self) -> (Point<Pixels>, f32, u64) {
        match self {
            Self::Instant => (Point::default(), 1., 0),
            Self::Tab(delta) => (
                point(px(f32::from(delta.signum()) * 14.), px(0.)),
                0.91,
                185,
            ),
            Self::Push => (point(px(25.), px(0.)), 0.88, 220),
            Self::Pop => (point(px(-18.), px(0.)), 0.92, 190),
            Self::ModalUp => (point(px(0.), px(50.)), 0.84, 265),
            Self::ModalReturn => (point(px(0.), px(-10.)), 0.91, 180),
        }
    }
}

pub(super) struct NavigationMotion {
    direction: NavDirection,
    started_at: Option<Instant>,
}

impl Default for NavigationMotion {
    fn default() -> Self {
        Self {
            direction: NavDirection::Instant,
            started_at: None,
        }
    }
}

impl NavigationMotion {
    pub(super) fn start(&mut self, direction: NavDirection) {
        self.direction = direction;
        self.started_at = None;
    }

    pub(super) fn wrap(
        &mut self,
        window: &Window,
        reduce_motion: bool,
        child: AnyElement,
    ) -> AnyElement {
        let surface = div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden();
        let (offset, opacity, duration) = self.direction.style();
        if duration == 0 || reduce_motion {
            self.direction = NavDirection::Instant;
            return surface.child(child).into_any_element();
        }
        let started_at = self.started_at.get_or_insert_with(Instant::now);
        let time = started_at.elapsed().as_secs_f32() * 1000. / duration as f32;
        if time >= 1. {
            self.direction = NavDirection::Instant;
            return surface.child(child).into_any_element();
        }
        window.request_animation_frame();
        let progress = settle_progress(time, 2.2);
        surface
            .opacity(lerp(opacity, 1., smoothstep(time * 1.6)))
            .child(Translate {
                offset: offset * (1. - progress),
                velocity: offset * (-settle_slope(time, 2.2) * 1000. / duration as f32),
                child,
            })
            .into_any_element()
    }
}

struct Translate {
    offset: Point<Pixels>,
    velocity: Point<Pixels>,
    child: AnyElement,
}

impl IntoElement for Translate {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Translate {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_element_offset(self.offset, |window| self.child.prepaint(window, cx));
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_motion_sample(self.velocity, |window| self.child.paint(window, cx));
    }
}

pub(super) fn offset_down(distance: f32, velocity: f32, child: AnyElement) -> AnyElement {
    Translate {
        offset: point(px(0.), px(distance)),
        velocity: point(px(0.), px(velocity)),
        child,
    }
    .into_any_element()
}

pub(super) fn sheet_enter(
    id: impl Into<ElementId>,
    reduce_motion: bool,
    child: AnyElement,
) -> AnyElement {
    enter_from_below(id, reduce_motion, 40., SHEET_OPEN_MS, child)
}

pub(super) fn enter_from_below(
    id: impl Into<ElementId>,
    reduce_motion: bool,
    distance: f32,
    duration_ms: u64,
    child: AnyElement,
) -> AnyElement {
    if reduce_motion {
        return child;
    }
    let child = RefCell::new(Some(child));
    div()
        .w_full()
        .flex()
        .flex_col()
        .with_animation(
            id,
            Animation::new(Duration::from_millis(duration_ms)),
            move |el, time| {
                let progress = settle_progress(time, 2.);
                let velocity = -distance * settle_slope(time, 2.) * 1000. / duration_ms as f32;
                el.opacity(lerp(0.58, 1., progress)).child(Translate {
                    offset: point(px(0.), px(distance * (1. - progress))),
                    velocity: point(px(0.), px(velocity)),
                    child: child
                        .borrow_mut()
                        .take()
                        .expect("animation builds its child once per frame"),
                })
            },
        )
        .into_any_element()
}

/// Interactive swipe-down container for modals/sheets (`NowPlaying`, bottom sheets).
pub(super) struct SwipeDismissY {
    id: ElementId,
    threshold: f32,
    start_band: Range<f32>,
    reduce_motion: bool,
    drag_progress: Option<Rc<Cell<f32>>>,
    on_dismiss: Rc<dyn Fn(&mut Window, &mut App)>,
    child: Option<AnyElement>,
}

#[derive(Default)]
pub(super) struct SwipeYState {
    dragging: bool,
    drag_origin: f32,
    offset_y: f32,
    last_dy: f32,
    last_time: Option<Instant>,
    velocity_y: f32,
    settle: Option<SwipeSettle>,
    painted_offset: Option<(f32, Instant)>,
}

enum SwipeSettle {
    Return(SpringReturn),
    Dismiss {
        from: f32,
        to: f32,
        duration_secs: f32,
        started_at: Instant,
        start_slope: f32,
    },
}

impl SwipeYState {
    fn begin(&mut self, now: Instant) {
        self.dragging = true;
        self.drag_origin = self.offset_y;
        self.last_dy = 0.;
        self.last_time = Some(now);
        self.velocity_y = 0.;
        self.settle = None;
    }

    fn track(&mut self, dy: f32, now: Instant) {
        if let Some(prev) = self.last_time {
            let dt = now.saturating_duration_since(prev).as_secs_f32();
            if dt < 0.001 {
                return;
            }
            let sample = ((dy - self.last_dy) / dt).clamp(-4000., 4000.);
            let weight = 1. - (-dt / 0.022).exp();
            self.velocity_y = lerp(self.velocity_y, sample, weight);
        }
        self.last_dy = dy;
        self.last_time = Some(now);
    }

    fn release_velocity(&self, now: Instant) -> f32 {
        self.last_time.map_or(0., |time| {
            let age = now.saturating_duration_since(time).as_secs_f32();
            self.velocity_y * (1. - smoothstep((age - 0.025) / 0.055))
        })
    }

    fn settle(&mut self, dismiss_to: Option<f32>, velocity: f32, now: Instant) {
        self.dragging = false;
        self.last_time = None;
        let from = self.offset_y;
        self.settle = if let Some(to) = dismiss_to {
            let distance = (to - from).max(1.);
            let duration_secs = (distance / velocity.max(1400.)).clamp(0.13, 0.25);
            Some(SwipeSettle::Dismiss {
                from,
                to,
                duration_secs,
                started_at: now,
                start_slope: (velocity * duration_secs / distance).clamp(0., 3.),
            })
        } else if from > 0.15 {
            // A critical spring can retain release velocity without crossing the resting edge.
            Some(SwipeSettle::Return(SpringReturn::new(
                from,
                velocity.clamp(-SpringReturn::DAMPING * from, 650.),
                now,
            )))
        } else {
            self.offset_y = 0.;
            None
        };
    }
}

impl SwipeDismissY {
    pub(super) fn new(
        id: impl Into<ElementId>,
        threshold: f32,
        start_band: Range<f32>,
        reduce_motion: bool,
        on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
        child: AnyElement,
    ) -> Self {
        Self {
            id: id.into(),
            threshold,
            start_band,
            reduce_motion,
            drag_progress: None,
            on_dismiss: Rc::new(on_dismiss),
            child: Some(child),
        }
    }

    pub(super) fn with_drag_progress(mut self, progress: Rc<Cell<f32>>) -> Self {
        self.drag_progress = Some(progress);
        self
    }
}

impl IntoElement for SwipeDismissY {
    type Element = Self;
    fn into_element(self) -> Self::Element {
        self
    }
}

type SharedSwipeY = Rc<RefCell<SwipeYState>>;

impl Element for SwipeDismissY {
    type RequestLayoutState = ();
    type PrepaintState = Option<(Hitbox, SharedSwipeY, f32)>;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let child = self.child.as_mut().expect("SwipeDismissY child missing");
        (child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let shared = id.map(|gid| {
            window.with_element_state::<SharedSwipeY, _>(gid, |prev, _| {
                let rc = prev.unwrap_or_default();
                (rc.clone(), rc)
            })
        });
        let now = Instant::now();
        let (dy, sample_velocity) = if let Some(shared) = &shared {
            let mut st = shared.borrow_mut();
            if let Some(settle) = st.settle.take() {
                match settle {
                    SwipeSettle::Return(spring) => {
                        let (offset, velocity) = spring.sample(now);
                        st.offset_y = if self.reduce_motion { 0. } else { offset };
                        if !self.reduce_motion && (offset != 0. || velocity != 0.) {
                            st.settle = Some(SwipeSettle::Return(spring));
                            window.request_animation_frame();
                        }
                    }
                    SwipeSettle::Dismiss {
                        from,
                        to,
                        duration_secs,
                        started_at,
                        start_slope,
                    } => {
                        let progress = if self.reduce_motion {
                            1.
                        } else {
                            now.saturating_duration_since(started_at).as_secs_f32() / duration_secs
                        };
                        st.offset_y = lerp(from, to, settle_progress(progress, start_slope));
                        if progress < 1. {
                            st.settle = Some(settle);
                            window.request_animation_frame();
                        } else {
                            let dismiss = self.on_dismiss.clone();
                            window.on_next_frame(move |window, cx| dismiss(window, cx));
                        }
                    }
                }
            }
            let offset = st.offset_y;
            let velocity = st
                .painted_offset
                .replace((offset, now))
                .map_or(0., |(prev, time)| {
                    let seconds = now.duration_since(time).as_secs_f32();
                    if self.reduce_motion || seconds > 0.075 {
                        0.
                    } else {
                        (offset - prev) / seconds.max(0.004)
                    }
                });
            if velocity.abs() >= 67. {
                window.request_animation_frame();
            }
            (offset, velocity)
        } else {
            (0., 0.)
        };

        if let Some(progress) = &self.drag_progress {
            progress.set(clamp01(dy / f32::from(bounds.size.height).max(1.)));
        }
        let offset = point(px(0.), px(dy));
        let child = self.child.as_mut().expect("SwipeDismissY child missing");
        window.with_element_offset(offset, |window| child.prepaint(window, cx));
        let shifted_bounds = Bounds::new(bounds.origin + offset, bounds.size);
        shared.map(|state| {
            (
                window.insert_hitbox(shifted_bounds, HitboxBehavior::Normal),
                state,
                sample_velocity,
            )
        })
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let child = self.child.as_mut().expect("SwipeDismissY child missing");
        let Some((hitbox, shared, sample_velocity)) = prepaint.clone() else {
            child.paint(window, cx);
            return;
        };
        let drag_y = shared.borrow().offset_y;
        if drag_y > 0.5 && !self.reduce_motion && self.drag_progress.is_none() {
            let gap_h = px(drag_y.min(f32::from(bounds.size.height)));
            let progress = clamp01(drag_y / f32::from(bounds.size.height).max(200.0));
            let pal = palette();
            window.paint_quad(PaintQuad {
                bounds: Bounds::new(bounds.origin, size(bounds.size.width, gap_h)),
                corner_radii: Corners::default(),
                background: linear_gradient(
                    180.0,
                    linear_color_stop(rgba_f32(pal.background, 0.22 * (1.0 - progress)), 0.0),
                    linear_color_stop(rgba_f32(pal.background, 0.72 * (1.0 - progress)), 1.0),
                ),
                border_widths: Edges {
                    bottom: px(1.0),
                    ..Default::default()
                },
                border_color: rgba_f32(pal.outline, 0.42 * (1.0 - progress)).into(),
                border_style: BorderStyle::Solid,
            });
        }
        let threshold = self.threshold;
        let start_band = self.start_band.clone();
        let reduce_motion = self.reduce_motion;
        let view = window.current_view();
        window.on_mouse_event(move |event: &TouchDragEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            let delta = event.position - event.start_position;
            let dy = f32::from(delta.y).max(0.);
            let mut state = shared.borrow_mut();
            let changed = match event.phase {
                TouchPhase::Started
                    if hitbox.is_hovered(window)
                        && hitbox.bounds.contains(&event.start_position)
                        && start_band
                            .contains(&f32::from(event.start_position.y - hitbox.bounds.top()))
                        && !matches!(state.settle, Some(SwipeSettle::Dismiss { .. })) =>
                {
                    window.prevent_default();
                    cx.stop_propagation();
                    state.begin(event.timestamp);
                    true
                }
                TouchPhase::Moved if state.dragging => {
                    let y = f32::from(delta.y);
                    state.track(y, event.timestamp);
                    if reduce_motion {
                        return;
                    }
                    let offset = (state.drag_origin + y).max(0.);
                    let changed = state.offset_y != offset;
                    state.offset_y = offset;
                    changed
                }
                TouchPhase::Ended if state.dragging => {
                    let velocity = state.release_velocity(event.timestamp);
                    if !reduce_motion {
                        state.offset_y = (state.drag_origin + f32::from(delta.y)).max(0.);
                    }
                    let fast_flick = velocity >= 480. && dy >= threshold * 0.3;
                    let commit =
                        (dy >= threshold || fast_flick) && dy > f32::from(delta.x).abs() * 1.15;
                    if commit {
                        crate::media::haptic(0);
                    }
                    let target = commit.then(|| f32::from(bounds.size.height).max(state.offset_y));
                    state.settle(target, velocity, Instant::now());
                    true
                }
                TouchPhase::Cancelled if state.dragging => {
                    state.settle(None, 0., Instant::now());
                    true
                }
                _ => false,
            };
            if changed {
                cx.notify(view);
            }
        });
        window.with_motion_sample(point(px(0.), px(sample_velocity)), |window| {
            child.paint(window, cx)
        });
    }
}

/// Tracks cover-art fade-ins once resolved from `CoverAsset` and provides subtle shimmer placeholders.
const MAX_COVER_TIMESTAMPS: usize = 512;

#[derive(Default)]
struct CoverFadeCache {
    seen_at: HashMap<String, Instant>,
    order: VecDeque<String>,
}

thread_local! {
    static COVER_FADES: RefCell<CoverFadeCache> = RefCell::new(CoverFadeCache::default());
}

pub(super) fn cover_opacity(key: &str, window: &mut Window, reduce_motion: bool) -> f32 {
    if reduce_motion {
        return 1.0;
    }
    let now = Instant::now();
    let started = COVER_FADES.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(time) = cache.seen_at.get(key) {
            return *time;
        }
        if cache.order.len() >= MAX_COVER_TIMESTAMPS
            && let Some(oldest) = cache.order.pop_front()
        {
            cache.seen_at.remove(&oldest);
        }
        cache.order.push_back(key.to_owned());
        cache.seen_at.insert(key.to_owned(), now);
        now
    });
    let t = now.duration_since(started).as_secs_f32() / (COVER_FADE_MS as f32 / 1000.0);
    if t >= 1.0 {
        1.0
    } else {
        window.request_animation_frame();
        ease_out_cubic(t)
    }
}

pub(super) fn placeholder(radius: Pixels) -> Div {
    let colors = palette();
    div()
        .rounded(radius)
        .bg(rgb(colors.surface))
        .border_1()
        .border_color(alpha_rgba(colors.outline, 0x35))
}

pub(super) fn lyric_placeholder() -> Div {
    let widths = [210.0_f32, 268.0, 174.0, 240.0, 196.0];
    div().w_full().flex().flex_col().gap_4().py_4().children(
        widths
            .into_iter()
            .map(|width| placeholder(px(10.)).w(px(width)).h(px(22.))),
    )
}

/// Immediate 0ms tactile touch press feedback tracker for GPUI mobile.
#[derive(Clone, Copy, PartialEq, Eq)]
struct PressedItem {
    id: u64,
    started_at: Instant,
}

struct ReleasedItem {
    id: u64,
    peak: f32,
    released_at: Instant,
}

#[derive(Default)]
struct PressState {
    claim_stamp: Option<Point<Pixels>>,
    active: Option<PressedItem>,
    releasing: Vec<ReleasedItem>,
}

thread_local! {
    static PRESS: RefCell<PressState> = RefCell::new(PressState::default());
    static HAS_PRESS_ACTIVITY: Cell<bool> = const { Cell::new(false) };
}

const PRESS_IN_MS: f32 = 65.0;
const PRESS_OUT_MS: f32 = 160.0;

pub(super) fn release_all_presses() -> bool {
    if !HAS_PRESS_ACTIVITY.with(Cell::get) {
        return false;
    }
    let now = Instant::now();
    PRESS.with(|cell| {
        let mut st = cell.borrow_mut();
        st.claim_stamp = None;
        if let Some(active) = st.active.take() {
            let held =
                clamp01(now.duration_since(active.started_at).as_secs_f32() * 1000.0 / PRESS_IN_MS);
            st.releasing.retain(|r| r.id != active.id);
            st.releasing.push(ReleasedItem {
                id: active.id,
                peak: ease_out_cubic(held).max(0.45),
                released_at: now,
            });
            if st.releasing.len() > 8 {
                st.releasing.remove(0);
            }
            HAS_PRESS_ACTIVITY.with(|flag| flag.set(true));
            true
        } else {
            if st.releasing.is_empty() {
                HAS_PRESS_ACTIVITY.with(|flag| flag.set(false));
            }
            false
        }
    })
}

fn claim_press(id: u64, start_pos: Point<Pixels>) -> bool {
    let now = Instant::now();
    PRESS.with(|cell| {
        let mut st = cell.borrow_mut();
        if st.claim_stamp == Some(start_pos) && st.active.is_some() {
            return false;
        }
        st.claim_stamp = Some(start_pos);
        st.releasing.retain(|r| r.id != id);
        st.active = Some(PressedItem {
            id,
            started_at: now,
        });
        HAS_PRESS_ACTIVITY.with(|flag| flag.set(true));
        true
    })
}

fn press_strength(id: u64, window: &mut Window, reduce_motion: bool) -> f32 {
    if !HAS_PRESS_ACTIVITY.with(Cell::get) {
        return 0.0;
    }
    if reduce_motion {
        return PRESS.with(|cell| {
            let st = cell.borrow();
            HAS_PRESS_ACTIVITY
                .with(|flag| flag.set(st.active.is_some() || !st.releasing.is_empty()));
            if st.active.is_some_and(|a| a.id == id) {
                0.85
            } else {
                0.0
            }
        });
    }
    let now = Instant::now();
    let (val, animating) = PRESS.with(|cell| {
        let mut st = cell.borrow_mut();
        st.releasing
            .retain(|r| now.duration_since(r.released_at).as_secs_f32() * 1000.0 < PRESS_OUT_MS);
        let any_activity = st.active.is_some() || !st.releasing.is_empty();
        HAS_PRESS_ACTIVITY.with(|flag| flag.set(any_activity));
        if let Some(active) = st.active.filter(|a| a.id == id) {
            let elapsed = now.duration_since(active.started_at).as_secs_f32() * 1000.0;
            let progress = clamp01(elapsed / PRESS_IN_MS);
            return (ease_out_cubic(progress), progress < 1.0);
        }
        if let Some(rel) = st.releasing.iter().find(|r| r.id == id) {
            let elapsed = now.duration_since(rel.released_at).as_secs_f32() * 1000.0;
            let remain = 1.0 - ease_out_cubic(clamp01(elapsed / PRESS_OUT_MS));
            return (rel.peak * remain, remain > 0.01);
        }
        (0.0, false)
    });
    if animating {
        window.request_animation_frame();
    }
    val
}

struct Fnv1aHasher(u64);

impl Default for Fnv1aHasher {
    fn default() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
}

impl Hasher for Fnv1aHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 ^= u64::from(byte);
            self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
        }
    }
}

pub(super) fn hash_tag_str(tag: &str, value: &str) -> u64 {
    let mut h = Fnv1aHasher::default();
    h.write(tag.as_bytes());
    h.write(value.as_bytes());
    h.finish()
}

pub(super) fn hash_tag_index(tag: &str, value: &str, index: usize) -> u64 {
    let mut h = Fnv1aHasher::default();
    h.write(tag.as_bytes());
    h.write(value.as_bytes());
    index.hash(&mut h);
    h.finish()
}

pub(super) fn hash_tag_id(tag: &str, id: &ElementId) -> u64 {
    let mut h = Fnv1aHasher::default();
    h.write(tag.as_bytes());
    id.hash(&mut h);
    h.finish()
}

pub(super) fn hash_str(key: &str) -> u64 {
    let mut h = Fnv1aHasher::default();
    h.write(key.as_bytes());
    h.finish()
}

/// Lightweight overlay element enabling immediate tactile touch-down highlight + gentle release fade.
#[derive(Clone, Copy)]
pub(super) struct TactileLayer {
    key: u64,
    radius: Pixels,
    tint_rgb: u32,
    strength_alpha: f32,
}

impl IntoElement for TactileLayer {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for TactileLayer {
    type RequestLayoutState = ();
    type PrepaintState = Option<Hitbox>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.position = Position::Absolute;
        style.inset = Edges::all(px(0.).into());
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
        bounds
            .intersects(&window.content_mask().bounds)
            .then(|| window.insert_hitbox(bounds, HitboxBehavior::Normal))
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(hitbox) = prepaint.clone() else {
            return;
        };
        let press_id = self.key;
        let reduce = cx.reduce_motion();
        let s = press_strength(press_id, window, reduce);
        if s > 0.01 {
            window.paint_quad(PaintQuad {
                bounds,
                corner_radii: Corners::all(self.radius),
                background: rgba_f32(self.tint_rgb, s * self.strength_alpha).into(),
                border_widths: Edges::all(px(1.0)),
                border_color: rgba_f32(self.tint_rgb, s * (self.strength_alpha * 1.35)).into(),
                border_style: BorderStyle::Solid,
            });
        }
        let view = window.current_view();
        window.on_mouse_event(move |event: &TouchDragEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            if event.phase == TouchPhase::Started
                && hitbox.is_hovered(window)
                && bounds.contains(&event.start_position)
                && claim_press(press_id, event.start_position)
            {
                cx.notify(view);
            }
        });
    }
}

pub(super) fn tactile_layer(
    key: u64,
    radius: Pixels,
    tint_rgb: u32,
    strength_alpha: f32,
) -> TactileLayer {
    TactileLayer {
        key,
        radius,
        tint_rgb,
        strength_alpha,
    }
}

/// Adds a rubber band to the unconsumed portion of a touchscreen scroll.
pub(super) fn elastic_scroll(
    id: impl Into<ElementId>,
    handle: ScrollHandle,
    reduce_motion: bool,
    child: AnyElement,
) -> AnyElement {
    if reduce_motion {
        return child;
    }
    ElasticScrollElement {
        id: id.into(),
        handle,
        child: Some(child),
    }
    .into_any_element()
}

pub(super) struct ElasticScrollElement {
    id: ElementId,
    handle: ScrollHandle,
    child: Option<AnyElement>,
}

#[derive(Default)]
pub(super) struct ElasticState {
    pull: f32,
    spring: Option<SpringReturn>,
    momentum_hit: bool,
    last_momentum_step: Option<Instant>,
}

impl ElasticState {
    // Resistance rises continuously as the finger pulls farther from the edge.
    const LIMIT: f32 = 38.;
    const RESISTANCE: f32 = 90.;

    fn stretch(&self) -> f32 {
        Self::LIMIT * self.pull / (Self::RESISTANCE + self.pull.abs())
    }

    fn catch(&mut self, now: Instant) {
        if let Some(spring) = self.spring.take() {
            let (shift, _) = spring.sample(now);
            self.pull = Self::RESISTANCE * shift / (Self::LIMIT - shift.abs());
        }
    }

    fn settle(&mut self, now: Instant) -> bool {
        let shift = self.stretch();
        self.pull = 0.;
        if shift.abs() <= 0.15 {
            return false;
        }
        self.spring = Some(SpringReturn::new(shift, 0., now));
        true
    }
}

impl IntoElement for ElasticScrollElement {
    type Element = Self;
    fn into_element(self) -> Self::Element {
        self
    }
}

type SharedElastic = Rc<RefCell<ElasticState>>;

impl Element for ElasticScrollElement {
    type RequestLayoutState = ();
    type PrepaintState = (f32, f32, Hitbox, Option<SharedElastic>);

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let child = self.child.as_mut().expect("ElasticScroll child missing");
        (child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let shared = id.map(|gid| {
            window.with_element_state::<SharedElastic, _>(gid, |prev, _| {
                let rc = prev.unwrap_or_default();
                (rc.clone(), rc)
            })
        });
        let (stretch, velocity) = if let Some(shared) = &shared {
            let mut state = shared.borrow_mut();
            if let Some(spring) = state.spring {
                let (shift, velocity) = spring.sample(Instant::now());
                if shift == 0. && velocity == 0. {
                    state.spring = None;
                } else {
                    window.request_animation_frame();
                }
                (shift, velocity)
            } else {
                (state.stretch(), 0.)
            }
        } else {
            (0., 0.)
        };

        let child = self.child.as_mut().expect("ElasticScroll child missing");
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            window.with_element_offset(point(px(0.), px(stretch)), |window| {
                child.prepaint(window, cx);
            });
        });
        (stretch, velocity, hitbox, shared)
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let child = self.child.as_mut().expect("ElasticScroll child missing");
        let (shift, velocity, hitbox, shared_opt) = prepaint.clone();
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            window.with_motion_sample(point(px(0.), px(velocity)), |window| {
                child.paint(window, cx)
            })
        });
        if shift.abs() > 0.15 {
            let ratio = clamp01(shift.abs() / 36.0);
            // Soften the exposed edge in proportion to rebound speed. The gradient
            // stays in the gap and costs the same quad as the stationary edge.
            let trail = clamp01(velocity.abs() / 190.);
            let glow_h =
                px((shift.abs() * (0.55 + 0.45 * trail)).min(f32::from(bounds.size.height)));
            let pal = palette();
            let (origin, angle) = if shift > 0. {
                (bounds.origin, 180.)
            } else {
                (point(bounds.origin.x, bounds.bottom() - glow_h), 0.)
            };
            window.paint_quad(PaintQuad {
                bounds: Bounds::new(origin, size(bounds.size.width, glow_h)),
                corner_radii: Corners::default(),
                background: linear_gradient(
                    angle,
                    linear_color_stop(rgba_f32(pal.accent, ratio * (0.09 + 0.025 * trail)), 0.),
                    linear_color_stop(rgba_f32(pal.accent, 0.), 1.),
                ),
                border_widths: Edges::default(),
                border_color: transparent_black(),
                border_style: BorderStyle::Solid,
            });
        }

        if let Some(shared) = shared_opt {
            let handle = self.handle.clone();
            let view = window.current_view();
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                if event.source == ScrollSource::Pointer {
                    return;
                }
                let over_viewport = hitbox.should_handle_scroll(window);
                let dy = f32::from(event.delta.pixel_delta(window.line_height()).y);
                let mut state = shared.borrow_mut();
                let now = Instant::now();
                let direct = event.source == ScrollSource::Touch;
                let released =
                    matches!(event.touch_phase, TouchPhase::Ended | TouchPhase::Cancelled);
                if phase == DispatchPhase::Capture {
                    if direct
                        && released
                        && (!over_viewport
                            || dy == 0.
                            || event.touch_phase == TouchPhase::Cancelled)
                        && state.settle(now)
                    {
                        cx.notify(view);
                    }
                    return;
                }
                if !over_viewport || dy == 0. {
                    return;
                }

                let current = handle.offset();
                let max = f32::from(handle.max_offset().y);
                let y = f32::from(current.y).clamp(-max, 0.);
                if max <= 0. {
                    return;
                }
                let beyond = y + dy - (y + dy).clamp(-max, 0.);
                if !direct {
                    let elapsed = state.last_momentum_step.replace(now).map_or_else(
                        || {
                            window
                                .refresh_interval(cx)
                                .unwrap_or(Duration::from_millis(16))
                        },
                        |last| now.saturating_duration_since(last),
                    );
                    if beyond != 0. && !state.momentum_hit {
                        state.momentum_hit = true;
                        let speed = dy / elapsed.as_secs_f32().max(0.004);
                        if speed.abs() > 350. && state.spring.is_none() {
                            let impulse = (speed * 0.13).clamp(-320., 320.);
                            state.spring = Some(SpringReturn::new(0., impulse, now));
                            cx.notify(view);
                        }
                    }
                    return;
                }

                state.momentum_hit = false;
                state.last_momentum_step = None;
                if state.spring.is_some() {
                    state.catch(now);
                }
                let mut changed = false;
                if state.pull * dy < 0. {
                    // Unwind the rubber band before taking up movement in the list again.
                    let consumed = dy.signum() * dy.abs().min(state.pull.abs());
                    state.pull += consumed;
                    let remaining = (y + dy - consumed).clamp(-max, 0.);
                    handle.set_offset(point(current.x, px(remaining)));
                    cx.stop_propagation();
                    changed = true;
                } else if beyond != 0. {
                    let previous = state.pull;
                    state.pull = (state.pull + beyond).clamp(-170., 170.);
                    changed = state.pull != previous;
                }
                if released {
                    changed |= state.settle(now);
                }
                if changed {
                    cx.notify(view);
                }
            });
        }
    }
}

/// Smoothly animates a `ScrollHandle` toward a target Y offset without snapping.
#[derive(Default)]
pub(super) struct SmoothScroll {
    target_y: Option<f32>,
    motion: Option<Tween>,
}

impl SmoothScroll {
    pub(super) fn scroll_to_y(&mut self, target_y: f32) {
        if self.target_y != Some(target_y) {
            self.motion = None;
            self.target_y = Some(target_y);
        }
    }

    pub(super) fn is_active(&self) -> bool {
        self.target_y.is_some()
    }

    pub(super) fn cancel(&mut self) {
        self.target_y = None;
        self.motion = None;
    }

    pub(super) fn step(&mut self, handle: &ScrollHandle, window: &mut Window, reduce_motion: bool) {
        let Some(target) = self.target_y else {
            return;
        };
        let current = handle.offset();
        let max_y = f32::from(handle.max_offset().y).max(0.0);
        let clamped_target = target.clamp(-max_y, 0.);
        let current_y = f32::from(current.y);
        let distance = (clamped_target - current_y).abs();
        if reduce_motion || distance <= 0.25 {
            handle.set_offset(point(current.x, px(clamped_target)));
            self.cancel();
            return;
        }
        let motion = self.motion.get_or_insert_with(|| Tween::settled(current_y));
        if motion.to != clamped_target {
            let seconds = (0.22 + 0.006 * distance.sqrt()).min(0.54);
            motion.start(clamped_target, Duration::from_secs_f32(seconds), false);
        }
        let now = Instant::now();
        handle.set_offset(point(current.x, px(motion.value_at(now, false))));
        if motion.active_at(now, false) {
            window.request_animation_frame();
        } else {
            self.cancel();
        }
    }
}

/// Morphs seamlessly between Play triangle and Pause bars (`PathBuilder`).
pub(super) fn playback_glyph(
    id: impl Into<ElementId>,
    playing: bool,
    size_px: f32,
    color_rgb: u32,
) -> PlaybackGlyphElement {
    PlaybackGlyphElement {
        id: id.into(),
        playing,
        size_px,
        color_rgb,
    }
}

pub(super) struct PlaybackGlyphElement {
    id: ElementId,
    playing: bool,
    size_px: f32,
    color_rgb: u32,
}

impl IntoElement for PlaybackGlyphElement {
    type Element = Self;
    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for PlaybackGlyphElement {
    type RequestLayoutState = ();
    type PrepaintState = f32;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size = size(px(self.size_px).into(), px(self.size_px).into());
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let target = if self.playing { 1.0_f32 } else { 0.0_f32 };
        let reduce = cx.reduce_motion();
        let Some(gid) = id else {
            return target;
        };
        window.with_element_state::<Tween, _>(gid, |prev, window| {
            let mut tween = prev.unwrap_or_else(|| Tween::settled(target));
            if (tween.to - target).abs() > 0.01 {
                tween.start(target, Duration::from_millis(210), reduce);
            }
            let now = Instant::now();
            let val = tween.value_at(now, reduce);
            if tween.active_at(now, reduce) {
                window.request_animation_frame();
            }
            (val, tween)
        })
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        morph: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let morph = *morph;
        let s = self.size_px;
        let ox = f32::from(bounds.origin.x) + (f32::from(bounds.size.width) - s) * 0.5;
        let oy = f32::from(bounds.origin.y) + (f32::from(bounds.size.height) - s) * 0.5;
        let color = alpha_rgba(self.color_rgb, 0xff);
        if morph >= 0.995 {
            let bar_w = s * 0.22;
            let bar_h = s * 0.66;
            let top = oy + s * 0.17;
            for x in [ox + s * 0.19, ox + s * 0.59] {
                window.paint_quad(PaintQuad {
                    bounds: Bounds::new(point(px(x), px(top)), size(px(bar_w), px(bar_h))),
                    corner_radii: Corners::all(px(bar_w * 0.3)),
                    background: color.into(),
                    border_widths: Edges::default(),
                    border_color: transparent_black(),
                    border_style: BorderStyle::Solid,
                });
            }
            return;
        }
        let scale = window.scale_factor();
        let side_px = (s * scale).round() as u32;
        let image = crate::ui::raster::playback_glyph_image(side_px, morph, self.color_rgb, cx);
        let glyph_bounds = Bounds::new(point(px(ox), px(oy)), size(px(s), px(s)));
        let _ = window.paint_image(
            glyph_bounds,
            glyph_bounds,
            Corners::default(),
            image,
            0,
            false,
        );
    }
}

/// Compact status mark for the active track in a list.
pub(super) fn equalizer_bars(playing: bool, color_rgb: u32) -> Canvas<()> {
    thread_local! {
        static EQ_START: Instant = Instant::now();
    }
    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            if !bounds.intersects(&window.content_mask().bounds) {
                return;
            }
            let ox = f32::from(bounds.origin.x);
            let bottom = f32::from(bounds.bottom());
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            let bar_w = (w * 0.22).max(2.0);
            let gap = ((w - bar_w * 3.0) * 0.5).max(1.5);
            let heights = if playing && !cx.reduce_motion() {
                window.request_animation_frame();
                let t = EQ_START.with(|start| start.elapsed().as_secs_f32());
                [
                    0.28 + 0.66 * (0.5 + 0.5 * (t * 7.2 + 0.4).sin()),
                    0.28 + 0.68 * (0.5 + 0.5 * (t * 9.5 + 2.1).sin()),
                    0.28 + 0.64 * (0.5 + 0.5 * (t * 6.4 + 4.2).sin()),
                ]
            } else if playing {
                [0.48, 0.86, 0.63]
            } else {
                [0.3; 3]
            };
            let color = alpha_rgba(color_rgb, 0xff);

            for (i, ratio) in heights.into_iter().enumerate() {
                let bh = (h * ratio).max(bar_w);
                let bx = ox + i as f32 * (bar_w + gap);
                window.paint_quad(PaintQuad {
                    bounds: Bounds::new(point(px(bx), px(bottom - bh)), size(px(bar_w), px(bh))),
                    corner_radii: Corners::all(px(bar_w * 0.5)),
                    background: color.into(),
                    border_widths: Edges::default(),
                    border_color: transparent_black(),
                    border_style: BorderStyle::Solid,
                });
            }
        },
    )
}

/// Sliding spring indicator pill inside equal-column horizontal tab bars (`tab_bar`, `profile` periods).
pub(super) fn sliding_pill_rail(
    id: impl Into<ElementId>,
    active_index: usize,
    count: usize,
    pill_width: Option<f32>,
    pill_height: f32,
    fill_rgba: Rgba,
) -> SlidingPillElement {
    SlidingPillElement {
        id: id.into(),
        active_index,
        count,
        pill_width,
        pill_height,
        fill_rgba,
    }
}

pub(super) struct SlidingPillElement {
    id: ElementId,
    active_index: usize,
    count: usize,
    pill_width: Option<f32>,
    pill_height: f32,
    fill_rgba: Rgba,
}

impl IntoElement for SlidingPillElement {
    type Element = Self;
    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for SlidingPillElement {
    type RequestLayoutState = ();
    type PrepaintState = f32;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.position = Position::Absolute;
        style.inset = Edges::all(px(0.0).into());
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let target = if self.count == 0 {
            0.0
        } else {
            self.active_index.min(self.count - 1) as f32
        };
        let reduce = cx.reduce_motion();
        let Some(gid) = id else {
            return target;
        };
        window.with_element_state::<Tween, _>(gid, |prev, window| {
            let mut tween = prev.unwrap_or_else(|| Tween::settled(target));
            if (tween.to - target).abs() > 0.01 {
                tween.start(target, Duration::from_millis(240), reduce);
            }
            let now = Instant::now();
            let val = tween.value_at(now, reduce);
            if tween.active_at(now, reduce) {
                window.request_animation_frame();
            }
            (val, tween)
        })
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        current: &mut Self::PrepaintState,
        window: &mut Window,
        _cx: &mut App,
    ) {
        if self.count == 0 {
            return;
        }
        let col_w = f32::from(bounds.size.width) / self.count as f32;
        let pw = self.pill_width.map(|w| w.min(col_w)).unwrap_or(col_w);
        let center_x = f32::from(bounds.origin.x) + (*current + 0.5) * col_w;
        let y =
            f32::from(bounds.origin.y) + (f32::from(bounds.size.height) - self.pill_height) * 0.5;
        window.paint_quad(PaintQuad {
            bounds: Bounds::new(
                point(px(center_x - pw * 0.5), px(y)),
                size(px(pw), px(self.pill_height)),
            ),
            corner_radii: Corners::all(px(self.pill_height * 0.5)),
            background: self.fill_rgba.into(),
            border_widths: Edges::default(),
            border_color: transparent_black(),
            border_style: BorderStyle::Solid,
        });
    }
}

/// Scroll-driven frosted backdrop scrim painted cleanly behind sticky headers as content scrolls under.
pub(super) fn sticky_header_scrim(scroll: ScrollHandle) -> Canvas<()> {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let scrolled = (-f32::from(scroll.offset().y)).max(0.0);
            let alpha = clamp01(scrolled / 38.0);
            if alpha <= 0.01 {
                return;
            }
            let pal = palette();
            window.paint_quad(PaintQuad {
                bounds,
                corner_radii: Corners::default(),
                background: linear_gradient(
                    180.0,
                    linear_color_stop(rgba_f32(pal.background, 0.94 * alpha), 0.0),
                    linear_color_stop(rgba_f32(pal.background, 0.80 * alpha), 1.0),
                ),
                border_widths: Edges {
                    bottom: px(1.0),
                    ..Default::default()
                },
                border_color: rgba_f32(pal.outline, 0.38 * alpha).into(),
                border_style: BorderStyle::Solid,
            });
        },
    )
}

/// Soft horizontal edge fade scrims on carousels when more content overflows left or right.
pub(super) fn horizontal_rail_fades(scroll: ScrollHandle) -> Div {
    div().absolute().inset_0().child(
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let pal = palette();
                let cur_x = f32::from(scroll.offset().x);
                let max_x = f32::from(scroll.max_offset().x);
                let left_alpha = clamp01((-cur_x) / 24.0);
                let right_alpha = if max_x > 1.0 {
                    clamp01((max_x + cur_x) / 24.0)
                } else {
                    0.0
                };
                let fade_w = px(22.0);
                if left_alpha > 0.02 {
                    window.paint_quad(PaintQuad {
                        bounds: Bounds::new(bounds.origin, size(fade_w, bounds.size.height)),
                        corner_radii: Corners::default(),
                        background: linear_gradient(
                            90.0,
                            linear_color_stop(rgba_f32(pal.background, 0.88 * left_alpha), 0.0),
                            linear_color_stop(rgba_f32(pal.background, 0.0), 1.0),
                        ),
                        border_widths: Edges::default(),
                        border_color: transparent_black(),
                        border_style: BorderStyle::Solid,
                    });
                }
                if right_alpha > 0.02 {
                    window.paint_quad(PaintQuad {
                        bounds: Bounds::new(
                            point(bounds.right() - fade_w, bounds.origin.y),
                            size(fade_w, bounds.size.height),
                        ),
                        corner_radii: Corners::default(),
                        background: linear_gradient(
                            270.0,
                            linear_color_stop(rgba_f32(pal.background, 0.88 * right_alpha), 0.0),
                            linear_color_stop(rgba_f32(pal.background, 0.0), 1.0),
                        ),
                        border_widths: Edges::default(),
                        border_color: transparent_black(),
                        border_style: BorderStyle::Solid,
                    });
                }
            },
        )
        .size_full(),
    )
}

#[derive(Clone, Default)]
pub(super) struct ScrubState {
    pub dragging: bool,
    preview_ratio: Option<f32>,
    pending_seek: Option<(u64, Instant)>,
    thumb_scale: Option<Tween>,
}

impl ScrubState {
    pub(super) fn elapsed_override(&mut self, elapsed: u64, duration: u64) -> Option<u64> {
        if self.dragging {
            return self
                .preview_ratio
                .map(|ratio| (ratio * duration as f32).round() as u64);
        }
        let (target, requested) = self.pending_seek?;
        if requested.elapsed() >= Duration::from_secs(1) || target.abs_diff(elapsed) < 280 {
            self.pending_seek = None;
            return None;
        }
        Some(target.min(duration))
    }

    fn seek_to(&mut self, target: u64) {
        self.dragging = false;
        self.preview_ratio = None;
        self.pending_seek = Some((target, Instant::now()));
    }
}

pub(super) type SharedScrub = Rc<RefCell<ScrubState>>;

pub(super) fn new_scrub() -> SharedScrub {
    Rc::new(RefCell::new(ScrubState::default()))
}

#[inline]
fn live_elapsed_ms(anchor_ms: u64, anchor_at: Instant, duration_ms: u64, playing: bool) -> u64 {
    let cur = if playing {
        anchor_ms.saturating_add(Instant::now().duration_since(anchor_at).as_millis() as u64)
    } else {
        anchor_ms
    };
    if duration_ms > 0 {
        cur.min(duration_ms)
    } else {
        cur
    }
}

pub(super) fn smooth_progress_strip(
    anchor_ms: u64,
    anchor_at: Instant,
    duration_ms: u64,
    playing: bool,
) -> Canvas<()> {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let ratio = if duration_ms == 0 {
                0.0
            } else {
                let elapsed = live_elapsed_ms(anchor_ms, anchor_at, duration_ms, playing);
                clamp01(elapsed as f32 / duration_ms as f32)
            };
            let pal = palette();
            window.paint_quad(PaintQuad {
                bounds,
                corner_radii: Corners::default(),
                background: rgba_f32(pal.outline, 0.36).into(),
                border_widths: Edges::default(),
                border_color: transparent_black(),
                border_style: BorderStyle::Solid,
            });
            if ratio > 0.002 {
                let fill_w = px(f32::from(bounds.size.width) * ratio);
                window.paint_quad(PaintQuad {
                    bounds: Bounds::new(bounds.origin, size(fill_w, bounds.size.height)),
                    corner_radii: Corners::all(px(1.5)),
                    background: linear_gradient(
                        90.0,
                        linear_color_stop(rgba_f32(pal.accent, 0.78), 0.0),
                        linear_color_stop(rgba_f32(pal.accent, 1.0), 1.0),
                    ),
                    border_widths: Edges::default(),
                    border_color: transparent_black(),
                    border_style: BorderStyle::Solid,
                });
            }
        },
    )
}

pub(super) fn interactive_scrub_bar(
    scrub: SharedScrub,
    anchor_ms: u64,
    anchor_at: Instant,
    duration_ms: u64,
    playing: bool,
    sections: Vec<(u64, u64, bool)>,
    on_seek: Rc<dyn Fn(u64, &mut Window, &mut App)>,
) -> Canvas<Hitbox> {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |bounds, hitbox, window, cx| {
            let pal = palette();
            let snap_elapsed = live_elapsed_ms(anchor_ms, anchor_at, duration_ms, playing);
            let shown_elapsed = scrub
                .borrow_mut()
                .elapsed_override(snap_elapsed, duration_ms)
                .unwrap_or(snap_elapsed);
            let ratio = if duration_ms == 0 {
                0.0
            } else {
                clamp01(shown_elapsed as f32 / duration_ms as f32)
            };

            let (dragging, thumb_boost) = {
                let mut state = scrub.borrow_mut();
                let dragging = state.dragging;
                let target = if dragging { 1. } else { 0. };
                let reduce_motion = cx.reduce_motion();
                let tween = state.thumb_scale.get_or_insert_with(|| Tween::settled(0.));
                if tween.to != target {
                    tween.start(target, Duration::from_millis(150), reduce_motion);
                }
                let now = Instant::now();
                if tween.active_at(now, reduce_motion) {
                    window.request_animation_frame();
                }
                (dragging, tween.value_at(now, reduce_motion))
            };

            let track_h = px(4.0 + 3.0 * thumb_boost);
            let track_y = bounds.origin.y + (bounds.size.height - track_h) * 0.5;
            let track_bounds = Bounds::new(
                point(bounds.origin.x, track_y),
                size(bounds.size.width, track_h),
            );
            window.paint_quad(PaintQuad {
                bounds: track_bounds,
                corner_radii: Corners::all(track_h * 0.5),
                background: rgba_f32(pal.outline, 0.58).into(),
                border_widths: Edges::default(),
                border_color: transparent_black(),
                border_style: BorderStyle::Solid,
            });

            let fill_w = px(f32::from(bounds.size.width) * ratio);
            window.paint_quad(PaintQuad {
                bounds: Bounds::new(point(bounds.origin.x, track_y), size(fill_w, track_h)),
                corner_radii: Corners::all(track_h * 0.5),
                background: rgb(pal.accent).into(),
                border_widths: Edges::default(),
                border_color: transparent_black(),
                border_style: BorderStyle::Solid,
            });

            if duration_ms > 0 {
                for (start, end, chorus) in &sections {
                    let x = bounds.left() + bounds.size.width * (*start).min(duration_ms) as f32 / duration_ms as f32;
                    let width = bounds.size.width * end.min(&duration_ms).saturating_sub(*start) as f32 / duration_ms as f32;
                    if width > px(1.) {
                        let band = Bounds::new(point(x, track_y - px(3.)), size(width - px(1.), px(2.)));
                        window.paint_quad(fill(band, rgba_f32(if *chorus { pal.accent } else { pal.wave }, if *chorus { 0.9 } else { 0.52 })));
                    }
                }
            }

            let knob_size = px(14.0 + 6.0 * thumb_boost);
            let center_x = f32::from(bounds.origin.x) + f32::from(fill_w);
            let center_y = f32::from(bounds.origin.y + bounds.size.height * 0.5);
            if dragging || thumb_boost > 0.05 {
                let halo = knob_size + px(12.0 * thumb_boost);
                window.paint_quad(PaintQuad {
                    bounds: Bounds::new(
                        point(
                            px(center_x - f32::from(halo) * 0.5),
                            px(center_y - f32::from(halo) * 0.5),
                        ),
                        size(halo, halo),
                    ),
                    corner_radii: Corners::all(halo * 0.5),
                    background: rgba_f32(pal.accent, 0.24 * thumb_boost).into(),
                    border_widths: Edges::default(),
                    border_color: transparent_black(),
                    border_style: BorderStyle::Solid,
                });
            }
            window.paint_quad(PaintQuad {
                bounds: Bounds::new(
                    point(
                        px(center_x - f32::from(knob_size) * 0.5),
                        px(center_y - f32::from(knob_size) * 0.5),
                    ),
                    size(knob_size, knob_size),
                ),
                corner_radii: Corners::all(knob_size * 0.5),
                background: rgb(pal.accent).into(),
                border_widths: Edges::all(px(1.5)),
                border_color: rgba_f32(pal.background, 0.55).into(),
                border_style: BorderStyle::Solid,
            });

            if duration_ms == 0 {
                return;
            }

            let ratio_for_x = move |x: Pixels| -> f32 {
                let w = f32::from(bounds.size.width).max(1.0);
                ((f32::from(x) - f32::from(bounds.origin.x)) / w).clamp(0.0, 1.0)
            };

            let scrub_drag = scrub.clone();
            let drag_hitbox = hitbox.clone();
            let seek_drag = on_seek.clone();
            let view = window.current_view();
            window.on_mouse_event(move |event: &TouchDragEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble {
                    return;
                }
                match event.phase {
                    TouchPhase::Started
                        if drag_hitbox.is_hovered(window)
                            && bounds.contains(&event.start_position) =>
                    {
                        window.prevent_default();
                        cx.stop_propagation();
                        let ratio = ratio_for_x(event.position.x);
                        {
                            let mut st = scrub_drag.borrow_mut();
                            st.dragging = true;
                            st.preview_ratio = Some(ratio);
                            st.pending_seek = None;
                        }
                        crate::media::haptic(0);
                        cx.notify(view);
                    }
                    TouchPhase::Moved if scrub_drag.borrow().dragging => {
                        let ratio = ratio_for_x(event.position.x);
                        let moved = {
                            let mut st = scrub_drag.borrow_mut();
                            let moved = st
                                .preview_ratio
                                .is_none_or(|prior| (prior - ratio).abs() >= 0.001);
                            if moved {
                                st.preview_ratio = Some(ratio);
                            }
                            moved
                        };
                        if moved {
                            cx.notify(view);
                        }
                    }
                    TouchPhase::Ended if scrub_drag.borrow().dragging => {
                        let ratio = ratio_for_x(event.position.x);
                        let target_ms = (ratio * duration_ms as f32).round() as u64;
                        scrub_drag.borrow_mut().seek_to(target_ms);
                        seek_drag(target_ms, window, cx);
                        cx.notify(view);
                    }
                    TouchPhase::Cancelled if scrub_drag.borrow().dragging => {
                        let mut st = scrub_drag.borrow_mut();
                        st.dragging = false;
                        st.preview_ratio = None;
                        cx.notify(view);
                    }
                    _ => {}
                }
            });

            let scrub_click = scrub;
            let seek_click = on_seek;
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble
                    && hitbox.is_hovered(window)
                    && bounds.contains(&event.position)
                    && !scrub_click.borrow().dragging
                {
                    let ratio = ratio_for_x(event.position.x);
                    let target_ms = (ratio * duration_ms as f32).round() as u64;
                    scrub_click.borrow_mut().seek_to(target_ms);
                    crate::media::haptic(0);
                    seek_click(target_ms, window, cx);
                }
            });
        },
    )
}
