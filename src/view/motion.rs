use gpui::{
    AnyElement, App, Bounds, Corners, Div, Element, ElementId, GlobalElementId, Hsla,
    InspectorElementId, InteractiveElement, IntoElement, LayoutId, ParentElement, Pixels, Point,
    Stateful, Styled, Window, point, prelude::FluentBuilder, px,
};
use std::{
    cell::Cell,
    collections::HashMap,
    ops::Range,
    rc::Rc,
    time::{Duration, Instant},
};

pub(super) fn ease_out(t: f32) -> f32 {
    1. - (1. - t).powi(3)
}

pub(super) const TILE_REFLOW_DURATION: Duration = Duration::from_millis(260);

/// Animate a reordered tile from its last displayed position into its new slot.
pub(super) fn snap_tile(
    id: impl Into<ElementId>,
    started: Option<Instant>,
    content: impl IntoElement,
) -> AnyElement {
    SettlingTile {
        id: id.into(),
        started,
        content: content.into_any_element(),
    }
    .into_any_element()
}

struct SettlingTile {
    id: ElementId,
    started: Option<Instant>,
    content: AnyElement,
}

struct TilePosition {
    started: Option<Instant>,
    origin: Point<Pixels>,
    from: Point<Pixels>,
}

impl IntoElement for SettlingTile {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for SettlingTile {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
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
        (self.content.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let started = self.started.filter(|_| window.interactive_style_animations_enabled());
        let started = started.filter(|start| start.elapsed() < TILE_REFLOW_DURATION);
        let remaining = started.map_or(0., |start| {
            let t = (start.elapsed().as_secs_f32() / TILE_REFLOW_DURATION.as_secs_f32()).min(1.);
            (1. - t).powi(2) * (1. - 1.5 * t)
        });
        let offset = window.with_element_state(id.expect("tile has a stable ID"), |previous, _| {
            let from = previous.map_or(Point::default(), |previous: TilePosition| {
                if previous.started == started {
                    previous.from
                } else {
                    previous.origin - bounds.origin
                }
            });
            let offset = from * remaining;
            (offset, TilePosition { started, origin: bounds.origin + offset, from })
        });
        let mut displayed = bounds;
        displayed.origin += offset;
        if started.is_some() && (bounds.intersects(&window.content_mask().bounds)
            || displayed.intersects(&window.content_mask().bounds))
        {
            window.request_animation_frame();
        }
        window.with_element_offset(offset, |window| self.content.prepaint(window, cx));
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
        self.content.paint(window, cx);
    }
}

/// A short transition that can change direction from its current value.
pub(crate) struct Tween {
    from: f32,
    target: f32,
    started: Instant,
    duration: f32,
}

impl Default for Tween {
    fn default() -> Self {
        Self::new(0.)
    }
}

impl Tween {
    pub(super) fn new(value: f32) -> Self {
        Self {
            from: value,
            target: value,
            started: Instant::now(),
            duration: 0.,
        }
    }

    fn sample(&self) -> f32 {
        if self.from == self.target {
            return self.target;
        }
        let t = (self.started.elapsed().as_secs_f32() / self.duration).min(1.);
        if t >= 1. {
            return self.target;
        }
        self.from + (self.target - self.from) * ease_out(t)
    }

    pub(super) fn update(&mut self, target: f32, duration: f32, immediate: bool) -> f32 {
        if immediate {
            self.from = target;
            self.target = target;
            return target;
        }
        let value = self.sample();
        if target != self.target {
            self.from = value;
            self.target = target;
            self.started = Instant::now();
            self.duration = duration;
        }
        value
    }
}

pub(crate) struct WheelMotion {
    tween: Tween,
    shown: Pixels,
}

impl WheelMotion {
    pub(super) fn retarget(
        previous: Option<Self>,
        shown: Pixels,
        limit: Pixels,
        delta: Pixels,
    ) -> Option<Self> {
        let current = f32::from(shown);
        let delta = f32::from(delta);
        let base = previous
            .filter(|motion| {
                motion.shown == shown
                    && (motion.tween.target - current) * delta > 0.
            })
            .map_or(current, |motion| motion.tween.target);
        let target = (base + delta).clamp(-f32::from(limit), 0.);
        if target == current {
            return None;
        }
        let mut tween = Tween::new(current);
        tween.update(target, 0.105, false);
        Some(Self { tween, shown })
    }

