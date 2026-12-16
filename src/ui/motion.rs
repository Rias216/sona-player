use gpui::{
    AnyElement, App, Bounds, ContentMask, Corners, Div, Element, ElementId, GlobalElementId, Hsla,
    InspectorElementId, InteractiveElement, IntoElement, LayoutId, PaintSnapshot, ParentElement,
    Pixels, Point, ScrollHandle, Size, Stateful, Styled, Window, canvas, point,
    prelude::FluentBuilder, px,
};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    hash::Hash,
    ops::Range,
    rc::Rc,
    time::{Duration, Instant},
};

pub(super) fn ease_out(t: f32) -> f32 {
    1. - (1. - t).powi(3)
}

pub(super) struct DragPointer {
    start: Point<Pixels>,
    pub position: Point<Pixels>,
    pub active: bool,
    last_frame: Instant,
}

impl DragPointer {
    pub fn new(position: Point<Pixels>) -> Self {
        Self {
            start: position,
            position,
            active: false,
            last_frame: Instant::now(),
        }
    }

    pub fn move_to(&mut self, position: Point<Pixels>) {
        self.position = position;
        self.active |= (position - self.start).magnitude() >= f64::from(px(5.));
    }

    pub fn scroll_at_edge(&mut self, scroll: &ScrollHandle, window: &Window) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32().min(0.05);
        self.last_frame = now;
        let bounds = scroll.bounds();
        if self.position.x >= bounds.left() && self.position.x <= bounds.right() {
            let edge = super::px(48.);
            let up = (1. - (self.position.y - bounds.top()) / edge).clamp(0., 1.);
            let down = (1. - (bounds.bottom() - self.position.y) / edge).clamp(0., 1.);
            let mut offset = scroll.offset();
            let next = (offset.y + super::px(620.) * ((up - down) * dt))
                .clamp(-scroll.max_offset().height, px(0.));
            if next != offset.y {
                offset.y = next;
                scroll.set_offset(offset);
                window.request_animation_frame();
            }
        }
    }
}

pub(super) const REORDER_DURATION: f32 = 0.24;
pub(super) const TILE_REFLOW_DURATION: Duration = Duration::from_millis(260);

type ReorderSlots<K> = Rc<RefCell<HashMap<K, (Bounds<Pixels>, Point<Pixels>)>>>;

#[derive(Clone, Copy)]
pub(super) enum ReorderAnchor {
    Row,
    Horizontal,
    Pointer,
}

/// Reorder items with measured sizes while keeping the saved order until release.
pub(crate) struct ReorderList<K> {
    order: Vec<K>,
    slots: ReorderSlots<K>,
    drag: Option<TileDrag<K>>,
    landing: Option<(K, CardLanding)>,
    cancelled_press: bool,
}

impl<K> ReorderList<K> {
    pub(super) fn is_animating(&self) -> bool {
        self.drag.is_some() || self.landing.is_some()
    }
}

impl<K> Default for ReorderList<K> {
    fn default() -> Self {
        Self {
            order: Vec::new(),
            slots: Rc::default(),
            drag: None,
            landing: None,
            cancelled_press: false,
        }
    }
}

struct TileDrag<K> {
    pointer: DragPointer,
    slots: Vec<Bounds<Pixels>>,
    order: Vec<K>,
    source: usize,
    grab_offset: Point<Pixels>,
    horizontal: bool,
    anchor: ReorderAnchor,
    card: Option<Rc<RefCell<CardLift>>>,
    viewport: (Size<Pixels>, Size<Pixels>),
}

fn scroll_origin(scroll: &ScrollHandle) -> Point<Pixels> {
    scroll.bounds().origin + scroll.offset()
}

impl<K> TileDrag<K> {
    fn move_to(&mut self, position: Point<Pixels>) {
        let position = if matches!(self.anchor, ReorderAnchor::Horizontal) {
            point(position.x, self.pointer.start.y)
        } else {
            position
        };
        self.pointer.move_to(position);
    }

