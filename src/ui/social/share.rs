use super::{friends, profile};
use crate::ui::*;
use crate::{
    library::{ProfileImageBytes, ThemePreset},
    playback::engine::Waveform,
    playback::lyrics::{SectionKind, Version},
    social::{
        Contact, NOTE_LIMIT, ReceivedShare, SharedTrack, SongHighlight, SongNote,
        read_share_attachment,
    },
};
use gpui::{HighlightStyle, Size, StyledText};
use nostr::prelude::PublicKey;

#[derive(Default)]
pub(crate) struct ShareDraft {
    recipient: Option<PublicKey>,
    recipients: ScrollHandle,
    note: Input,
    note_scroll: ScrollHandle,
    highlight: Option<[Input; 2]>,
    waveform: WaveformState,
    highlight_axis: Rc<Cell<Option<Bounds<Pixels>>>>,
    highlight_motion: Rc<RefCell<HighlightMotion>>,
    highlight_drag: Option<HighlightDrag>,
    highlight_preview: Option<SongHighlight>,
    media: ProfileImageBytes,
    picking: bool,
    error: Option<String>,
}

#[derive(Default)]
pub(crate) struct ThemeShareDraft {
    recipient: Option<PublicKey>,
    recipients: ScrollHandle,
    error: Option<String>,
}

#[derive(Clone, Copy)]
enum HighlightDrag {
    Create { anchor: Pixels },
    Edge { index: usize, offset_ms: i64 },
}

#[derive(Default)]
struct HighlightMotion {
    waveform: motion::Tween,
    handles: motion::Tween,
    drag_edge: Option<(usize, motion::Tween)>,
    bars: Vec<BarMotion>,
    bar_frame: Option<Instant>,
}

#[derive(Clone, Copy, Default)]
struct BarMotion {
    lift: f32,
    velocity: f32,
}

impl HighlightMotion {
    fn advance_bars(
        &mut self,
        count: usize,
        pitch: Pixels,
        left: Pixels,
        pointer: Option<Pixels>,
        reduced: bool,
        window: &Window,
    ) -> &[BarMotion] {
        if reduced || count == 0 || (pointer.is_none() && self.bars.is_empty()) {
            self.bars.clear();
            self.bar_frame = None;
            return &self.bars;
        }
        if self.bars.len() != count {
            self.bars.clear();
            self.bars.resize(count, BarMotion::default());
        }
        let now = Instant::now();
        let dt = self
            .bar_frame
            .replace(now)
            .map_or(1. / 60., |last| (now - last).as_secs_f32().min(0.034));
        let damping = 19.;
        let frequency = std::f32::consts::TAU / motion::REORDER_DURATION;
        let (sin, cos) = (frequency * dt).sin_cos();
        let fade = (-damping * dt).exp();
        let wave = sin / frequency;
        let stiffness = frequency * frequency + damping * damping;
        // Keep each bar's velocity when the pointer moves on or reverses.
        let mut moving = false;
        for (index, bar) in self.bars.iter_mut().enumerate() {
            let center = left + pitch * (index as f32 + 0.5);
            let target = pointer.map_or(0., |pointer| {
                let distance = ((center - pointer).abs() / (pitch * 3.5)).min(1.);
                6. * (1. - distance * distance).powi(2)
            });
            let displacement = bar.lift - target;
            bar.lift =
                target + fade * (displacement * (cos + damping * wave) + bar.velocity * wave);
            bar.velocity =
                fade * (bar.velocity * (cos - damping * wave) - displacement * stiffness * wave);
            if (bar.lift - target).abs() > 0.04 || bar.velocity.abs() > 0.4 {
                moving = true;
            } else {
                bar.lift = target;
                bar.velocity = 0.;
            }
        }
        if moving {
            window.request_animation_frame();
        } else {
            self.bar_frame = None;
            if pointer.is_none() {
                self.bars.clear();
            }
        }
        &self.bars
    }
}

#[derive(Default)]
enum WaveformState {
    #[default]
    Idle,
    Loading(WaveformLoad),
    Ready(Arc<Waveform>),
    Unavailable,
}

impl WaveformState {
    fn data(&self) -> Option<&Arc<Waveform>> {
        match self {
            Self::Ready(waveform) => Some(waveform),
            _ => None,
        }
    }
}

struct WaveformLoad(Arc<std::sync::atomic::AtomicBool>);

impl Drop for WaveformLoad {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

const HIGHLIGHT_FIELDS: [&str; 2] = ["share-highlight-start", "share-highlight-end"];
const HIGHLIGHT_EDGE_RADIUS: f32 = 6.;

fn highlight_time(value: &str) -> Option<u32> {
    let value = value.trim();
    let (prefix, seconds) = value
        .rsplit_once(':')
        .map_or((None, value), |(prefix, seconds)| (Some(prefix), seconds));
    let minutes = match prefix {
        Some(prefix) => match prefix.split_once(':') {
            Some((hours, minutes)) => {
                let minutes = minutes.parse::<u32>().ok()?;
                if minutes >= 60 {
                    return None;
                }
                hours
                    .parse::<u32>()
                    .ok()?
                    .checked_mul(60)?
                    .checked_add(minutes)?
            }
            None => prefix.parse().ok()?,
        },
        None => 0,
    };
    let (whole, fraction) = seconds.split_once('.').unwrap_or((seconds, ""));
    let whole = whole.parse::<u32>().ok()?;
    if fraction.len() > 3 || !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let fraction_ms = fraction.parse::<u32>().unwrap_or(0) * 10_u32.pow(3 - fraction.len() as u32);
    if prefix.is_some() && whole >= 60 {
        return None;
    }
    minutes
        .checked_mul(60)?
        .checked_add(whole)?
        .checked_mul(1_000)?
        .checked_add(fraction_ms)
}

fn highlight_label(ms: u32) -> String {
    let clock = timestamp(f64::from(ms) / 1_000.);
    if ms.is_multiple_of(1_000) {
        clock
    } else {
        let fraction = format!("{:03}", ms % 1_000);
        format!("{clock}.{}", fraction.trim_end_matches('0'))
    }
}

fn selected_highlight(
    fields: &[Input; 2],
    duration_ms: u32,
) -> Result<SongHighlight, &'static str> {
    let [start, end] = fields;
    let range = SongHighlight {
        start_ms: highlight_time(&start.value)
            .ok_or("Enter a highlight start time, such as 1:24.5.")?,
        end_ms: highlight_time(&end.value).ok_or("Enter a highlight end time, such as 1:36.")?,
    };
    if range.start_ms >= range.end_ms {
        return Err("The highlight end must be after its start.");
    }
    let limit = if duration_ms == 0 {
        crate::social::MAX_DURATION_MS
    } else {
        u64::from(duration_ms)
    };
    if u64::from(range.end_ms) > limit {
        return Err("The highlight must end within the song.");
    }
    Ok(range)
}

fn highlight_edge(
    axis: Bounds<Pixels>,
    edges: [Pixels; 2],
    pointer: Point<Pixels>,
) -> Option<usize> {
    let distances = edges.map(|edge| (edge - pointer.x).abs());
    let hit = distances.map(|distance| distance <= px(HIGHLIGHT_EDGE_RADIUS));
    if hit[0] && hit[1] {
        return Some(usize::from(pointer.y > axis.center().y));
    }
    hit.into_iter().position(|hit| hit)
}