    pub(super) fn advance(&mut self, scroll: &gpui::ScrollHandle) -> bool {
        let mut offset = scroll.offset();
        if offset.y != self.shown {
            return false;
        }
        let min = -scroll.max_offset().height;
        self.shown = px(self.tween.sample()).clamp(min, px(0.));
        offset.y = self.shown;
        scroll.set_offset(offset);
        self.shown != px(self.tween.target).clamp(min, px(0.))
    }
}

pub(super) struct RowGeometry {
    pub height: Pixels,
    pub gap: Pixels,
    pub duration: f32,
}

/// Fixed-height rows that retain their positions and contents while a list changes.
pub(super) struct RowReflow<T> {
    height: Option<Tween>,
    rows: HashMap<u64, ReflowRow<T>>,
    arrival: Option<(usize, Pixels)>,
}

impl<T> Default for RowReflow<T> {
    fn default() -> Self {
        Self {
            height: None,
            rows: HashMap::new(),
            arrival: None,
        }
    }
}

struct ReflowRow<T> {
    content: T,
    index: usize,
    active: bool,
    position: Tween,
    opacity: Tween,
}

pub(super) struct ReflowLayout<T> {
    height: Pixels,
    rows: Vec<PlacedRow<T>>,
}

struct PlacedRow<T> {
    key: u64,
    content: T,
    index: usize,
    top: Pixels,
    opacity: f32,
    active: bool,
    lifted: bool,
}

pub(super) struct RowArrangement<'a> {
    pub count: usize,
    pub position: &'a dyn Fn(usize) -> (Pixels, bool),
}

impl<T: Clone> RowReflow<T> {
    pub fn update(
        &mut self,
        items: impl ExactSizeIterator<Item = (u64, T)>,
        geometry: &RowGeometry,
        visible: Option<Range<Pixels>>,
        reduced: bool,
        window: &Window,
    ) -> ReflowLayout<T> {
        self.arrange(items, geometry, visible, reduced, window, None)
    }

    pub(super) fn row_top(&self, index: usize) -> Option<Pixels> {
        self.rows
            .values()
            .find(|row| row.active && row.index == index)
            .map(|row| px(row.position.sample()))
    }

    pub(super) fn arrive_at(&mut self, index: usize, top: Pixels) {
        self.arrival = Some((index, top));
    }

    pub(super) fn arrange(
        &mut self,
        items: impl ExactSizeIterator<Item = (u64, T)>,
        geometry: &RowGeometry,
        visible: Option<Range<Pixels>>,
        reduced: bool,
        window: &Window,
        arrangement: Option<RowArrangement<'_>>,
    ) -> ReflowLayout<T> {
        let stride = geometry.height + geometry.gap;
        let count = arrangement
            .as_ref()
            .map_or_else(|| items.len(), |layout| layout.count);
        let extent = f32::from((stride * count - geometry.gap).max(px(0.)));
        let mounted = self.height.is_some();
        let height = self
            .height
            .get_or_insert_with(|| Tween::new(extent))
            .update(extent, geometry.duration, reduced);
        for row in self.rows.values_mut() {
            row.active = false;
        }
        let arrival = self.arrival.take();
        for (index, (key, content)) in items.enumerate() {
            if let Some(row) = self.rows.get_mut(&key) {
                row.content = content;
                row.index = index;
                row.active = true;
            } else {
                let top = arrival
                    .filter(|(row, _)| *row == index)
                    .map_or(stride * index, |(_, top)| top);
                self.rows.insert(
                    key,
                    ReflowRow {
                        content,
                        index,
                        active: true,
                        position: Tween::new(f32::from(top)),
                        opacity: Tween::new(f32::from(!mounted)),
                    },
                );
            }
        }
        let mut moving = height != extent;
        let mut rows = Vec::new();
        self.rows.retain(|&key, row| {
            let target_opacity = f32::from(row.active);
            let opacity = row
                .opacity
                .update(target_opacity, geometry.duration, reduced);
            if !row.active && opacity == 0. {
                return false;
            }
            let (position, lifted) = arrangement
                .as_ref()
                .filter(|_| row.active)
                .map_or((stride * row.index, false), |layout| {
                    (layout.position)(row.index)
                });
            let target_top = f32::from(position);
            let top = row
                .position
                .update(target_top, geometry.duration, reduced || lifted);
            moving |= top != target_top || opacity != target_opacity;
            let top = px(top);
            if lifted
                || visible
                    .as_ref()
                    .is_none_or(|range| top < range.end && top + geometry.height > range.start)
            {
                rows.push(PlacedRow {
                    key,
                    content: row.content.clone(),
                    index: row.index,
                    top,
                    opacity,
                    active: row.active,
                    lifted,
                });
            }
            true
        });
        if moving {
            window.request_animation_frame();
        }
        rows.sort_by_key(|row| (row.active, row.index, row.key));
        ReflowLayout {
            height: px(height),
            rows,
        }
    }
}