    fn viewport_matches(&self, scroll: &ScrollHandle, window: &Window) -> bool {
        self.viewport == (window.viewport_size(), scroll.bounds().size)
    }

    fn origin(&self, scroll: &ScrollHandle) -> Point<Pixels> {
        let bounds = scroll.bounds();
        let source = self.slots[self.source];
        let size = source.size;
        let position = self.pointer.position - self.grab_offset;
        let y = if matches!(self.anchor, ReorderAnchor::Horizontal) {
            source.top() + scroll_origin(scroll).y
        } else if size.height > bounds.size.height {
            position.y
        } else {
            position
                .y
                .clamp(bounds.top(), bounds.bottom() - size.height)
        };
        let x = if self.horizontal {
            position.x.clamp(
                bounds.left(),
                (bounds.right() - size.width).max(bounds.left()),
            )
        } else {
            source.left() + scroll_origin(scroll).x
        };
        point(x, y)
    }

    fn target(&self, scroll: &ScrollHandle) -> usize {
        let source = self.slots[self.source];
        let position = self.pointer.position - scroll_origin(scroll);
        let target = match self.anchor {
            ReorderAnchor::Row | ReorderAnchor::Horizontal => {
                position - self.grab_offset
                    + point(source.size.width * 0.5, source.size.height * 0.5)
            }
            ReorderAnchor::Pointer => position,
        };
        // Use the original slots so the target doesn't shift as neighbors make room.
        let distance = |value: Pixels, start: Pixels, end: Pixels| {
            (start - value).max(value - end).max(px(0.))
        };
        self.slots
            .iter()
            .enumerate()
            .filter(|(_, slot)| {
                !matches!(self.anchor, ReorderAnchor::Horizontal) || slot.top() == source.top()
            })
            .min_by_key(|(_, slot)| {
                (
                    distance(target.y, slot.top(), slot.bottom()),
                    if self.horizontal {
                        distance(target.x, slot.left(), slot.right())
                    } else {
                        px(0.)
                    },
                )
            })
            .map_or(self.source, |(index, _)| index)
    }
}

impl<K: Copy + Eq + Hash> ReorderList<K> {
    pub(super) fn item_bounds(&self, item: K, scroll: &ScrollHandle) -> Option<Bounds<Pixels>> {
        let slots = self.slots.borrow();
        let (bounds, shown) = slots.get(&item)?;
        Some(Bounds::new(*shown + scroll_origin(scroll), bounds.size))
    }

    pub(super) fn start(
        &mut self,
        item: K,
        position: Point<Pixels>,
        scroll: &ScrollHandle,
        anchor: ReorderAnchor,
        window: &Window,
    ) {
        self.cancelled_press = false;
        let Some(source) = self.order.iter().position(|key| *key == item) else {
            return;
        };
        let measured = self.slots.borrow();
        let Some(slots) = self
            .order
            .iter()
            .map(|key| measured.get(key).map(|(bounds, _)| *bounds))
            .collect::<Option<Vec<_>>>()
        else {
            return;
        };
        let horizontal = matches!(anchor, ReorderAnchor::Horizontal)
            || slots.windows(2).any(|pair| pair[0].top() == pair[1].top());
        let grab_offset = position - (measured[&item].1 + scroll_origin(scroll));
        let card = matches!(anchor, ReorderAnchor::Pointer).then(|| {
            Rc::new(RefCell::new(CardLift {
                grab_offset,
                capture: None,
            }))
        });
        if self.landing.as_ref().is_some_and(|(key, _)| *key == item) {
            self.landing = None;
        }
        self.drag = Some(TileDrag {
            pointer: DragPointer::new(position),
            slots,
            order: self.order.clone(),
            source,
            grab_offset,
            horizontal,
            anchor,
            card,
            viewport: (window.viewport_size(), scroll.bounds().size),
        });
    }