fn paint_lyric_markers(
    marks: &[([f32; 2], SectionKind)],
    bounds: Bounds<Pixels>,
    baseline: Pixels,
    window: &mut Window,
    cx: &mut App,
) {
    let muted = palette().muted;
    let gray = (((muted >> 16) & 0xff) * 3 + ((muted >> 8) & 0xff) * 6 + (muted & 0xff)) / 10;
    let gray = gray * 0x010101;
    let guide_color = mix_color(gray, palette().accent, 0.32);
    let style = gpui::TextStyle {
        color: rgba((gray << 8) | 0xac).into(),
        font_weight: FontWeight::MEDIUM,
        ..window.text_style()
    };
    let shape = |label: &'static str| {
        window.text_system().shape_line(
            label.into(),
            text_px(10.5),
            &[style.to_run(label.len())],
            None,
        )
    };
    let verse = shape("Verse");
    let chorus = shape("Chorus");
    let x = |ratio| bounds.left() + bounds.size.width * ratio;
    let scale = window.scale_factor();
    let snap = |value: Pixels| gpui::px((f32::from(value) * scale).floor() / scale);
    let dot_size = gpui::px(1. / scale);
    let rail_y = snap(baseline + px(11.));
    let mut last_guide: Option<Pixels> = None;
    for &(times, kind) in marks {
        let [left, right] = times.map(x);
        for guide in [left, right] {
            if last_guide.is_some_and(|last| (guide - last).abs() < px(1.5)) {
                continue;
            }
            last_guide = Some(guide);
            for (step, alpha) in [0x82, 0x68, 0x50, 0x38, 0x20].into_iter().enumerate() {
                let y = snap(rail_y - px(step as f32 * 3.5));
                let dot = Bounds::new(point(snap(guide), y), Size::new(dot_size, dot_size));
                window.paint_quad(gpui::fill(dot, rgba((guide_color << 8) | alpha)));
            }
        }
        let label = match kind {
            SectionKind::Verse => &verse,
            SectionKind::Chorus => &chorus,
        };
        let label_x = snap(left + (right - left - label.width) * 0.5);
        let fits = right - left >= label.width + px(8.);
        let gap = px(4.);
        let rails = if fits {
            [(left, label_x - gap), (label_x + label.width + gap, right)]
        } else {
            [(left, right), (right, right)]
        };
        for (start, end) in rails {
            let width = snap(end) - snap(start);
            if width > dot_size {
                let rail = Bounds::new(point(snap(start), rail_y), Size::new(width, dot_size));
                window.paint_quad(gpui::fill(rail, rgba((guide_color << 8) | 0x34)));
            }
        }
        if fits {
            let _ = label.paint(point(label_x, rail_y - px(5.5)), px(11.), window, cx);
        }
    }
}

fn paint_waveform_ruler(
    bounds: Bounds<Pixels>,
    duration_ms: u32,
    window: &mut Window,
    cx: &mut App,
) {
    if duration_ms == 0 || bounds.size.width <= px(0.) {
        return;
    }
    let seconds = f64::from(duration_ms) / 1_000.;
    let divisions = (f32::from(bounds.size.width) / f32::from(px(75.))).max(1.);
    let ideal = seconds / f64::from(divisions);
    let step = [
        1., 2., 5., 10., 15., 30., 60., 120., 300., 600., 900., 1800., 3600.,
    ]
    .into_iter()
    .find(|&step| step >= ideal)
    .unwrap_or_else(|| (ideal / 3600.).ceil() * 3600.);
    let theme = palette();
    let style = gpui::TextStyle {
        color: rgba((theme.muted << 8) | 0xb8).into(),
        ..window.text_style()
    };
    let label = |time, window: &Window| {
        let value = timestamp(time);
        let run = style.to_run(value.len());
        window
            .text_system()
            .shape_line(value.into(), text_px(10.5), &[run], None)
    };
    let end = label(seconds, window);
    let end_x = bounds.right() - end.width;
    let row = bounds.bottom() - px(16.);
    let _ = end.paint(point(end_x, row), px(12.), window, cx);
    let pixel = gpui::px(1. / window.scale_factor());
    for i in 0..=(seconds / (step / 4.)).floor() as usize {
        let time = i as f64 * step / 4.;
        let x = bounds.left() + bounds.size.width * (time / seconds) as f32;
        let major = i % 4 == 0;
        let tick = Bounds::new(
            point(x, row - px(5.)),
            Size::new(pixel, px(if major { 4. } else { 2. })),
        );
        window.paint_quad(gpui::fill(
            tick,
            rgba((theme.muted << 8) | if major { 0x54 } else { 0x2a }),
        ));
        if major && x < end_x {
            let text = label(time, window);
            let left = (x - text.width * 0.5).max(bounds.left());
            if left + text.width + px(8.) <= end_x {
                let _ = text.paint(point(left, row), px(12.), window, cx);
            }
        }
    }
}