impl<T> ReflowLayout<T> {
    pub fn extent(&self) -> Pixels {
        self.height
    }

    pub fn render(self, mut contents: impl FnMut(u64, usize, T) -> AnyElement) -> Div {
        let has_lifted_row = self.rows.iter().any(|row| row.lifted);
        gpui::div()
            .relative()
            .w_full()
            .h(self.height)
            .flex_shrink_0()
            .when(!has_lifted_row, |el| el.overflow_hidden())
            .children(self.rows.into_iter().map(|row| {
                let element = gpui::div()
                    .id(("reflow-row", row.key))
                    .absolute()
                    .top(row.top)
                    .left_0()
                    .right_0()
                    .opacity(row.opacity)
                    .child(pointer_events(
                        contents(row.key, row.index, row.content),
                        row.active && row.opacity > 0. && !row.lifted,
                    ));
                if row.lifted {
                    gpui::deferred(element).into_any_element()
                } else {
                    element.into_any_element()
                }
            }))
    }
}

#[derive(Default)]
pub(crate) struct Reveal {
    value: Option<Tween>,
    shown: f32,
}

impl Reveal {
    pub(super) fn progress(&self) -> f32 {
        self.shown
    }

    pub(super) fn update(&mut self, open: bool, reduced: bool, window: &Window) -> Option<f32> {
        if reduced {
            self.value = None;
            self.shown = f32::from(open);
            return open.then_some(1.);
        }
        if !open && self.value.is_none() && self.shown == 0. {
            return None;
        }
        let target = if open { 1. } else { 0. };
        let tween = self.value.get_or_insert_with(|| Tween::new(self.shown));
        let value = tween.update(target, if open { 0.18 } else { 0.13 }, false);
        self.shown = value;
        if value != target {
            window.request_animation_frame();
        } else if !open {
            self.value = None;
            return None;
        }
        Some(value)
    }
}

/// Reveal an inline section while reserving only its visible height.
#[derive(Default)]
pub(crate) struct MeasuredReveal {
    reveal: Reveal,
    height: Rc<Cell<Pixels>>,
}

impl MeasuredReveal {
    pub(super) fn update(&mut self, open: bool, reduced: bool, window: &Window) -> Option<f32> {
        self.reveal.update(open, reduced, window)
    }

    pub(super) fn render(
        &self,
        id: impl Into<ElementId>,
        content: impl IntoElement,
        amount: f32,
        interactive: bool,
        reduced: bool,
    ) -> AnyElement {
        if reduced {
            return content.into_any_element();
        }
        let height = self.height.clone();
        gpui::div()
            .relative()
            .h(height.get() * amount)
            .flex_shrink_0()
            .overflow_hidden()
            .on_children_prepainted(move |bounds, window, _| {
                if let Some(bounds) = bounds.first()
                    && height.replace(bounds.size.height) != bounds.size.height
                {
                    window.request_animation_frame();
                }
            })
            .id(id)
            .child(
                gpui::div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .opacity(amount)
                    .child(pointer_events(content, interactive)),
            )
            .into_any_element()
    }
}