    pub(super) fn move_pointer(&mut self, event: &gpui::MouseMoveEvent) -> Option<bool> {
        let drag = self.drag.as_mut()?;
        if !event.dragging() {
            self.cancel();
            return Some(true);
        }
        drag.move_to(event.position);
        Some(drag.pointer.active)
    }

    pub(super) fn suppress_click(&self) -> bool {
        self.cancelled_press || self.drag.as_ref().is_some_and(|drag| drag.pointer.active)
    }

    pub(super) fn has_press(&self) -> bool {
        self.drag.is_some()
    }

    pub(crate) fn cancel(&mut self) -> bool {
        let Some(drag) = self.drag.take() else {
            return false;
        };
        self.land_card(&drag);
        self.cancelled_press = true;
        true
    }

    pub(super) fn finish(
        &mut self,
        position: Point<Pixels>,
        scroll: &ScrollHandle,
        window: &Window,
    ) -> (bool, Option<(K, K)>) {
        self.cancelled_press = false;
        let Some(mut drag) = self.drag.take().filter(|drag| drag.pointer.active) else {
            return (false, None);
        };
        self.land_card(&drag);
        if !scroll.bounds().contains(&position) || !drag.viewport_matches(scroll, window) {
            return (true, None);
        }
        drag.move_to(position);
        let target = drag.target(scroll);
        (
            true,
            (target != drag.source).then(|| (drag.order[drag.source], drag.order[target])),
        )
    }

    fn land_card(&mut self, drag: &TileDrag<K>) {
        let Some(card) = &drag.card else {
            return;
        };
        let lift = card.borrow();
        if let Some(capture) = &lift.capture {
            self.landing = Some((
                drag.order[drag.source],
                CardLanding {
                    card: card.clone(),
                    from: capture.shown,
                    motion: CardMotion::new(),
                },
            ));
        }
    }

    pub(super) fn layout(
        &mut self,
        order: Vec<K>,
        scroll: &ScrollHandle,
        reduced: bool,
        window: &Window,
    ) -> ReorderLayout<K> {
        if self
            .drag
            .as_ref()
            .is_some_and(|drag| drag.order != order || !drag.viewport_matches(scroll, window))
        {
            self.cancel();
        }
        self.order.clone_from(&order);
        self.slots = Rc::default();
        let mut order = order;
        let reduced = reduced || !window.interactive_style_animations_enabled();
        let now = Instant::now();
        let landing = self.landing.as_mut().and_then(|(key, landing)| {
            let progress = landing.motion.advance(now, CARD_LAND, reduced);
            (progress < 1.).then(|| {
                window.request_animation_frame();
                (
                    *key,
                    CardTransition {
                        card: landing.card.clone(),
                        stage: CardStage::Land {
                            progress,
                            from: landing.from,
                        },
                    },
                )
            })
        });
        if landing.is_none() {
            self.landing = None;
        }
        let lifted =
            self.drag
                .as_mut()
                .filter(|drag| drag.pointer.active)
                .map(|drag| {
                    let card = drag.card.as_ref().map(|card| {
                        let stage = card.borrow_mut().capture.as_mut().map_or(
                            CardStage::Capture,
                            |capture| {
                                let progress = capture.motion.advance(now, CARD_PICKUP, reduced);
                                if progress < 1. {
                                    window.request_animation_frame();
                                }
                                CardStage::Drag {
                                    pointer: drag.pointer.position,
                                    progress,
                                }
                            },
                        );
                        CardTransition {
                            card: card.clone(),
                            stage,
                        }
                    });
                    // Record the card in its current slot before the grid makes room for it.
                    let target = if card.as_ref().is_some_and(CardTransition::is_capturing) {
                        drag.source
                    } else {
                        if !matches!(drag.anchor, ReorderAnchor::Horizontal) {
                            drag.pointer.scroll_at_edge(scroll, window);
                        }
                        drag.target(scroll)
                    };
                    let item = order.remove(drag.source);
                    order.insert(target, item);
                    let visual = card
                        .map_or_else(|| DragVisual::Lifted(drag.origin(scroll)), DragVisual::Card);
                    (item, visual)
                });
        ReorderLayout {
            order,
            lifted,
            landing,
            slots: self.slots.clone(),
            scroll: scroll.clone(),
            reduced,
        }
    }
}