fn highlight_timeline(
    range: Option<SongHighlight>,
    duration_ms: u32,
    waveform: Option<Arc<Waveform>>,
    editor: Option<(&ShareDraft, WeakEntity<Desk>)>,
    lyrics: Option<(Arc<Version>, i32)>,
    reduce_motion: bool,
) -> Stateful<Div> {
    let drag = editor.as_ref().and_then(|(draft, _)| draft.highlight_drag);
    let show_handles = editor
        .as_ref()
        .is_some_and(|(draft, _)| draft.highlight_preview.is_none());
    let (axis, animation, desk) = match editor {
        Some((draft, desk)) => (
            Some(draft.highlight_axis.clone()),
            Some(draft.highlight_motion.clone()),
            Some(desk),
        ),
        None => (None, None, None),
    };
    let editable = desk.is_some();
    let scale = duration_ms.max(1) as f32;
    let selected =
        range.map(|range| [range.start_ms, range.end_ms].map(|time| (time as f32 / scale).min(1.)));
    let marks = lyrics.map_or_else(Vec::new, |(version, offset)| {
        version
            .sections()
            .iter()
            .filter_map(|section| {
                let ratio = |seconds: f64| {
                    (((seconds * 1_000. + f64::from(offset)) as f32) / scale).clamp(0., 1.)
                };
                let start = ratio(section.start);
                let end = section.end.map_or(1., ratio);
                (start < end).then_some(([start, end], section.kind))
            })
            .collect()
    });
    let theme = palette();
    let marker_space = if marks.is_empty() { 0. } else { 9. };
    div()
        .id("share-highlight-timeline")
        .h(px(if editable { 125. } else { 48. }) + px(marker_space))
        .rounded(px(10.))
        .bg(rgb(theme.card[1]))
        .flex_shrink_0()
        .when(editable, |timeline| {
            timeline.cursor(gpui::CursorStyle::Crosshair)
        })
        .child(
            canvas(
                move |bounds, window, _| {
                    let inset = px(9.);
                    let inner = Bounds::new(
                        bounds.origin + point(inset, px(0.)),
                        Size::new(
                            (bounds.size.width - inset * 2.).max(px(0.)),
                            bounds.size.height,
                        ),
                    );
                    if let Some(axis) = &axis {
                        axis.set(Some(inner));
                    }
                    let hitbox = editable
                        .then(|| window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal));
                    let grips = selected.filter(|_| show_handles).map(|edges| {
                        edges.map(|edge| {
                            let left =
                                inner.left() + inner.size.width * edge - px(HIGHLIGHT_EDGE_RADIUS);
                            window.insert_hitbox(
                                Bounds::new(
                                    point(left, inner.top()),
                                    Size::new(px(2. * HIGHLIGHT_EDGE_RADIUS), inner.size.height),
                                ),
                                gpui::HitboxBehavior::Normal,
                            )
                        })
                    });
                    (inner, hitbox, grips)
                },
                move |_, (bounds, hitbox, grips), window, cx| {
                    if let (Some(desk), Some(hitbox)) = (&desk, &hitbox) {
                        let desk = desk.clone();
                        let on_press = desk.clone();
                        let press_hitbox = hitbox.clone();
                        let on_move = desk.clone();
                        window.on_mouse_event(
                            move |event: &gpui::MouseDownEvent, phase, window, cx| {
                                if phase == gpui::DispatchPhase::Capture
                                    && event.button == MouseButton::Left
                                    && press_hitbox.is_hovered(window)
                                    && on_press
                                        .update(cx, |s, cx| {
                                            let handled = s.begin_highlight_drag(event.position);
                                            if handled {
                                                cx.notify();
                                            }
                                            handled
                                        })
                                        .unwrap_or(false)
                                {
                                    cx.stop_propagation();
                                }
                            },
                        );
                        window.on_mouse_event(move |event: &gpui::MouseMoveEvent, phase, _, cx| {
                            if phase == gpui::DispatchPhase::Capture
                                && on_move
                                    .update(cx, |s, cx| {
                                        let handled = if event.dragging() {
                                            s.update_highlight_drag(event.position.x, false)
                                        } else {
                                            s.cancel_highlight_drag()
                                        };
                                        if handled {
                                            cx.notify();
                                        }
                                        handled
                                    })
                                    .unwrap_or(false)
                            {
                                cx.stop_propagation();
                            }
                        });
                        window.on_mouse_event(move |event: &gpui::MouseUpEvent, phase, _, cx| {
                            if phase == gpui::DispatchPhase::Capture
                                && event.button == MouseButton::Left
                                && desk
                                    .update(cx, |s, cx| {
                                        if s.update_highlight_drag(event.position.x, true) {
                                            cx.notify();
                                            true
                                        } else {
                                            false
                                        }
                                    })
                                    .unwrap_or(false)
                            {
                                cx.stop_propagation();
                            }
                        });
                    }

                    let x = |ratio| bounds.left() + bounds.size.width * ratio;
                    let mut edges = selected.map(|ratios| ratios.map(x));
                    let active_edge = match drag {
                        Some(HighlightDrag::Edge { index, .. }) => Some(index),
                        Some(HighlightDrag::Create { anchor }) if !show_handles => {
                            edges.map(|[left, right]| {
                                usize::from((left - anchor).abs() <= (right - anchor).abs())
                            })
                        }
                        _ => None,
                    };
                    if let Some(grips) = grips {
                        for grip in &grips {
                            window.set_cursor_style(gpui::CursorStyle::ResizeLeftRight, grip);
                        }
                    }
                    let mut reveal = 1.;
                    let mut handles = 0.;
                    let mut animation = animation.as_ref().map(|state| state.borrow_mut());
                    let reduced = reduce_motion || !window.interactive_style_animations_enabled();
                    if let Some(animation) = &mut animation {
                        if let (Some(index), Some(edges)) = (active_edge, &mut edges) {
                            let target = f32::from(edges[index]);
                            let (previous, tween) = animation
                                .drag_edge
                                .get_or_insert_with(|| (index, motion::Tween::new(target)));
                            let shown = tween.update(target, 0.055, reduced || index != *previous);
                            *previous = index;
                            let lag = px(3.);
                            edges[index] = gpui::px(shown)
                                .clamp(edges[index] - lag, edges[index] + lag)
                                .clamp(
                                    if index == 0 { bounds.left() } else { edges[0] },
                                    if index == 0 { edges[1] } else { bounds.right() },
                                );
                            if shown != target {
                                window.request_animation_frame();
                            }
                        } else {
                            animation.drag_edge = None;
                        }
                        let waveform_target = f32::from(waveform.is_some());
                        let handle_target = f32::from(show_handles && edges.is_some());
                        reveal = animation.waveform.update(waveform_target, 0.22, reduced);
                        handles = animation.handles.update(handle_target, 0.14, reduced);
                        if [reveal, handles] != [waveform_target, handle_target] {
                            window.request_animation_frame();
                        }
                    }

                    let baseline =
                        bounds.bottom() - px(if editable { 32. } else { 8. }) - px(marker_space);
                    let top = bounds.top() + px(if editable { 9. } else { 5. });
                    let headroom = baseline - top - px(5.);
                    if let Some([left, right]) = edges {
                        let band = Bounds::new(
                            point(left, top),
                            Size::new(right - left, baseline - top + px(5.)),
                        );
                        window.paint_quad(
                            gpui::fill(band, rgba(accent_rgba(0x10))).corner_radii(px(4.)),
                        );
                    }
                    if !marks.is_empty() {
                        paint_lyric_markers(&marks, bounds, baseline, window, cx);
                    }
                    if editable {
                        paint_waveform_ruler(bounds, duration_ms, window, cx);
                    }

                    if let Some(waveform) = &waveform {
                        let peaks = &waveform.peaks;
                        let count = peaks
                            .len()
                            .min((bounds.size.width / px(12.)).round() as usize);
                        let pitch = bounds.size.width / count.max(1) as f32;
                        let width = (pitch * 0.76).min(px(9.5));
                        let samples_per_bar = peaks.len() as f32 / count.max(1) as f32;
                        let pointer = active_edge.zip(edges).map(|(index, edges)| edges[index]);
                        let motion = animation.as_mut().map_or(&[][..], |animation| {
                            animation.advance_bars(
                                count,
                                pitch,
                                bounds.left(),
                                pointer,
                                reduced,
                                window,
                            )
                        });
                        let ink =
                            |color: u32, alpha: f32| rgba((color << 8) | (alpha * reveal) as u32);
                        let glaze = |color, top, bottom| {
                            linear_gradient(
                                180.,
                                linear_color_stop(ink(color, top), 0.),
                                linear_color_stop(ink(color, bottom), 1.),
                            )
                        };
                        let quiet = (glaze(theme.muted, 25., 15.), ink(theme.muted, 83.));
                        let accent = theme.accent;
                        let vivid = (glaze(accent, 58., 34.), ink(accent, 175.));
                        for i in 0..count {
                            let start = i as f32 * samples_per_bar;
                            let end = (i + 1) as f32 * samples_per_bar;
                            let first = start as usize;
                            let last = (end.ceil() as usize).min(peaks.len());
                            let amplitude = peaks[first..last].iter().enumerate().fold(
                                0.,
                                |sum, (offset, &sample)| {
                                    let sample_start = (first + offset) as f32;
                                    let weight =
                                        end.min(sample_start + 1.) - start.max(sample_start);
                                    sum + f32::from(sample).powi(2) * weight
                                },
                            );
                            let level = ((amplitude / samples_per_bar).sqrt() / 255.).min(1.);
                            if level < 1. / 255. {
                                continue;
                            }
                            let lift = motion.get(i).map_or(0., |bar| bar.lift);
                            let height = (headroom * level + px(lift * (0.25 + 0.75 * level)))
                                .clamp(px(3.), baseline - bounds.top() - px(3.));
                            let width = width + px((lift * 0.09).clamp(-0.4, 0.9));
                            let center = bounds.left() + pitch * (i as f32 + 0.5);
                            let bar = Bounds::new(
                                point(center - width * 0.5, baseline - height),
                                Size::new(width, height),
                            );
                            let capsule = |(fill, stroke)| {
                                gpui::fill(bar, fill)
                                    .corner_radii(width.min(height) * 0.5)
                                    .border_widths(px(1.05))
                                    .border_color(stroke)
                            };
                            match edges {
                                Some([l, r]) if l <= bar.left() && r >= bar.right() => {
                                    window.paint_quad(capsule(vivid));
                                }
                                Some([l, r]) if l < bar.right() && r > bar.left() => {
                                    window.paint_quad(capsule(quiet));
                                    let clip =
                                        Bounds::new(point(l, bar.top()), Size::new(r - l, height));
                                    window.with_content_mask(
                                        Some(gpui::ContentMask { bounds: clip }),
                                        |window| {
                                            window.paint_quad(capsule(vivid));
                                        },
                                    );
                                }
                                _ => window.paint_quad(capsule(quiet)),
                            }
                        }
                    }
                    if show_handles && let Some([left, right]) = edges {
                        let end_grip = if right - left <= px(2. * HIGHLIGHT_EDGE_RADIUS) {
                            baseline - px(11.)
                        } else {
                            top - px(1.)
                        };
                        for (edge, grip_top) in [(left, top - px(1.)), (right, end_grip)] {
                            let stem = Bounds::new(
                                point(edge - px(0.65), top),
                                Size::new(px(1.3), baseline - top + px(3.)),
                            );
                            window.paint_quad(gpui::fill(
                                stem,
                                linear_gradient(
                                    180.,
                                    linear_color_stop(
                                        rgba(accent_rgba((125. * handles) as u8)),
                                        0.,
                                    ),
                                    linear_color_stop(rgba(accent_rgba((34. * handles) as u8)), 1.),
                                ),
                            ));
                            let grip = Bounds::new(
                                point(edge - px(2.25), grip_top),
                                Size::new(px(4.5), px(12.)),
                            );
                            window.paint_quad(
                                gpui::fill(grip, rgba(accent_rgba((202. * handles) as u8)))
                                    .corner_radii(px(2.25)),
                            );
                        }
                    }
                    if let (Some(index), Some(range), Some(edges)) = (active_edge, range, edges) {
                        let time = [range.start_ms, range.end_ms][index];
                        let value = format!(
                            "{}.{:02}",
                            timestamp(f64::from(time) / 1_000.),
                            time % 1_000 / 10
                        );
                        let style = gpui::TextStyle {
                            color: rgb(theme.on_accent).into(),
                            font_weight: FontWeight::SEMIBOLD,
                            ..window.text_style()
                        };
                        let run = style.to_run(value.len());
                        let text = window.text_system().shape_line(
                            value.into(),
                            text_px(11.),
                            &[run],
                            None,
                        );
                        let width = text.width + px(12.);
                        if width <= bounds.size.width {
                            let left = (edges[index] - width * 0.5)
                                .clamp(bounds.left(), bounds.right() - width);
                            let top = bounds.bottom() - px(21.);
                            let pill = Bounds::new(point(left, top), Size::new(width, px(18.)));
                            window.paint_quad(
                                gpui::fill(pill, rgb(theme.accent)).corner_radii(px(9.)),
                            );
                            let _ =
                                text.paint(point(left + px(6.), top + px(2.)), px(14.), window, cx);
                        }
                    }
                },
            )
            .size_full(),
        )
}

pub(crate) struct ShareMedia {
    bytes: Arc<[u8]>,
    source: profile::BannerSource,
}