#[derive(Default)]
pub(crate) struct PopupHeight {
    content_height: Rc<Cell<Pixels>>,
    shown: Tween,
}

pub(super) enum PopupSize {
    Natural,
    Animated(Pixels),
}

impl PopupHeight {
    pub(super) fn update(&mut self, open: bool, reduced: bool, window: &Window) -> Option<PopupSize> {
        if reduced {
            self.content_height.set(px(0.));
            self.shown.update(0., 0., true);
            return open.then_some(PopupSize::Natural);
        }
        let target = if open { self.content_height.get() } else { px(0.) };
        let height = px(self.shown.update(f32::from(target), if open { 0.18 } else { 0.13 }, false));
        if height != target {
            window.request_animation_frame();
        }
        if !open && height == px(0.) {
            self.content_height.set(px(0.));
            return None;
        }
        Some(PopupSize::Animated(height))
    }

    pub(super) fn frame(&self, popup: Stateful<Div>, body: Div, size: PopupSize) -> Stateful<Div> {
        let PopupSize::Animated(height) = size else {
            return popup.child(body);
        };
        let measured = self.content_height.clone();
        popup
            .h(height + px(2.))
            .opacity(f32::from(height > px(0.)))
            .child(
                body.absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .min_h(height)
                    .on_children_prepainted(move |children, window, _| {
                        // Ignore free space above the footer when it is pinned to the closing edge.
                        let natural_height = children
                            .iter()
                            .fold(px(0.), |total, child| total + child.size.height);
                        // Snapped child edges can differ by a pixel as the footer moves.
                        let one_pixel = px(1.) / window.scale_factor();
                        if (measured.get() - natural_height).abs() > one_pixel {
                            measured.set(natural_height);
                            window.request_animation_frame();
                        }
                    }),
            )
    }
}

pub(super) const SECTION_DURATION: Duration = Duration::from_millis(180);
const SECTION_STAGGER: Duration = Duration::from_millis(18);
pub(super) const SEQUENCE_DURATION: Duration =
    SECTION_DURATION.saturating_add(SECTION_STAGGER.saturating_mul(4));

pub(super) fn active_reveal(
    started: &mut Option<Instant>,
    duration: Duration,
    reduced: bool,
) -> Option<Instant> {
    *started = started.filter(|start| !reduced && start.elapsed() < duration);
    *started
}

const NAVIGATION_DURATION: Duration = Duration::from_millis(150);

#[derive(Clone, Default)]
pub(crate) struct NavigationMotion(Option<Rc<Cell<Option<Instant>>>>);

impl NavigationMotion {
    pub(crate) fn begin(&mut self, enabled: bool) {
        self.0 = enabled.then(Rc::default);
    }

    pub(super) fn render(&self, content: impl IntoElement, reduced: bool) -> AnyElement {
        let Some(started) = self.0.as_ref().filter(|started| {
            !reduced && started.get().is_none_or(|at| at.elapsed() < NAVIGATION_DURATION)
        }) else {
            return content.into_any_element();
        };
        SectionReveal {
            mode: RevealMode::Navigation(started.clone()),
            content: content.into_any_element(),
        }
        .into_any_element()
    }
}

/// Reveal a new section in its final layout, keeping text and controls anchored.
pub(super) fn reveal(
    key: impl Into<ElementId>,
    content: impl IntoElement + 'static,
    reduced: bool,
) -> AnyElement {
    if reduced {
        return content.into_any_element();
    }
    SectionReveal {
        mode: RevealMode::Section {
            key: Some(key.into()),
            started: None,
            delay: Duration::ZERO,
        },
        content: content.into_any_element(),
    }
    .into_any_element()
}

pub(super) fn reveal_at(
    started: Option<Instant>,
    content: impl IntoElement + 'static,
) -> AnyElement {
    let Some(started) = started else {
        return content.into_any_element();
    };
    SectionReveal {
        mode: RevealMode::Section {
            key: None,
            started: Some(started),
            delay: Duration::ZERO,
        },
        content: content.into_any_element(),
    }
    .into_any_element()
}