pub(super) struct ReorderLayout<K> {
    pub order: Vec<K>,
    lifted: Option<(K, DragVisual)>,
    landing: Option<(K, CardTransition)>,
    slots: ReorderSlots<K>,
    scroll: ScrollHandle,
    reduced: bool,
}

enum DragVisual {
    Lifted(Point<Pixels>),
    Card(CardTransition),
}

impl<K: Copy + Eq + Hash + 'static> ReorderLayout<K> {
    pub fn is_lifted(&self, key: K) -> bool {
        self.lifted.as_ref().is_some_and(|(item, _)| *item == key)
    }

    pub fn dragging_card(&self) -> bool {
        matches!(&self.lifted, Some((_, DragVisual::Card(_))))
    }

    pub fn card(&self, key: K) -> Option<&CardTransition> {
        if let Some((item, DragVisual::Card(card))) = &self.lifted
            && *item == key
        {
            return Some(card);
        }
        self.landing
            .as_ref()
            .filter(|(item, _)| *item == key)
            .map(|(_, card)| card)
    }

    fn overlay(&self, content: impl IntoElement) -> AnyElement {
        gpui::deferred(NoPointerEvents {
            content: content.into_any_element(),
            clip: Some(self.scroll.clone()),
        })
        .into_any_element()
    }

    pub fn item(&self, id: impl Into<ElementId>, key: K, content: impl IntoElement) -> AnyElement {
        let lifted = match &self.lifted {
            Some((item, DragVisual::Lifted(origin))) if *item == key => Some(*origin),
            _ => None,
        };
        let content = if lifted.is_some() {
            self.overlay(content)
        } else {
            content.into_any_element()
        };
        ReorderTile {
            id: id.into(),
            key: Some(key),
            lifted,
            content,
            scroll: self.scroll.clone(),
            slots: self.slots.clone(),
            reduced: self.reduced,
        }
        .into_any_element()
    }

    pub fn fixed_item(&self, id: impl Into<ElementId>, content: impl IntoElement) -> AnyElement {
        ReorderTile {
            id: id.into(),
            key: None::<K>,
            lifted: None,
            content: content.into_any_element(),
            scroll: self.scroll.clone(),
            slots: self.slots.clone(),
            reduced: self.reduced,
        }
        .into_any_element()
    }
}

const CARD_PICKUP: Duration = Duration::from_millis(130);
const CARD_LAND: Duration = Duration::from_millis(215);

struct CardMotion {
    last_frame: Instant,
    elapsed: Duration,
}

impl CardMotion {
    fn new() -> Self {
        Self {
            last_frame: Instant::now(),
            elapsed: Duration::ZERO,
        }
    }

    fn advance(&mut self, now: Instant, duration: Duration, reduced: bool) -> f32 {
        // Keep a delayed frame from skipping the crossfade into the destination.
        let delta = now
            .saturating_duration_since(self.last_frame)
            .min(Duration::from_millis(34));
        self.last_frame = now;
        self.elapsed = if reduced {
            duration
        } else {
            (self.elapsed + delta).min(duration)
        };
        self.elapsed.as_secs_f32() / duration.as_secs_f32()
    }
}

fn smooth_step(value: f32) -> f32 {
    let value = value.clamp(0., 1.);
    value * value * (3. - 2. * value)
}

#[derive(Clone, Copy)]
struct CardPose {
    origin: Point<Pixels>,
    scale: f32,
    lift: f32,
}