fn share_track(track: &Track, cover: Option<artwork::CoverArt>) -> Div {
    div()
        .flex()
        .min_w_0()
        .items_center()
        .gap_3()
        .child(cover_tile(cover, 58., 8.))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_size(text_px(17.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(palette().heading))
                        .truncate()
                        .child(track.title.clone()),
                )
                .when(!track.artist.is_empty(), |row| {
                    row.child(
                        div()
                            .text_sm()
                            .text_color(rgb(palette().muted))
                            .truncate()
                            .child(track.artist.clone()),
                    )
                }),
        )
}

fn share_surface(id: &'static str, window: &Window) -> Stateful<Div> {
    modal_surface()
        .id(id)
        .occlude()
        .w(px(510.))
        .max_w(window.viewport_size().width - px(24.))
        .max_h(window.viewport_size().height - px(28.))
}

fn share_button(
    id: &'static str,
    icon: Icon,
    label: &'static str,
    primary: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    modal_button(
        id,
        label,
        Some(icon),
        if primary {
            ButtonTone::Primary
        } else {
            ButtonTone::Secondary
        },
        on_click,
    )
    .h(px(36.))
}

impl Desk {
    pub(in crate::ui) fn open_song_composer(&mut self, track: Track, cx: &mut Context<Self>) {
        let draft = Rc::default();
        let prefs = &self.library.data.social;
        if prefs.enabled
            && self.social.key.is_some()
            && prefs.contacts.values().any(|contact| contact.mutual())
            && SharedTrack::new(&track).video.is_some()
        {
            self.load_share_waveform(&track, &draft, cx);
        }
        self.dialog = Some(Dialog::SendSong(track, draft));
    }

    fn share_duration_ms(&self, track: &Track, draft: &ShareDraft) -> u32 {
        if let Some(waveform) = draft.waveform.data() {
            return waveform.duration_ms;
        }
        let duration = if self.is_current_track(&track.id) && self.state.duration > 0. {
            (self.state.duration * 1_000.).round() as u64
        } else {
            u64::from(track.duration) * 1_000
        };
        duration.min(crate::social::MAX_DURATION_MS) as u32
    }

    fn load_share_waveform(
        &mut self,
        track: &Track,
        draft: &Rc<RefCell<ShareDraft>>,
        cx: &mut Context<Self>,
    ) {
        use futures_util::future::{Either, select};
        let estimated_duration = self.share_duration_ms(track, &draft.borrow());
        let (reply, result) = async_channel::bounded(1);
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        if self
            .player
            .send(Message::ReadWaveform(
                track.id.clone(),
                cancel.clone(),
                reply,
            ))
            .is_err()
        {
            draft.borrow_mut().waveform = WaveformState::Unavailable;
            return;
        }
        draft.borrow_mut().waveform = WaveformState::Loading(WaveformLoad(cancel.clone()));
        let draft = Rc::downgrade(draft);
        cx.spawn(async move |desk, cx| {
            let timeout = cx.background_executor().timer(Duration::from_secs(25));
            let waveform = match select(Box::pin(result.recv()), Box::pin(timeout)).await {
                Either::Left((Ok(Ok(waveform)), _)) => WaveformState::Ready(waveform),
                _ => WaveformState::Unavailable,
            };
            if let Some(draft) = draft.upgrade() {
                let mut draft = draft.borrow_mut();
                if matches!(&draft.waveform, WaveformState::Loading(load) if Arc::ptr_eq(&load.0, &cancel)) {
                    if let WaveformState::Ready(data) = &waveform
                        && estimated_duration > 0
                        && let Some(fields) = &mut draft.highlight
                        && let Ok(range) = selected_highlight(fields, estimated_duration)
                        && range.end_ms > data.duration_ms
                    {
                        fields[1].set(highlight_label(data.duration_ms), false);
                        if range.start_ms >= data.duration_ms {
                            fields[0].set(highlight_label(data.duration_ms - 1), false);
                        }
                    }
                    draft.waveform = waveform;
                    let _ = desk.update(cx, |_, cx| cx.notify());
                }
            }
        }).detach();
    }

    fn begin_highlight_drag(&mut self, pointer: Point<Pixels>) -> bool {
        let Some(Dialog::SendSong(track, draft)) = &self.dialog else {
            return false;
        };
        let mut draft = draft.borrow_mut();
        let duration = self.share_duration_ms(track, &draft);
        let Some(axis) = draft
            .highlight_axis
            .get()
            .filter(|axis| duration > 0 && axis.size.width > px(0.))
        else {
            return false;
        };
        let Some(fields) = &draft.highlight else {
            return false;
        };
        let time = (ratio_for_x(axis, pointer.x) * f64::from(duration)).round() as u32;
        let edge_drag = selected_highlight(fields, duration).ok().and_then(|range| {
            let times = [range.start_ms, range.end_ms];
            let edges =
                times.map(|ms| axis.left() + axis.size.width * (ms as f32 / duration as f32));
            let index = highlight_edge(axis, edges, pointer)?;
            Some(HighlightDrag::Edge {
                index,
                offset_ms: i64::from(times[index]) - i64::from(time),
            })
        });
        draft.highlight_drag =
            Some(edge_drag.unwrap_or(HighlightDrag::Create { anchor: pointer.x }));
        true
    }

    fn cancel_highlight_drag(&mut self) -> bool {
        let Some(Dialog::SendSong(_, draft)) = &self.dialog else {
            return false;
        };
        let mut draft = draft.borrow_mut();
        draft.highlight_preview = None;
        draft.highlight_drag.take().is_some()
    }

    fn update_highlight_drag(&mut self, x: Pixels, finish: bool) -> bool {
        let Some(Dialog::SendSong(track, draft)) = &self.dialog else {
            return false;
        };
        let mut draft = draft.borrow_mut();
        let Some(drag) = draft.highlight_drag else {
            return false;
        };
        if finish {
            draft.highlight_drag = None;
            draft.highlight_preview = None;
        }
        let duration = self.share_duration_ms(track, &draft);
        let Some(axis) = draft.highlight_axis.get().filter(|_| duration > 0) else {
            return true;
        };
        let Some(fields) = &draft.highlight else {
            return true;
        };
        let time_at = |x| (ratio_for_x(axis, x) * f64::from(duration)).round() as u32;
        let time = time_at(x);
        let range = match drag {
            HighlightDrag::Create { anchor } => {
                let anchor_time = time_at(anchor);
                let range =
                    ((x - anchor).abs() >= px(3.) && anchor_time != time).then(|| SongHighlight {
                        start_ms: time.min(anchor_time),
                        end_ms: time.max(anchor_time),
                    });
                if !finish {
                    draft.highlight_preview = range;
                    return true;
                }
                let Some(range) = range else {
                    return true;
                };
                range
            }
            HighlightDrag::Edge { index, offset_ms } => {
                let Ok(mut range) = selected_highlight(fields, duration) else {
                    return true;
                };
                let edge = (i64::from(time) + offset_ms).clamp(0, i64::from(duration)) as u32;
                if index == 0 {
                    range.start_ms = edge.min(range.end_ms - 1);
                } else {
                    range.end_ms = edge.max(range.start_ms + 1);
                }
                range
            }
        };
        let Some(fields) = &mut draft.highlight else {
            return true;
        };
        for (field, value) in fields.iter_mut().zip([range.start_ms, range.end_ms]) {
            if highlight_time(&field.value) != Some(value) {
                field.set(highlight_label(value), false);
            }
        }
        draft.error = None;
        true
    }

    pub(crate) fn handle_share_key(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if matches!(self.dialog, Some(Dialog::SendTheme(..)))
            && key.key == "enter"
            && crate::ui::shortcut_modifier(key.modifiers)
        {
            self.send_theme_draft(cx);
            window.prevent_default();
            cx.stop_propagation();
            cx.notify();
            return true;
        }
        let Some(Dialog::SendSong(_, draft)) = self.dialog.clone() else {
            return false;
        };
        if matches!(key.key.as_str(), "escape" | "tab" | "f11") {
            return false;
        }
        if key.key == "enter" && crate::ui::shortcut_modifier(key.modifiers) {
            self.send_song_draft(cx);
        } else if let Some(index) = HIGHLIGHT_FIELDS.iter().position(|&id| {
            self.dialog_keys
                .items
                .iter()
                .any(|item| item.id == ElementId::from(id) && item.focus.is_focused(window))
        }) {
            let mut draft = draft.borrow_mut();
            if let Some(fields) = &mut draft.highlight {
                fields[index].edit_key(key, cx, false, 12);
                draft.error = None;
            }
        } else if self
            .dialog_keys
            .items
            .iter()
            .any(|item| item.id == ElementId::from("share-note") && item.focus.is_focused(window))
        {
            if key.key == "v"
                && crate::ui::shortcut_modifier(key.modifiers)
                && !key.modifiers.alt
                && let Some(item) = cx.read_from_clipboard()
                && item.text().is_none()
                && let Some(gpui::ClipboardEntry::Image(image)) = item.into_entries().next()
            {
                self.load_song_attachment(
                    draft,
                    async move { Ok(Some(AttachmentInput::Clipboard(image))) },
                    cx,
                );
            } else {
                let mut draft = draft.borrow_mut();
                draft.note.edit_key(key, cx, true, NOTE_LIMIT);
                if draft.note.cursor == draft.note.value.len() {
                    draft.note_scroll.scroll_to_bottom();
                } else if draft.note.cursor == 0 {
                    draft.note_scroll.set_offset(point(px(0.), px(0.)));
                }
            }
        } else {
            return false;
        }
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
        true
    }