pub(super) struct SectionSequence {
    started: Option<Instant>,
    index: u32,
}

impl SectionSequence {
    pub(super) fn new(started: Option<Instant>) -> Self {
        Self { started, index: 0 }
    }

    pub(super) fn next(&mut self, content: impl IntoElement + 'static) -> AnyElement {
        let delay = SECTION_STAGGER * self.index.min(4);
        self.index += 1;
        let Some(started) = self.started else {
            return content.into_any_element();
        };
        SectionReveal {
            mode: RevealMode::Section {
                key: None,
                started: Some(started),
                delay,
            },
            content: content.into_any_element(),
        }
        .into_any_element()
    }
}

pub(super) fn panel_fade(content: impl IntoElement, amount: f32) -> AnyElement {
    if amount >= 1. {
        return content.into_any_element();
    }
    SectionReveal {
        mode: RevealMode::Panel { amount },
        content: content.into_any_element(),
    }
    .into_any_element()
}

enum RevealMode {
    Navigation(Rc<Cell<Option<Instant>>>),
    Section {
        key: Option<ElementId>,
        started: Option<Instant>,
        delay: Duration,
    },
    Panel {
        amount: f32,
    },
}

struct SectionReveal {
    mode: RevealMode,
    content: AnyElement,
}

impl IntoElement for SectionReveal {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for SectionReveal {
    type RequestLayoutState = Option<Instant>;
    type PrepaintState = Option<f32>;

    fn id(&self) -> Option<ElementId> {
        match &self.mode {
            RevealMode::Section { key, .. } => key.clone(),
            RevealMode::Navigation(_) | RevealMode::Panel { .. } => None,
        }
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let started = if let Some(id) = id {
            Some(window.with_element_state(id, |previous, _| {
                let started = previous.unwrap_or_else(Instant::now);
                (started, started)
            }))
        } else if let RevealMode::Section { started, .. } = self.mode {
            started
        } else {
            None
        };
        (self.content.request_layout(window, cx), started)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        started: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        if let RevealMode::Navigation(first_frame) = &self.mode {
            let progress = first_frame.get().map_or(0., |started| {
                (started.elapsed().as_secs_f32() / NAVIGATION_DURATION.as_secs_f32()).min(1.)
            });
            let remaining = (1. - progress).powi(2);
            if progress < 1. {
                window.request_animation_frame();
            }
            let offset = point(px(0.), super::px(5.) * remaining);
            window.with_element_offset(offset, |window| self.content.prepaint(window, cx));
            return Some(1. - 0.24 * remaining);
        }
        let opacity = if let RevealMode::Panel { amount } = self.mode {
            Some(amount)
        } else if let (RevealMode::Section { delay, .. }, Some(started)) = (&self.mode, *started)
            && window.interactive_style_animations_enabled()
            && started.elapsed().saturating_sub(*delay) < SECTION_DURATION
            && bounds.intersects(&window.content_mask().bounds)
        {
            window.request_animation_frame();
            let elapsed = started
                .elapsed()
                .saturating_sub(*delay)
                .min(SECTION_DURATION);
            let eased = ease_out(elapsed.as_secs_f32() / SECTION_DURATION.as_secs_f32());
            Some(0.78 + 0.22 * eased)
        } else {
            None
        };
        self.content.prepaint(window, cx);
        opacity
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        opacity: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_element_opacity(*opacity, |window| {
            self.content.paint(window, cx);
        });
        // Reserve the full duration after preparing and painting the first frame.
        if let RevealMode::Navigation(first_frame) = &self.mode
            && first_frame.get().is_none()
        {
            first_frame.set(Some(Instant::now()));
        }
    }
}

/// Move a small accent marker between the measured tab positions.
pub(super) fn tab_rail(row: Div, key: &'static str, selected: usize, color: Hsla) -> Div {
    let target = Rc::new(Cell::new(None));
    let measured = target.clone();
    row.relative()
        .on_children_prepainted(move |children, _, _| measured.set(children.get(selected).copied()))
        .child(TabMarker { key, target, color })
}

struct TabMarker {
    key: &'static str,
    target: Rc<Cell<Option<Bounds<Pixels>>>>,
    color: Hsla,
}

impl IntoElement for TabMarker {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for TabMarker {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.key.into())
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
    ) -> (LayoutId, AnyElement) {
        let mut overlay = gpui::div().absolute().inset_0().into_any_element();
        (overlay.request_layout(window, cx), overlay)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        overlay: &mut AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) {
        overlay.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        overlay: &mut AnyElement,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        overlay.paint(window, cx);
        let Some(target) = self.target.get() else {
            return;
        };
        let width = (target.size.width * 0.34).clamp(px(10.), px(30.));
        let origin =
            point(target.center().x - width * 0.5, target.bottom() - px(0.5)) - bounds.origin;
        let target = [f32::from(origin.x), f32::from(origin.y), f32::from(width)];
        window.with_element_state(id.expect("tab marker has a stable ID"), |state, window| {
            let mut tweens: [Tween; 3] = state.unwrap_or_else(|| target.map(Tween::new));
            let immediate = !window.interactive_style_animations_enabled();
            let shown = std::array::from_fn(|i| tweens[i].update(target[i], 0.19, immediate));
            if shown != target {
                window.request_animation_frame();
            }
            let [x, y, width] = shown;
            window.paint_quad(gpui::quad(
                Bounds::new(
                    bounds.origin + point(px(x), px(y)),
                    gpui::size(px(width), px(2.)),
                ),
                Corners::all(px(1.)),
                self.color,
                gpui::Edges::all(px(0.)),
                gpui::transparent_black(),
                Default::default(),
            ));
            ((), tweens)
        });
    }
}