impl CardPose {
    fn interpolate(self, to: Self, amount: f32) -> Self {
        Self {
            origin: self.origin + (to.origin - self.origin) * amount,
            scale: self.scale + (to.scale - self.scale) * amount,
            lift: self.lift + (to.lift - self.lift) * amount,
        }
    }
}

struct CapturedCard {
    snapshot: PaintSnapshot,
    bounds: Bounds<Pixels>,
    shown: CardPose,
    motion: CardMotion,
}

struct CardLift {
    grab_offset: Point<Pixels>,
    capture: Option<CapturedCard>,
}

struct CardLanding {
    card: Rc<RefCell<CardLift>>,
    from: CardPose,
    motion: CardMotion,
}

#[derive(Clone, Copy)]
enum CardStage {
    Capture,
    Drag {
        pointer: Point<Pixels>,
        progress: f32,
    },
    Land {
        progress: f32,
        from: CardPose,
    },
}

pub(super) struct CardTransition {
    card: Rc<RefCell<CardLift>>,
    stage: CardStage,
}

impl CardTransition {
    pub fn is_capturing(&self) -> bool {
        matches!(self.stage, CardStage::Capture)
    }

    pub fn card_opacity(&self) -> f32 {
        match self.stage {
            CardStage::Capture => 1.,
            CardStage::Drag { .. } => 0.,
            CardStage::Land { progress, .. } => smooth_step((progress - 0.53) / 0.36),
        }
    }

    pub fn gap_opacity(&self) -> f32 {
        match self.stage {
            CardStage::Capture => 0.,
            CardStage::Drag { progress, .. } => smooth_step(progress),
            CardStage::Land { progress, from } => from.lift * (1. - smooth_step(progress / 0.85)),
        }
    }

    pub fn capture(&self, content: impl IntoElement) -> AnyElement {
        CardCapture {
            card: self.card.clone(),
            content: content.into_any_element(),
        }
        .into_any_element()
    }

    pub fn overlay(&self, scroll: &ScrollHandle) -> AnyElement {
        let stage = self.stage;
        let card = self.card.clone();
        let scroll = scroll.clone();
        gpui::deferred(
            canvas(
                |_, _, _| (),
                move |slot, _, window, _| {
                    let mut lift = card.borrow_mut();
                    let grab_offset = lift.grab_offset;
                    let Some(capture) = lift.capture.as_mut() else {
                        return;
                    };
                    let viewport = scroll.bounds();
                    let source = capture.bounds;
                    if viewport.is_empty() || source.is_empty() || slot.is_empty() {
                        return;
                    }
                    let (pose, opacity) = match stage {
                        CardStage::Capture => return,
                        CardStage::Drag { pointer, progress } => {
                            let available = viewport.inset(super::px(10.));
                            if available.is_empty() {
                                return;
                            }
                            let max_width = (available.size.width * 0.55).min(super::px(440.));
                            let max_height = (available.size.height * 0.66).min(super::px(300.));
                            let scale = 0.82_f32
                                .min(max_width / source.size.width)
                                .min(max_height / source.size.height);
                            let size = source.size.map(|length| length * scale);
                            let position = pointer - grab_offset * scale;
                            let origin = point(
                                position.x.clamp(
                                    available.left(),
                                    (available.right() - size.width).max(available.left()),
                                ),
                                position.y.clamp(
                                    available.top(),
                                    (available.bottom() - size.height).max(available.top()),
                                ),
                            );
                            let from = CardPose {
                                origin: source.origin,
                                scale: 1.,
                                lift: 0.,
                            };
                            let to = CardPose {
                                origin,
                                scale,
                                lift: 1.,
                            };
                            (from.interpolate(to, smooth_step(progress)), 1.)
                        }
                        CardStage::Land { progress, from } => {
                            let scale = (slot.size.width / source.size.width)
                                .min(slot.size.height / source.size.height)
                                .min(1.);
                            let size = source.size.map(|length| length * scale);
                            let origin = slot.center() - point(size.width * 0.5, size.height * 0.5);
                            let to = CardPose {
                                origin,
                                scale,
                                lift: 0.,
                            };
                            let opacity = 1. - smooth_step((progress - 0.64) / 0.36);
                            (from.interpolate(to, smooth_step(progress / 0.88)), opacity)
                        }
                    };
                    capture.shown = pose;
                    let size = source.size.map(|length| length * pose.scale);
                    let bounds = Bounds::new(pose.origin, size);
                    window.with_content_mask(Some(ContentMask { bounds: viewport }), |window| {
                        let radius = Corners::all(super::px(11.) * pose.scale);
                        window.paint_shadows(
                            bounds,
                            radius,
                            &[gpui::BoxShadow {
                                color: Hsla::from(gpui::rgba(0x00000068))
                                    .opacity(pose.lift * opacity),
                                offset: point(px(0.), super::px(9.) * pose.lift),
                                blur_radius: super::px(26.),
                                spread_radius: px(0.),
                            }],
                        );
                        window.paint_snapshot(&capture.snapshot, pose.origin, pose.scale, opacity);
                    });
                },
            )
            .absolute()
            .inset_0(),
        )
        .into_any_element()
    }
}