    fn send_song_draft(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::SendSong(track, draft)) = self.dialog.clone() else {
            return;
        };
        let mut draft = draft.borrow_mut();
        if draft.picking {
            return;
        }
        let Some(peer) = draft.recipient else {
            draft.error = Some("Choose a friend to send this song to.".into());
            return;
        };
        let mut shared_track = SharedTrack::new(&track);
        let duration = self.share_duration_ms(&track, &draft);
        shared_track.duration = duration.div_ceil(1_000);
        let highlight = match draft
            .highlight
            .as_ref()
            .filter(|fields| fields.iter().any(|field| !field.value.trim().is_empty()))
            .map(|fields| selected_highlight(fields, duration))
            .transpose()
        {
            Ok(highlight) => highlight,
            Err(error) => {
                draft.error = Some(error.into());
                return;
            }
        };
        let song = SongNote {
            track: shared_track,
            text: draft.note.value.trim().to_owned(),
            highlight,
            waveform: highlight.and_then(|_| draft.waveform.data().cloned()),
        };
        match self.queue_song_share(peer, song, &draft.media.bytes(), cx) {
            Ok(()) => self.dialog = None,
            Err(error) => draft.error = Some(error.to_string()),
        }
    }

    fn send_theme_draft(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::SendTheme(theme, draft)) = self.dialog.clone() else {
            return;
        };
        let mut draft = draft.borrow_mut();
        let Some(peer) = draft.recipient else {
            draft.error = Some("Choose a friend to send this theme to.".into());
            return;
        };
        match self.queue_theme_share(peer, theme, cx) {
            Ok(()) => self.dialog = None,
            Err(error) => draft.error = Some(error.to_string()),
        }
    }

    fn choose_song_attachment(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::SendSong(_, draft)) = self.dialog.clone() else {
            return;
        };
        if draft.borrow().picking {
            return;
        }
        let reply = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose an image or GIF".into()),
        });
        self.load_song_attachment(
            draft,
            async move {
                let paths = reply.await??;
                Ok(paths
                    .and_then(|paths| paths.into_iter().next())
                    .map(AttachmentInput::File))
            },
            cx,
        );
    }

    fn load_song_attachment(
        &mut self,
        draft: Rc<RefCell<ShareDraft>>,
        input: impl Future<Output = anyhow::Result<Option<AttachmentInput>>> + 'static,
        cx: &mut Context<Self>,
    ) {
        {
            let mut draft = draft.borrow_mut();
            if draft.picking {
                return;
            }
            draft.picking = true;
            draft.error = None;
        }
        cx.spawn(async move |desk, cx| {
            let result = match input.await {
                Ok(Some(input)) => {
                    cx.background_executor()
                        .spawn(async move {
                            match input {
                                AttachmentInput::File(path) => read_share_attachment(&path),
                                AttachmentInput::Clipboard(img) => {
                                    crate::social::prepare_share_attachment(img.bytes())
                                }
                            }
                            .map(Some)
                        })
                        .await
                }
                other => other.map(|_| None),
            };
            let _ = desk.update(cx, |desk, cx| {
                let Some(Dialog::SendSong(_, active)) = &desk.dialog else {
                    return;
                };
                if !Rc::ptr_eq(active, &draft) {
                    return;
                }
                let mut draft = draft.borrow_mut();
                draft.picking = false;
                match result {
                    Ok(Some(media)) => draft.media = media,
                    Ok(None) => (),
                    Err(error) => draft.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::ui) fn sync_share_media(&mut self, window: &mut Window, cx: &mut App) {
        let bytes = self
            .dialog_motion
            .as_ref()
            .and_then(|motion| match &motion.dialog {
                Dialog::SendSong(_, draft) => Some(draft.borrow().media.bytes()),
                Dialog::ReceivedSong(share) => Some(share.media.bytes()),
                _ => None,
            })
            .filter(|bytes| !bytes.is_empty());
        if self
            .share_media
            .as_ref()
            .zip(bytes.as_ref())
            .is_some_and(|(current, bytes)| Arc::ptr_eq(&current.bytes, bytes))
        {
            return;
        }
        if let Some(media) = self.share_media.take() {
            media.source.release(window, cx);
        }
        self.share_media = bytes.and_then(|bytes| {
            let source = profile::BannerSource::saved(bytes.clone())?;
            Some(ShareMedia { bytes, source })
        });
    }

    fn share_attachment(&self, height: f32, width: f32) -> Option<Div> {
        let media = self.share_media.as_ref()?;
        let width = width.min(height * media.source.aspect);
        let height = width / media.source.aspect;
        Some(
            div()
                .w(px(width))
                .h(px(height))
                .flex_shrink_0()
                .rounded(px(8.))
                .overflow_hidden()
                .bg(rgb(palette().active))
                .child(
                    media
                        .source
                        .picture(ObjectFit::Contain, self.library.data.lyrics.reduce_motion),
                ),
        )
    }

    fn share_contacts(&self) -> Vec<(&PublicKey, &Contact)> {
        let mut friends: Vec<_> = self
            .library
            .data
            .social
            .contacts
            .iter()
            .filter(|(_, contact)| contact.mutual())
            .collect();
        friends.sort_by_cached_key(|(_, contact)| contact.name().to_lowercase());
        friends
    }

    fn share_recipients(
        &self,
        friends: Vec<(&PublicKey, &Contact)>,
        recipient: Option<PublicKey>,
        scroll: &ScrollHandle,
        compact: bool,
        cx: &Context<Self>,
        register: &impl Fn(ElementId, Stateful<Div>, Option<(ScrollHandle, usize)>) -> Stateful<Div>,
    ) -> Stateful<Div> {
        let theme = palette();
        div()
            .id("share-friend-list")
            .track_scroll(scroll)
            .overflow_y_scroll()
            .max_h(px(136.))
            .flex()
            .flex_col()
            .gap_1()
            .when(compact, |list| {
                list.max_h(px(180.))
                    .p_1()
                    .rounded(px(9.))
                    .bg(rgb(theme.panel))
                    .border_1()
                    .border_color(rgb(theme.border))
            })
            .children(
                friends
                    .into_iter()
                    .enumerate()
                    .map(|(index, (&peer, contact))| {
                        let id = ElementId::Name(format!("share-friend-{}", peer.to_hex()).into());
                        let selected = recipient == Some(peer);
                        let choice = div()
                            .id(id.clone())
                            .h(px(if compact { 36. } else { 43. }))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_2()
                            .rounded(px(if compact { 6. } else { 10. }))
                            .border_1()
                            .border_color(rgb(if selected {
                                mix_color(theme.border, theme.accent, 0.24)
                            } else if compact {
                                theme.panel
                            } else {
                                theme.border
                            }))
                            .cursor_pointer()
                            .bg(rgb(if selected {
                                mix_color(theme.card[0], theme.accent, 0.09)
                            } else if compact {
                                theme.panel
                            } else {
                                theme.card[0]
                            }))
                            .hover(|style| style.bg(rgb(palette().hover)))
                            .child(friends::avatar(
                                contact.profile.as_ref().map(|(_, p)| p.as_ref()),
                                if compact { 23. } else { 26. },
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .child(contact.name().to_owned()),
                            )
                            .when(selected, |row| {
                                row.child(
                                    div()
                                        .size(px(21.))
                                        .rounded_full()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .bg(rgba(accent_rgba(0x20)))
                                        .child(draw_icon(
                                            Icon::Check,
                                            13.,
                                            rgb(theme.accent).into(),
                                        )),
                                )
                            })
                            .on_click(cx.listener(move |s, _, _, cx| {
                                match &s.dialog {
                                    Some(Dialog::SendSong(_, draft)) => {
                                        let mut draft = draft.borrow_mut();
                                        draft.recipient = Some(peer);
                                        draft.error = None;
                                    }
                                    Some(Dialog::SendTheme(_, draft)) => {
                                        let mut draft = draft.borrow_mut();
                                        draft.recipient = Some(peer);
                                        draft.error = None;
                                    }
                                    _ => return,
                                }
                                cx.notify();
                            }));
                        register(id, choice, Some((scroll.clone(), index)))
                    }),
            )
    }

    pub(in crate::ui) fn render_theme_composer(
        &self,
        preset: &ThemePreset,
        draft: &ThemeShareDraft,
        window: &Window,
        cx: &Context<Self>,
        register: &impl Fn(ElementId, Stateful<Div>, Option<(ScrollHandle, usize)>) -> Stateful<Div>,
    ) -> Stateful<Div> {
        let close = register(
            "share-close".into(),
            icon_btn(
                "share-close",
                Icon::Close,
                17.,
                palette().muted,
                cx.listener(|s, _, _, cx| {
                    s.dialog = None;
                    cx.notify();
                }),
            ),
            None,
        );
        let surface = share_surface("send-theme", window)
            .w(px(344.))
            .p(px(14.))
            .gap(px(12.))
            .rounded(px(13.))
            .bg(rgb(palette().modal))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(Self::theme_swatch(preset.colors, 30.))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(palette().muted))
                                    .child("Send theme"),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(text_px(17.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(preset.name.clone()),
                            ),
                    )
                    .child(close),
            );

        let friends = self.share_contacts();
        let explanation = if !self.library.data.social.enabled {
            Some("Turn on Friends to share themes.")
        } else if self.social.key.is_none() {
            Some("Friends is unavailable. Check your Friends settings to reconnect.")
        } else if friends.is_empty() {
            Some("Add a friend and wait for them to accept before sending a theme.")
        } else {
            None
        };
        if let Some(explanation) = explanation {
            let open = share_button(
                "share-friends",
                Icon::Person,
                "Open Friends",
                true,
                cx.listener(|s, _, _, cx| {
                    s.dialog = None;
                    s.open_friends_tab();
                    cx.notify();
                }),
            );
            return surface
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(palette().muted))
                        .child(explanation),
                )
                .child(div().flex().justify_end().child(register(
                    "share-friends".into(),
                    open,
                    None,
                )));
        }

        let send = modal_button(
            "share-send",
            "Send",
            None,
            ButtonTone::Primary,
            cx.listener(|s, _, _, cx| {
                s.send_theme_draft(cx);
                cx.notify();
            }),
        )
        .w(px(84.))
        .h(px(32.))
        .justify_center();
        let action = if draft.recipient.is_some() {
            register("share-send".into(), send, None).into_any_element()
        } else {
            div()
                .w(px(84.))
                .h(px(32.))
                .rounded(px(9.))
                .flex()
                .items_center()
                .justify_center()
                .bg(rgb(palette().pill))
                .text_color(rgb(palette().muted))
                .text_sm()
                .child("Send")
                .into_any_element()
        };
        surface
            .child(self.share_recipients(
                friends,
                draft.recipient,
                &draft.recipients,
                true,
                cx,
                register,
            ))
            .when_some(draft.error.as_ref(), |surface, error| {
                surface.child(
                    div()
                        .text_sm()
                        .text_color(rgb(0xff7a7a))
                        .child(error.clone()),
                )
            })
            .child(div().flex().justify_end().child(action))
    }

    pub(in crate::ui) fn render_song_composer(
        &self,
        track: &Track,
        cover: Option<artwork::CoverArt>,
        draft: &ShareDraft,
        focused: impl Fn(&'static str) -> bool,
        window: &Window,
        cx: &Context<Self>,
        register: &impl Fn(ElementId, Stateful<Div>, Option<(ScrollHandle, usize)>) -> Stateful<Div>,
    ) -> Stateful<Div> {
        let prefs = &self.library.data.social;
        let shareable = SharedTrack::new(track).video.is_some();
        let friends = self.share_contacts();
        let close = register(
            "share-close".into(),
            icon_btn(
                "share-close",
                Icon::Close,
                17.,
                palette().muted,
                cx.listener(|s, _, _, cx| {
                    s.dialog = None;
                    cx.notify();
                }),
            ),
            None,
        );
        let theme = palette();
        let surface = share_surface("send-song", window).w(px(552.)).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(modal_title("Send to a friend").flex_1())
                .child(close),
        );

        if !shareable || !prefs.enabled || self.social.key.is_none() || friends.is_empty() {
            let explanation = if !shareable {
                "This song needs a streaming link to play on your friend’s device."
            } else if !prefs.enabled {
                "Turn on Friends to share songs and notes with your friends."
            } else if self.social.key.is_none() {
                "Friends is unavailable. Check your Friends settings to reconnect."
            } else {
                "Add a friend and wait for them to accept before sending a song."
            };
            return surface
                .child(context_menu_header().child(share_track(track, cover).flex_1()))
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(palette().muted))
                        .child(explanation),
                )
                .when(shareable, |surface| {
                    let button = share_button(
                        "share-friends",
                        Icon::Person,
                        "Open Friends",
                        true,
                        cx.listener(|s, _, _, cx| {
                            s.dialog = None;
                            s.open_friends_tab();
                            cx.notify();
                        }),
                    );
                    surface.child(div().flex().justify_end().child(register(
                        "share-friends".into(),
                        button,
                        None,
                    )))
                });
        }

        let duration = self.share_duration_ms(track, draft);
        let editing_highlight = draft.highlight.is_some();
        let toggle_highlight = share_button(
            "share-highlight-toggle",
            if editing_highlight {
                Icon::Close
            } else {
                Icon::Plus
            },
            if editing_highlight {
                "Remove"
            } else {
                "Add highlight"
            },
            false,
            cx.listener(|s, _, _, cx| {
                if let Some(Dialog::SendSong(track, active)) = s.dialog.clone() {
                    let mut draft = active.borrow_mut();
                    if draft.highlight.is_some() {
                        draft.highlight = None;
                        draft.highlight_drag = None;
                        draft.highlight_preview = None;
                    } else {
                        draft.highlight = Some([Input::default(), Input::default()]);
                    }
                    draft.error = None;
                    let load = draft.highlight.is_some()
                        && matches!(
                            draft.waveform,
                            WaveformState::Idle | WaveformState::Unavailable
                        );
                    drop(draft);
                    if load {
                        s.load_share_waveform(&track, &active, cx);
                    }
                    if active.borrow().highlight.is_some() {
                        s.lyrics.load(
                            &track,
                            f64::from(s.share_duration_ms(&track, &active.borrow())) / 1_000.,
                            false,
                        );
                    }
                    cx.notify();
                }
            }),
        );
        let toggle_highlight = register("share-highlight-toggle".into(), toggle_highlight, None);
        let highlight_controls = draft.highlight.as_ref().map(|fields| {
            let use_playhead = self.is_current_track(&track.id) && self.state.duration > 0.;
            let times = [
                (HIGHLIGHT_FIELDS[0], "share-use-start", "Start"),
                (HIGHLIGHT_FIELDS[1], "share-use-end", "End"),
            ];
            let range = draft
                .highlight_preview
                .or_else(|| selected_highlight(fields, duration).ok());
            let has_sections =
                |version: &Arc<Version>| version.synced() && !version.sections().is_empty();
            let lyrics = self
                .lyrics_version(track)
                .filter(has_sections)
                .or_else(|| {
                    self.lyrics
                        .entry(&track.id)?
                        .versions()
                        .find(|version| has_sections(version))
                        .cloned()
                })
                .map(|version| (version, self.library.data.lyrics.offset(&track.id)));
            let hint = if duration == 0 {
                "Enter the start and end times."
            } else if range.is_some() && draft.highlight_preview.is_none() {
                "Drag an edge to trim, or draw a new highlight."
            } else {
                "Drag across the waveform to select a highlight."
            };
            let status = match draft.waveform {
                WaveformState::Loading(_) => Some("Loading waveform…"),
                WaveformState::Unavailable => Some("Waveform unavailable"),
                _ => None,
            };
            div()
                .flex()
                .flex_col()
                .gap_2()
                .when(duration > 0, |section| {
                    section.child(highlight_timeline(
                        range,
                        duration,
                        draft.waveform.data().cloned(),
                        Some((draft, cx.entity().downgrade())),
                        lyrics,
                        self.library.data.lyrics.reduce_motion,
                    ))
                })
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .justify_between()
                        .gap_1()
                        .text_xs()
                        .text_color(rgb(palette().muted))
                        .child(hint)
                        .children(status.map(|status| div().child(status))),
                )
                .child(div().flex().gap_2().children(
                    times.into_iter().zip(fields).enumerate().map(
                        |(index, ((id, pick_id, label), input))| {
                            let field = div()
                                .id(id)
                                .cursor(gpui::CursorStyle::IBeam)
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_1()
                                .rounded(px(8.))
                                .bg(rgb(palette().card[1]))
                                .border_1()
                                .border_color(rgb(if focused(id) {
                                    palette().accent
                                } else {
                                    palette().outline
                                }))
                                .px_2()
                                .h(px(32.))
                                .child(div().text_xs().text_color(rgb(theme.muted)).child(label))
                                .child(input_display(input, focused(id), "0:00"));
                            let pick = icon_btn(
                                pick_id,
                                Icon::Clock,
                                15.,
                                palette().muted,
                                cx.listener(move |s, _, _, cx| {
                                    if let Some(Dialog::SendSong(track, draft)) = &s.dialog
                                        && s.is_current_track(&track.id)
                                    {
                                        let value =
                                            highlight_label((s.elapsed() * 1_000.).round() as u32);
                                        let mut draft = draft.borrow_mut();
                                        if let Some(fields) = &mut draft.highlight {
                                            fields[index].set(value, false);
                                            draft.error = None;
                                        }
                                        cx.notify();
                                    }
                                }),
                            )
                            .tooltip(control_tooltip("Use current playback time"));
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(register(id.into(), field.min_w_0().flex_1(), None))
                                .when(use_playhead, |el| {
                                    el.child(register(pick_id.into(), pick, None))
                                })
                        },
                    ),
                ))
        });
        let recipients = self.share_recipients(
            friends,
            draft.recipient,
            &draft.recipients,
            false,
            cx,
            register,
        );

        let note = register(
            "share-note".into(),
            self.song_note_input(draft, focused("share-note"), cx),
            None,
        );
        let add_media = share_button(
            "share-attach",
            Icon::Grid,
            if draft.media.is_empty() {
                "Attach image or GIF"
            } else {
                "Replace attachment"
            },
            false,
            cx.listener(|s, _, _, cx| {
                s.choose_song_attachment(cx);
                cx.notify();
            }),
        );
        let remove_media = icon_btn(
            "share-remove-image",
            Icon::Close,
            16.,
            palette().muted,
            cx.listener(|s, _, _, cx| {
                if let Some(Dialog::SendSong(_, draft)) = &s.dialog {
                    draft.borrow_mut().media = ProfileImageBytes::default();
                    cx.notify();
                }
            }),
        )
        .tooltip(control_tooltip("Remove attachment"));
        let can_send = draft
            .recipient
            .is_some_and(|peer| prefs.contacts.get(&peer).is_some_and(|c| c.mutual()))
            && !draft.picking;
        let send = || {
            if can_send {
                register(
                    "share-send".into(),
                    share_button(
                        "share-send",
                        Icon::Forward,
                        "Send song",
                        true,
                        cx.listener(|s, _, _, cx| {
                            s.send_song_draft(cx);
                            cx.notify();
                        }),
                    ),
                    None,
                )
                .into_any_element()
            } else {
                div()
                    .h(px(36.))
                    .px_3()
                    .rounded(px(8.))
                    .flex()
                    .items_center()
                    .bg(rgb(palette().pill))
                    .text_color(rgb(palette().muted))
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Send song")
                    .into_any_element()
            }
        };

        surface
            .child(
                div()
                    .id("share-compose-content")
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        context_menu_header()
                            .rounded(px(14.))
                            .p(px(13.))
                            .flex_col()
                            .items_start()
                            .gap_2()
                            .child(share_track(track, cover).w_full().py_1())
                            .child(
                                div()
                                    .w_full()
                                    .pt_2()
                                    .border_t_1()
                                    .border_color(rgb(palette().border))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .child(draw_icon(
                                                Icon::Clock,
                                                14.,
                                                rgb(palette().muted).into(),
                                            ))
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .child("Highlight"),
                                            )
                                            .when_some(
                                                draft.highlight_preview.or_else(|| {
                                                    draft.highlight.as_ref().and_then(|f| {
                                                        selected_highlight(f, duration).ok()
                                                    })
                                                }),
                                                |row, range| {
                                                    row.child(
                                                        div()
                                                            .rounded_full()
                                                            .px_2()
                                                            .py(px(2.))
                                                            .bg(rgba(accent_rgba(0x12)))
                                                            .text_xs()
                                                            .text_color(rgb(mix_color(
                                                                theme.muted,
                                                                theme.accent,
                                                                0.5,
                                                            )))
                                                            .child(highlight_label(
                                                                range.end_ms - range.start_ms,
                                                            )),
                                                    )
                                                },
                                            ),
                                    )
                                    .child(toggle_highlight),
                            )
                            .children(highlight_controls.map(|editor| editor.w_full())),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Send to"),
                    )
                    .child(recipients.flex_shrink_0())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .pt_1()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Message"),
                            )
                            .child(div().text_xs().text_color(rgb(palette().muted)).child(
                                format!("{}/{NOTE_LIMIT}", draft.note.value.chars().count()),
                            )),
                    )
                    .child(note)
                    .when_some(self.share_attachment(110., 265.), |content, preview| {
                        content.child(
                            div()
                                .flex()
                                .items_start()
                                .gap_2()
                                .child(preview)
                                .child(register("share-remove-image".into(), remove_media, None)),
                        )
                    }),
            )
            .when_some(draft.error.as_ref(), |surface, error| {
                surface.child(
                    div()
                        .text_sm()
                        .text_color(rgb(mix_color(palette().text, 0xff7a7a, 0.68)))
                        .child(error.clone()),
                )
            })
            .child(
                modal_footer()
                    .justify_between()
                    .flex_wrap()
                    .child(if draft.picking {
                        div()
                            .text_sm()
                            .text_color(rgb(palette().muted))
                            .child("Preparing attachment…")
                            .into_any_element()
                    } else {
                        register("share-attach".into(), add_media, None).into_any_element()
                    })
                    .child(send()),
            )
    }

    fn song_note_input(
        &self,
        draft: &ShareDraft,
        focused: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let input = &draft.note;
        let placeholder = input.value.is_empty();
        let text = StyledText::new(if placeholder {
            "What made you think of them?".into()
        } else {
            input.value.clone()
        })
        .with_highlights(input.selection().into_iter().map(|selection| {
            (
                selection,
                HighlightStyle {
                    background_color: Some(rgba(accent_rgba(0x62)).into()),
                    ..Default::default()
                },
            )
        }));
        let layout = text.layout().clone();
        let mouse_layout = layout.clone();
        let cursor = input.cursor;
        div()
            .id("share-note")
            .min_h(px(78.))
            .flex_shrink_0()
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(if focused {
                mix_color(palette().border, palette().accent, 0.48)
            } else {
                palette().border
            }))
            .bg(rgb(palette().card[0]))
            .text_sm()
            .line_height(px(19.))
            .text_color(rgb(if placeholder {
                palette().muted
            } else {
                palette().text
            }))
            .cursor(gpui::CursorStyle::IBeam)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, event: &gpui::MouseDownEvent, _, cx| {
                    if let Some(Dialog::SendSong(_, draft)) = &s.dialog {
                        let mut draft = draft.borrow_mut();
                        let cursor = mouse_layout
                            .index_for_position(event.position)
                            .unwrap_or_else(|i| i);
                        let cursor = draft
                            .note
                            .value
                            .floor_char_boundary(cursor.min(draft.note.value.len()));
                        draft.note.anchor = event
                            .modifiers
                            .shift
                            .then_some(draft.note.anchor.unwrap_or(draft.note.cursor));
                        draft.note.cursor = cursor;
                        cx.notify();
                    }
                }),
            )
            .child(
                div()
                    .id("share-note-scroll")
                    .h(px(76.))
                    .track_scroll(&draft.note_scroll)
                    .overflow_y_scroll()
                    .px_3()
                    .py_2()
                    .child(
                        div()
                            .relative()
                            .min_w_0()
                            .child(text)
                            .when(focused, |content| {
                                content.child(
                                    canvas(
                                        |_, _, _| {},
                                        move |_, _, window, _| {
                                            if let Some(position) =
                                                layout.position_for_index(cursor)
                                            {
                                                window.paint_quad(gpui::fill(
                                                    Bounds::new(
                                                        position + point(px(0.), px(2.)),
                                                        Size::new(px(1.5), px(15.)),
                                                    ),
                                                    rgb(palette().accent),
                                                ));
                                            }
                                        },
                                    )
                                    .absolute()
                                    .inset_0(),
                                )
                            }),
                    ),
            )
    }

    pub(in crate::ui) fn song_notification_row(
        &mut self,
        share: Arc<ReceivedShare>,
        window: &mut Window,
        cx: &mut Context<Self>,
        register: &impl Fn(ElementId, Stateful<Div>, &Context<Self>) -> Stateful<Div>,
    ) -> AnyElement {
        let song = &share.song;
        let Some(track) = song.track.playable() else {
            return Empty.into_any_element();
        };
        let cover = self.covers.get(&track, window, cx);
        let note = song
            .text
            .lines()
            .find(|line| !line.trim().is_empty())
            .map(str::to_owned)
            .or_else(|| {
                song.highlight
                    .map(|range| format!("Highlight at {}", highlight_label(range.start_ms)))
            })
            .or_else(|| {
                (!share.media.is_empty()).then(|| {
                    if share.media.bytes().starts_with(b"GIF8") {
                        "GIF attached"
                    } else {
                        "Image attached"
                    }
                    .into()
                })
            })
            .or_else(|| (!track.artist.is_empty()).then(|| track.artist.clone()));
        let peer = share.peer;
        let id = share.id;
        let open_id = ElementId::Name(format!("song-share-{}-{id}", peer.to_hex()).into());
        let dismiss_id =
            ElementId::Name(format!("dismiss-song-share-{}-{id}", peer.to_hex()).into());
        let focus_id = dismiss_id.clone();
        let open = div()
            .id(open_id.clone())
            .flex_1()
            .min_w_0()
            .h_full()
            .rounded(px(8.))
            .pl(px(9.))
            .pr(px(6.))
            .flex()
            .items_center()
            .gap(px(9.))
            .cursor_pointer()
            .hover(|style| style.bg(rgb(palette().hover)))
            .active(|style| style.bg(rgb(palette().active)))
            .child(cover_tile(cover, 43., 7.))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(text_px(11.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(palette().accent))
                                    .truncate()
                                    .child(format!("{} sent a song", share.sender)),
                            )
                            .child(notification_time(share.at)),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(track.title.clone()),
                    )
                    .children(note.map(|note| {
                        div()
                            .text_size(text_px(11.))
                            .text_color(rgb(palette().muted))
                            .truncate()
                            .child(note)
                    })),
            )
            .child(draw_icon(Icon::Forward, 14., rgb(palette().accent).into()))
            .on_click(cx.listener(move |s, _, _, cx| {
                s.dialog = Some(Dialog::ReceivedSong(share.clone()));
                cx.notify();
            }));
        let dismiss = icon_btn(
            dismiss_id.clone(),
            Icon::Close,
            13.,
            palette().muted,
            cx.listener(move |s, _, window, cx| {
                if s.dismiss_share_notification(peer, id, cx) {
                    s.dialog_keys.focus_after_dismiss(&focus_id, window);
                }
            }),
        )
        .rounded(px(7.))
        .flex_shrink_0()
        .tooltip(control_tooltip("Dismiss song notification"));
        notification_card()
            .gap(px(2.))
            .border_color(rgb(mix_color(palette().border, palette().accent, 0.18)))
            .bg(rgb(mix_color(palette().elevated, palette().accent, 0.065)))
            .child(register(open_id, open, cx))
            .child(register(dismiss_id, dismiss, cx))
            .into_any_element()
    }

    pub(in crate::ui) fn render_received_song(
        &self,
        share: &ReceivedShare,
        track: Track,
        cover: Option<artwork::CoverArt>,
        window: &Window,
        cx: &Context<Self>,
        register: &impl Fn(ElementId, Stateful<Div>, Option<usize>) -> Stateful<Div>,
    ) -> Stateful<Div> {
        let profile = self
            .library
            .data
            .social
            .contacts
            .get(&share.peer)
            .and_then(|contact| contact.profile.as_ref())
            .map(|(_, profile)| profile.as_ref());
        let close = register(
            "shared-song-close".into(),
            icon_btn(
                "shared-song-close",
                Icon::Close,
                17.,
                palette().muted,
                cx.listener(|s, _, _, cx| {
                    s.dialog = Some(Dialog::Notifications);
                    cx.notify();
                }),
            ),
            None,
        );
        let track_card = context_menu_header().child(share_track(&track, cover).flex_1());
        let highlight = share.song.highlight;
        let full_track = track.clone();
        let play = register(
            "shared-song-play".into(),
            share_button(
                "shared-song-play",
                Icon::Play,
                "Play song",
                highlight.is_none(),
                cx.listener(move |s, _, _, cx| {
                    if s.social.playback_locked() {
                        s.show_action_notice("The DJ controls playback in this room", cx);
                    } else {
                        s.play(full_track.clone());
                        s.dialog = None;
                    }
                    cx.notify();
                }),
            ),
            None,
        );
        let jump = highlight.map(|range| {
            register(
                "shared-song-highlight".into(),
                share_button(
                    "shared-song-highlight",
                    Icon::Play,
                    "Jump to highlight",
                    true,
                    cx.listener(move |s, _, _, cx| {
                        if s.social.playback_locked() {
                            s.show_action_notice("The DJ controls playback in this room", cx);
                        } else {
                            s.play_at(track.clone(), f64::from(range.start_ms) / 1_000.);
                            s.dialog = None;
                        }
                        cx.notify();
                    }),
                ),
                None,
            )
        });
        let width = (f32::from(window.viewport_size().width) / UI_SCALE - 68.).clamp(170., 448.);
        share_surface("received-song", window)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(modal_title("A song for you").flex_1())
                    .child(close),
            )
            .child(track_card)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(friends::avatar(profile, 26.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(share.sender.clone()),
                    ),
            )
            .when_some(highlight, |surface, range| {
                let waveform = share.song.waveform.clone();
                let duration = waveform.as_ref().map_or_else(
                    || {
                        share
                            .song
                            .track
                            .duration
                            .saturating_mul(1_000)
                            .max(range.end_ms)
                    },
                    |waveform| waveform.duration_ms,
                );
                surface.child(
                    div()
                        .py_1()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(div().text_sm().child(format!(
                            "Highlight · {}–{}",
                            highlight_label(range.start_ms),
                            highlight_label(range.end_ms),
                        )))
                        .child(highlight_timeline(
                            Some(range),
                            duration,
                            waveform,
                            None,
                            None,
                            true,
                        )),
                )
            })
            .when(
                !share.song.text.is_empty() || !share.media.is_empty(),
                |surface| {
                    surface.child(
                        div()
                            .id("received-song-message")
                            .min_h_0()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .when(!share.song.text.is_empty(), |content| {
                                content.child(
                                    div()
                                        .flex_shrink_0()
                                        .rounded(px(8.))
                                        .p_3()
                                        .bg(rgb(palette().card[0]))
                                        .text_size(text_px(15.))
                                        .line_height(px(21.))
                                        .child(share.song.text.clone()),
                                )
                            })
                            .when_some(self.share_attachment(250., width), |content, picture| {
                                content.child(
                                    div().flex_shrink_0().flex().justify_center().child(picture),
                                )
                            }),
                    )
                },
            )
            .child(
                modal_footer()
                    .flex_wrap()
                    .justify_end()
                    .child(play)
                    .children(jump),
            )
    }
}