pub(super) fn pointer_events(content: impl IntoElement, enabled: bool) -> AnyElement {
    if enabled {
        content.into_any_element()
    } else {
        NoPointerEvents(content.into_any_element()).into_any_element()
    }
}

pub(super) fn animate_value(
    id: impl Into<ElementId>,
    target: f32,
    immediate: bool,
    render: impl FnOnce(f32) -> AnyElement + 'static,
) -> impl IntoElement {
    animate_values(id, [target], VALUE_DURATION, immediate, move |[value]| render(value))
}

pub(super) const VALUE_DURATION: f32 = 0.16;

pub(super) fn animate_values<const N: usize>(
    id: impl Into<ElementId>,
    targets: [f32; N],
    duration: f32,
    immediate: bool,
    render: impl FnOnce([f32; N]) -> AnyElement + 'static,
) -> impl IntoElement {
    AnimatedValues {
        id: id.into(),
        targets,
        duration,
        immediate,
        render: Some(Box::new(render)),
    }
}

struct AnimatedValues<const N: usize> {
    id: ElementId,
    targets: [f32; N],
    duration: f32,
    immediate: bool,
    render: Option<Box<dyn FnOnce([f32; N]) -> AnyElement>>,
}

impl<const N: usize> IntoElement for AnimatedValues<N> {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl<const N: usize> Element for AnimatedValues<N> {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, AnyElement) {
        window.with_element_state(id.expect("animation has an element ID"), |state, window| {
            let mut tweens: [Tween; N] = state.unwrap_or_else(|| self.targets.map(Tween::new));
            let immediate = self.immediate || !window.interactive_style_animations_enabled();
            let values =
                std::array::from_fn(|i| tweens[i].update(self.targets[i], self.duration, immediate));
            if values != self.targets {
                window.request_animation_frame();
            }
            let mut content = self.render.take().expect("element is laid out once")(values);
            ((content.request_layout(window, cx), content), tweens)
        })
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        content: &mut AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) {
        content.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        content: &mut AnyElement,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        content.paint(window, cx);
    }
}

struct NoPointerEvents(AnyElement);

impl IntoElement for NoPointerEvents {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for NoPointerEvents {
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
        (self.0.request_layout(window, cx), ())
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
        window.without_pointer_events(|window| self.0.prepaint(window, cx));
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
        window.without_pointer_events(|window| self.0.paint(window, cx));
    }
}