struct CardCapture {
    card: Rc<RefCell<CardLift>>,
    content: AnyElement,
}

impl IntoElement for CardCapture {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for CardCapture {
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
        (self.content.request_layout(window, cx), ())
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
        window.without_pointer_events(|window| self.content.prepaint(window, cx));
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if bounds.is_empty() {
            return;
        }
        let snapshot = window.capture_paint(bounds, |window| {
            window.without_pointer_events(|window| self.content.paint(window, cx));
        });
        window.paint_snapshot(&snapshot, bounds.origin, 1., 1.);
        self.card.borrow_mut().capture = Some(CapturedCard {
            snapshot,
            bounds,
            shown: CardPose {
                origin: bounds.origin,
                scale: 1.,
                lift: 0.,
            },
            motion: CardMotion::new(),
        });
        window.request_animation_frame();
    }
}

struct ReorderTile<K> {
    id: ElementId,
    key: Option<K>,
    lifted: Option<Point<Pixels>>,
    content: AnyElement,
    scroll: ScrollHandle,
    slots: ReorderSlots<K>,
    reduced: bool,
}

struct TilePosition {
    x: Tween,
    y: Tween,
}

impl<K: Copy + Eq + Hash + 'static> IntoElement for ReorderTile<K> {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl<K: Copy + Eq + Hash + 'static> Element for ReorderTile<K> {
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
        let origin = scroll_origin(&self.scroll);
        let natural = bounds - origin;
        let target = self
            .lifted
            .map_or(natural.origin, |position| position - origin);
        let immediate =
            self.reduced || self.lifted.is_some() || !window.interactive_style_animations_enabled();
        let shown = window.with_element_state(id.expect("tile has a stable ID"), |state, _| {
            let mut state = state.unwrap_or_else(|| TilePosition {
                x: Tween::new(f32::from(target.x)),
                y: Tween::new(f32::from(target.y)),
            });
            let shown = point(
                px(state
                    .x
                    .update(f32::from(target.x), REORDER_DURATION, immediate)),
                px(state
                    .y
                    .update(f32::from(target.y), REORDER_DURATION, immediate)),
            );
            (shown, state)
        });
        if let Some(key) = self.key {
            self.slots.borrow_mut().insert(key, (natural, shown));
        }
        let offset = shown - natural.origin;
        let clip = window.content_mask().bounds;
        if shown != target && (bounds.intersects(&clip) || (bounds + offset).intersects(&clip)) {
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
        duration: f32,
    ) -> Option<Self> {
        let current = f32::from(shown);
        let delta = f32::from(delta);
        let base = previous
            .filter(|motion| motion.shown == shown && (motion.tween.target - current) * delta > 0.)
            .map_or(current, |motion| motion.tween.target);
        let target = (base + delta).clamp(-f32::from(limit), 0.);
        if target == current {
            return None;
        }
        let mut tween = Tween::new(current);
        tween.update(target, duration, false);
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
    settled: bool,
}

impl<T> Default for RowReflow<T> {
    fn default() -> Self {
        Self {
            height: None,
            rows: HashMap::new(),
            arrival: None,
            settled: false,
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

    /// Queue rows have fixed height and no gaps. Once all transitions finish,
    /// their positions are implicit and only the viewport needs materializing.
    pub(super) fn settled_rows(
        &self,
        items: &[T],
        keys: &[u64],
        height: Pixels,
        range: Range<usize>,
    ) -> Option<ReflowLayout<T>> {
        if !self.settled || self.arrival.is_some() {
            return None;
        }
        let rows = (range.start..range.end.min(items.len()))
            .map(|index| PlacedRow {
                key: keys[index],
                content: items[index].clone(),
                index,
                top: height * index,
                opacity: 1.,
                active: true,
                lifted: false,
            })
            .collect();
        Some(ReflowLayout {
            height: height * items.len(),
            rows,
        })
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
        self.settled = !moving && arrangement.is_none();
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
    pub(super) fn is_active(&self) -> bool {
        self.shown.sample() > 0. || self.content_height.get() > px(0.)
    }

    pub(super) fn update(
        &mut self,
        open: bool,
        reduced: bool,
        window: &Window,
    ) -> Option<PopupSize> {
        if reduced {
            self.content_height.set(px(0.));
            self.shown.update(0., 0., true);
            return open.then_some(PopupSize::Natural);
        }
        let target = if open {
            self.content_height.get()
        } else {
            px(0.)
        };
        let height =
            px(self
                .shown
                .update(f32::from(target), if open { 0.18 } else { 0.13 }, false));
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

const NAVIGATION_DURATION: Duration = Duration::from_millis(100);

#[derive(Clone, Default)]
pub(crate) struct NavigationMotion(Option<Rc<Cell<Option<Instant>>>>);

impl NavigationMotion {
    pub(crate) fn begin(&mut self, enabled: bool) {
        self.0 = enabled.then(Rc::default);
    }

    pub(super) fn render(&self, content: impl IntoElement, reduced: bool) -> AnyElement {
        let Some(started) = self.0.as_ref().filter(|started| {
            !reduced
                && started
                    .get()
                    .is_none_or(|at| at.elapsed() < NAVIGATION_DURATION)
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
            if progress < 1. {
                window.request_animation_frame();
            }
            self.content.prepaint(window, cx);
            return Some(0.90 + 0.10 * progress);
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
        NoPointerEvents {
            content: content.into_any_element(),
            clip: None,
        }
        .into_any_element()
    }
}

pub(super) fn animate_value(
    id: impl Into<ElementId>,
    target: f32,
    immediate: bool,
    render: impl FnOnce(f32) -> AnyElement + 'static,
) -> impl IntoElement {
    animate_values(id, [target], VALUE_DURATION, immediate, move |[value]| {
        render(value)
    })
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
            let values = std::array::from_fn(|i| {
                tweens[i].update(self.targets[i], self.duration, immediate)
            });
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

struct NoPointerEvents {
    content: AnyElement,
    clip: Option<ScrollHandle>,
}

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
        (self.content.request_layout(window, cx), ())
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
        let mask = self.clip.as_ref().map(|scroll| ContentMask {
            bounds: scroll.bounds(),
        });
        window.with_content_mask(mask, |window| {
            window.without_pointer_events(|window| self.content.prepaint(window, cx));
        });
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
        let mask = self.clip.as_ref().map(|scroll| ContentMask {
            bounds: scroll.bounds(),
        });
        window.with_content_mask(mask, |window| {
            window.without_pointer_events(|window| self.content.paint(window, cx));
        });
    }
}