enum AttachmentInput {
    File(std::path::PathBuf),
    Clipboard(gpui::Image),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlight_times_round_trip_and_require_a_valid_range() {
        for ms in [0, 3, 560, 62_025, 3_600_025, 86_400_000] {
            assert_eq!(highlight_time(&highlight_label(ms)), Some(ms));
        }
        assert_eq!(highlight_time("62.025"), Some(62_025));
        assert_eq!(highlight_time("60:00.025"), Some(3_600_025));
        for invalid in [
            "",
            "-1",
            "1:60",
            "1:60:00",
            "1:00:60",
            "1:12.1234",
            "1:12.5.0",
            "99999999",
        ] {
            assert_eq!(highlight_time(invalid), None);
        }
        let mut fields = [Input::default(), Input::default()];
        fields[0].set("1:00.5".into(), false);
        fields[1].set("1:02".into(), false);
        assert!(selected_highlight(&fields, 62_000).is_ok());
        assert!(selected_highlight(&fields, 0).is_ok());
        assert!(selected_highlight(&fields, 61_000).is_err());
        fields.reverse();
        assert!(selected_highlight(&fields, 62_000).is_err());
    }

    #[test]
    fn song_shares_without_highlights_keep_their_original_format() {
        let original = serde_json::json!({
            "track": {"video": "example1234", "title": "Song", "artist": "Artist", "duration": 120},
            "text": "A song for you",
        });
        let song: SongNote = serde_json::from_value(original.clone()).unwrap();
        assert_eq!(song.highlight, None);
        assert_eq!(serde_json::to_value(song).unwrap(), original);
    }
}
