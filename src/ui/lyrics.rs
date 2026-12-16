use super::{
    fonts::{THEATER_FONT_FAMILY, lyrics_font},
    *,
};
use crate::playback::lyrics::{
    Background, Blur, Look, LyricsFont, Morph, PaintedLyric, PrecomputedGlyph, PrecomputedLyric,
    Scene, ShapedLyric, TheaterNumberEdit, TheaterSettingsTab, Version,
};
use gpui::{Canvas, Font, LineLayout, Point, TextRun, size};
use std::{f32::consts::TAU, time::Instant};
use unicode_linebreak::linebreaks;
use unicode_segmentation::UnicodeSegmentation;

const THEATER_SETTINGS_WIDTH: f32 = 420.;
const THEATER_SETTINGS_MARGIN: f32 = 12.;

fn alpha_color(color: u32, alpha: f32) -> gpui::Rgba {
    rgba((color << 8) | (alpha.clamp(0., 1.) * 255.).round() as u32)
}

fn ease(value: f32) -> f32 {
    1. - (1. - value.clamp(0., 1.)).powi(3)
}

fn theater_lyric_metrics(
    font_size: u16,
    window_width: f32,
    pane_width: f32,
    synced: bool,
) -> (f32, f32, f32) {
    // Theater uses CSS pixels. Its breakpoint measures the lyrics pane and vw
    // measures the whole window. GPUI logical pixels are the corresponding unit.
    let compact = pane_width <= 760.;
    let size = f32::from(font_size.clamp(20, 72));
    let size = if !synced {
        (0.022 * window_width).clamp(24., 34.)
    } else if compact {
        size.min(0.10 * window_width)
    } else {
        size
    };
    let (left, right) = if compact {
        (28., 34.)
    } else {
        (
            (0.065 * window_width).clamp(40., 96.),
            (0.09 * window_width).clamp(48., 152.),
        )
    };
    (size, left, right)
}

struct TheaterWords {
    font_size: Pixels,
    line_height: Pixels,
    shift: Pixels,
    emphasis: f32,
    inactive: f32,
    glow: f32,
    capture: std::rc::Rc<std::cell::RefCell<Vec<PaintedLyric>>>,
    index: usize,
    active: bool,
    reveal: Option<(Instant, usize)>,
    insets: (f32, f32),
}

fn rebalance_lyric_end(
    text: &str,
    width: Pixels,
    font_size: Pixels,
    spacing: Pixels,
    lines: &mut Vec<(usize, Arc<LineLayout>)>,
    shape: &impl Fn(&str) -> Arc<LineLayout>,
) {
    let Some((last_start, last_line)) = lines.last() else {
        return;
    };
    let last_text = &text[*last_start..];
    let grapheme_count = |s: &str| {
        if s.is_ascii() {
            s.len()
        } else {
            s.graphemes(true).count()
        }
    };
    if lines.len() < 2
        || last_line.width + spacing * grapheme_count(last_text) >= width / 3.
        || linebreaks(last_text).count() > 1
    {
        return;
    }

    // Match the extension's text-wrap: pretty behavior. Chromium reconsiders
    // up to four rows when greedy wrapping leaves a short final word by itself.
    let first = lines.len().saturating_sub(4);
    let tail = &text[lines[first].0..];
    let breaks: Vec<_> = std::iter::once(0)
        .chain(linebreaks(tail).map(|(end, _)| end))
        .collect();
    if breaks.len() < 5 {
        return;
    }
    let mut scores = vec![(f32::INFINITY, 0); breaks.len()];
    scores[0].0 = 0.;
    let last = breaks.len() - 1;
    let line_cost = 4. * f32::from(width) * f32::from(font_size);
    for end in 1..=last {
        for start in (0..end).rev() {
            let part = tail[breaks[start]..breaks[end]].trim_matches(' ');
            let remaining = width - shape(part).width - spacing * grapheme_count(part);
            if remaining < gpui::px(0.) {
                break;
            }
            let raggedness = if end < last {
                f32::from(remaining).powi(2)
            } else if start + 1 == last {
                50_000.
            } else {
                0.
            };
            let score = scores[start].0 + raggedness + line_cost;
            if score < scores[end].0 {
                scores[end] = (score, start);
            }
        }
    }

    if !scores[last].0.is_finite() {
        return;
    }
    let mut balanced = Vec::new();
    let mut end = last;
    while end > 0 {
        let start = scores[end].1;
        let part = tail[breaks[start]..breaks[end]].trim_matches(' ');
        balanced.push((lines[first].0 + breaks[start], shape(part)));
        end = start;
    }
    if balanced.len() == lines.len() - first {
        lines.truncate(first);
        lines.extend(balanced.into_iter().rev());
    }
}

fn normalize_lyric_whitespace(text: &str) -> std::borrow::Cow<'_, str> {
    let bytes = text.as_bytes();
    if !bytes.is_empty()
        && !bytes[0].is_ascii_whitespace()
        && !bytes[bytes.len() - 1].is_ascii_whitespace()
        && !bytes
            .windows(2)
            .any(|w| w[0].is_ascii_whitespace() && w[1].is_ascii_whitespace())
        && !bytes.iter().any(|b| b.is_ascii_whitespace() && *b != b' ')
    {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    for word in text.split_ascii_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    std::borrow::Cow::Owned(out)
}

impl TheaterWords {
    fn shape(
        text: &str,
        width: Pixels,
        font_size: Pixels,
        font: Font,
        window: &Window,
    ) -> ShapedLyric {
        let text = normalize_lyric_whitespace(text);
        let spacing = font_size * -0.01;
        let shape = |text: &str| {
            let run = TextRun {
                len: text.len(),
                font: font.clone(),
                color: gpui::white(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            window
                .text_system()
                .layout_line(text, font_size, &[run], None)
        };
        let fits = |part: &str, line: &LineLayout| {
            let count = if part.is_ascii() {
                part.len()
            } else {
                part.graphemes(true).count()
            };
            line.width + spacing * count <= width
        };
        let full = shape(&text);
        let mut lines = vec![];
        if text.is_empty() || fits(&text, &full) {
            lines.push((0, full));
        } else {
            let mut start = 0;
            let mut broke_word = false;
            let breaks: Vec<usize> = linebreaks(&text).map(|(end, _)| end).collect();
            let mut break_cursor = 0usize;
            while start < text.len() {
                while break_cursor < breaks.len() && breaks[break_cursor] <= start {
                    break_cursor += 1;
                }
                let rem_breaks = &breaks[break_cursor..];
                let mut fitting: Option<(usize, std::sync::Arc<LineLayout>)> = None;
                if !rem_breaks.is_empty() {
                    let first_end = rem_breaks[0];
                    let first_part = text[start..first_end].trim_end_matches(' ');
                    let first_line = shape(first_part);
                    if fits(first_part, &first_line) {
                        fitting = Some((first_end, first_line));
                        let mut lo = 1usize;
                        let mut hi = rem_breaks.len();
                        if lo < hi {
                            let ratio =
                                (f32::from(width) / f32::from(full.width).max(1.0)).min(1.0);
                            let est_target = start + ((text.len() as f32 * ratio) as usize).max(1);
                            let mut mid = rem_breaks[lo..hi]
                                .partition_point(|&b| b < est_target)
                                .saturating_add(lo)
                                .min(hi - 1);
                            while lo < hi {
                                let cand_end = rem_breaks[mid];
                                let part = text[start..cand_end].trim_end_matches(' ');
                                let line = shape(part);
                                if fits(part, &line) {
                                    fitting = Some((cand_end, line));
                                    lo = mid + 1;
                                } else {
                                    hi = mid;
                                }
                                if lo < hi {
                                    mid = lo + (hi - lo) / 2;
                                }
                            }
                        }
                        if let Some((chosen_end, _)) = &fitting {
                            while break_cursor < breaks.len() && breaks[break_cursor] <= *chosen_end
                            {
                                break_cursor += 1;
                            }
                        }
                    }
                }
                let (end, line) = fitting.unwrap_or_else(|| {
                    // CSS overflow-wrap: anywhere, preserving composed characters.
                    broke_word = true;
                    let end = *rem_breaks.first().unwrap_or(&text.len());
                    let word = text[start..end].trim_end_matches(' ');
                    let mut fitting = None;
                    for (index, cluster) in word.grapheme_indices(true) {
                        let end = index + cluster.len();
                        let part = &word[..end];
                        let line = shape(part);
                        if fitting.is_some() && !fits(part, &line) {
                            break;
                        }
                        fitting = Some((start + end, line));
                    }
                    fitting.unwrap_or_else(|| (end, shape(word)))
                });
                lines.push((start, line));
                start = end + text[end..].bytes().take_while(|byte| *byte == b' ').count();
            }
            if !broke_word {
                rebalance_lyric_end(&text, width, font_size, spacing, &mut lines, &shape);
            }
        }
        let mut row_baselines = Vec::with_capacity(lines.len());
        let glyph_count = lines
            .iter()
            .flat_map(|(_, line)| &line.runs)
            .map(|run| run.glyphs.len())
            .sum();
        let mut glyphs = Vec::with_capacity(glyph_count);
        for (row, (_, line)) in lines.iter().enumerate() {
            row_baselines.push((line.ascent - line.descent) * 0.5);
            let mut previous = None;
            let mut tracking = -spacing;
            let row = row as u16;
            for run in &line.runs {
                for glyph in &run.glyphs {
                    if previous != Some(glyph.index) {
                        tracking += spacing;
                        previous = Some(glyph.index);
                    }
                    glyphs.push(PrecomputedGlyph {
                        row,
                        x: glyph.position.x + tracking,
                        font_id: run.font_id,
                        glyph_id: glyph.id,
                        is_emoji: glyph.is_emoji,
                    });
                }
            }
        }
        std::rc::Rc::new(PrecomputedLyric {
            line_count: lines.len(),
            row_baselines,
            glyphs,
        })
    }

    fn render(self, lyric: ShapedLyric) -> Canvas<()> {
        let height = self.line_height * lyric.line_count;
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let mask = window.content_mask().bounds;
                if bounds.bottom() + gpui::px(10.) < mask.top()
                    || bounds.top() - gpui::px(10.) > mask.bottom()
                {
                    return;
                }
                let color = window.text_style().color;
                self.capture.borrow_mut().push(PaintedLyric {
                    active: self.active,
                    bounds,
                    viewport: mask,
                    lyric: std::rc::Rc::clone(&lyric),
                    font_size: self.font_size,
                    line_height: self.line_height,
                    alpha: color.a,
                });
                if let Some((since, first)) = self.reveal {
                    let elapsed = since.elapsed().as_secs_f32() * 1000.;
                    let rank = self.index.abs_diff(first);
                    let mapped = (first..first + 3).contains(&self.index);
                    let delay = if mapped {
                        rank as f32 * 32.
                    } else {
                        180. + rank.min(6) as f32 * 28.
                    };
                    let duration = if mapped { 700. } else { 400. };
                    let t = ((elapsed - delay) / duration).clamp(0., 1.);
                    if t < 1. {
                        let target = PaintedLyric {
                            active: self.active,
                            bounds,
                            viewport: mask,
                            lyric: std::rc::Rc::clone(&lyric),
                            font_size: self.font_size,
                            line_height: self.line_height,
                            alpha: color.a,
                        };
                        let bar = lyric_bar(mask, self.insets, rank.min(2));
                        let motion = lyric_curve(t, 0.22, 0.7, 0.18, 1.);
                        let origin = if mapped {
                            bar.origin + (bounds.origin - bar.origin) * motion
                        } else {
                            bounds.origin
                        };
                        if mapped {
                            let rect = Bounds {
                                origin,
                                size: bar.size
                                    + (bounds.size - bar.size).map(|value| value * motion),
                            };
                            paint_lyric_bar(rect, 1. - motion, t, window);
                        }
                        let opacity = if mapped {
                            if t < 0.24 {
                                t * 0.5
                            } else {
                                0.12 + 0.88 * ((t - 0.24) / 0.58).clamp(0., 1.)
                            }
                        } else {
                            motion
                        };
                        if let Some(snapshot) = self.capture.borrow_mut().last_mut() {
                            snapshot.bounds.origin = origin;
                            snapshot.alpha *= opacity;
                        }
                        let clip = if mapped {
                            Some(gpui::ContentMask {
                                bounds: Bounds {
                                    origin,
                                    size: bar.size
                                        + (bounds.size - bar.size).map(|value| value * motion),
                                },
                            })
                        } else {
                            None
                        };
                        window.with_content_mask(clip, |window| {
                            paint_morph_words(&target, origin, opacity, 8. * (1. - motion), window);
                        });
                        return;
                    }
                }
                let paint_pass = |dx, dy, color, effect: bool, window: &mut Window| {
                    let origin = bounds.origin + point(gpui::px(dx), self.shift + gpui::px(dy));
                    let mut cached_row = u16::MAX;
                    let mut baseline = gpui::px(0.);
                    for glyph in &lyric.glyphs {
                        if glyph.row != cached_row {
                            cached_row = glyph.row;
                            let row_idx = usize::from(cached_row);
                            baseline = origin.y
                                + self.line_height * row_idx
                                + self.line_height * 0.5
                                + lyric.row_baselines[row_idx];
                        }
                        let pos = point(origin.x + glyph.x, baseline);
                        if glyph.is_emoji {
                            if !effect {
                                let _ = window.paint_emoji(
                                    pos,
                                    glyph.font_id,
                                    glyph.glyph_id,
                                    self.font_size,
                                );
                            }
                        } else {
                            let _ = window.paint_glyph(
                                pos,
                                glyph.font_id,
                                glyph.glyph_id,
                                self.font_size,
                                color,
                            );
                        }
                    }
                };
                let has_emoji = lyric.glyphs.iter().any(|glyph| glyph.is_emoji);
                let mut paint = |dx, dy, color, effect: bool| {
                    if has_emoji && !effect {
                        paint_pass(dx, dy, color, effect, window);
                    } else {
                        // All glyphs in this pass share one color. Preserve the
                        // order of the shadow, glow and foreground passes.
                        window.paint_layer(bounds.dilate(gpui::px(10.)), |window| {
                            paint_pass(dx, dy, color, effect, window);
                        });
                    }
                };
                let shadow = self.inactive + (1. - self.inactive) * self.emphasis;
                let shadow_alpha = shadow * 0.34;
                if (shadow_alpha * 255.).round() > 0. {
                    let shadow_color: gpui::Hsla = alpha_color(0, shadow_alpha).into();
                    paint(0., 2.0, shadow_color, true);
                }
                if self.glow > 0. && self.emphasis > 0.02 {
                    let glow_alpha = self.glow * shadow * 0.055;
                    if (glow_alpha * 255.).round() > 0. {
                        let glow_color: gpui::Hsla = alpha_color(0xffffff, glow_alpha).into();
                        for (x, y) in [(-2.2, 0.), (2.2, 0.)] {
                            paint(x, y, glow_color, true);
                        }
                    }
                }
                paint(0., 0., color, false);
            },
        )
        .w_full()
        .h(height)
    }
}

fn progress(since: Instant, duration: u16) -> f32 {
    if duration == 0 {
        1.
    } else {
        ease(since.elapsed().as_secs_f32() * 1000. / f32::from(duration))
    }
}

fn visible_lyrics(
    offsets: &[Pixels],
    top: Pixels,
    scroll: &gpui::ScrollHandle,
) -> std::ops::Range<usize> {
    let viewport_top = -scroll.offset().y - top;
    let viewport_bottom = viewport_top + scroll.bounds().size.height.max(gpui::px(200.));
    let count = offsets.len() - 1;
    let first = offsets
        .partition_point(|offset| *offset <= viewport_top)
        .saturating_sub(3)
        .min(count);
    let last = (offsets.partition_point(|offset| *offset < viewport_bottom) + 2).min(count);
    first..last.max(first)
}

// The extension uses these two CSS curves for the word/bar handoff.
fn lyric_curve(t: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
    let bezier = |u: f32, a: f32, b: f32| {
        3. * (1. - u).powi(2) * u * a + 3. * (1. - u) * u * u * b + u.powi(3)
    };
    let (mut low, mut high) = (0., 1.);
    for _ in 0..12 {
        let mid = (low + high) * 0.5;
        if bezier(mid, x1, x2) < t {
            low = mid;
        } else {
            high = mid;
        }
    }
    bezier((low + high) * 0.5, y1, y2)
}

fn lyric_bar(viewport: Bounds<Pixels>, insets: (f32, f32), index: usize) -> Bounds<Pixels> {
    let width = (f32::from(viewport.size.width) - insets.0 - insets.1).clamp(0., 520.);
    Bounds::new(
        viewport.origin
            + point(
                gpui::px(insets.0),
                viewport.size.height * 0.5 + gpui::px(40. + index as f32 * 30.),
            ),
        size(gpui::px(width * [0.88, 1., 0.64][index]), gpui::px(12.)),
    )
}

fn paint_lyric_bar(bounds: Bounds<Pixels>, opacity: f32, phase: f32, window: &mut Window) {
    window.paint_quad(
        gpui::fill(bounds, alpha_color(0xffffff, 0.045 * opacity)).corner_radii(gpui::px(20.)),
    );
    let half = bounds.size.width * 0.35;
    let center = bounds.origin.x + bounds.size.width * (phase.rem_euclid(1.) * 2. - 0.5);
    window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
        for (start, from, to) in [(center - half, 0., 0.085), (center, 0.085, 0.)] {
            let stripe = Bounds::new(
                point(start, bounds.origin.y),
                size(half, bounds.size.height),
            );
            window.paint_quad(gpui::fill(
                stripe,
                linear_gradient(
                    90.,
                    linear_color_stop(alpha_color(0xffffff, from * opacity), 0.),
                    linear_color_stop(alpha_color(0xffffff, to * opacity), 1.),
                ),
            ));
        }
    });
}

fn paint_morph_words(
    row: &PaintedLyric,
    origin: Point<Pixels>,
    opacity: f32,
    blur: f32,
    window: &mut Window,
) {
    if opacity <= 0.001 {
        return;
    }
    // GPUI paints cached glyph masks rather than CSS filters. A small fixed set
    // of soft taps keeps the dissolve bounded without reshaping or rasterizing text.
    let soft = blur > 0.5;
    let taps: &[(f32, f32)] = if soft {
        &[(0., 0.), (-0.55, 0.), (0.55, 0.), (0., -0.55), (0., 0.55)]
    } else {
        &[(0., 0.)]
    };
    for &(dx, dy) in taps {
        let color = alpha_color(0xffffff, row.alpha * opacity / taps.len() as f32).into();
        for glyph in &row.lyric.glyphs {
            let r = usize::from(glyph.row);
            let position = origin
                + point(
                    glyph.x + gpui::px(dx * blur),
                    row.line_height * (r as f32 + 0.5)
                        + row.lyric.row_baselines[r]
                        + gpui::px(dy * blur),
                );
            if glyph.is_emoji {
                if dx == 0. && dy == 0. && opacity > 0.5 {
                    let _ =
                        window.paint_emoji(position, glyph.font_id, glyph.glyph_id, row.font_size);
                }
            } else {
                let _ = window.paint_glyph(
                    position,
                    glyph.font_id,
                    glyph.glyph_id,
                    row.font_size,
                    color,
                );
            }
        }
    }
}

fn theater_button(
    id: impl Into<ElementId>,
    name: impl Into<SharedString>,
    active: bool,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .h(even_px(28.))
        .px_3()
        .rounded_full()
        .border_1()
        .border_color(if active {
            alpha_color(palette().accent, 0.55)
        } else {
            alpha_color(0xffffff, 0.08)
        })
        .flex()
        .items_center()
        .flex_shrink_0()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .bg(if active {
            alpha_color(palette().accent, 0.22)
        } else {
            alpha_color(0xffffff, 0.06)
        })
        .text_color(if active {
            rgb(palette().text)
        } else {
            alpha_color(palette().text, 0.80)
        })
        .hover(|el| {
            el.bg(if active {
                alpha_color(palette().accent, 0.30)
            } else {
                alpha_color(0xffffff, 0.12)
            })
            .border_color(if active {
                alpha_color(palette().accent, 0.72)
            } else {
                alpha_color(0xffffff, 0.16)
            })
            .text_color(rgb(palette().text))
        })
        .cursor_pointer()
        .on_click(click)
        .child(name.into())
}

fn theater_bar_button(
    id: impl Into<ElementId>,
    active: bool,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    keyboard_control(div().id(id))
        .h(even_px(26.))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .bg(if active {
            alpha_color(palette().accent, 0.22)
        } else {
            alpha_color(0x000000, 0.0)
        })
        .hover(|el| {
            el.bg(if active {
                alpha_color(palette().accent, 0.30)
            } else {
                alpha_color(0xffffff, 0.10)
            })
            .text_color(rgb(palette().text))
        })
        .cursor_pointer()
        .on_click(click)
}

fn theater_bar_pill(
    id: impl Into<ElementId>,
    name: impl Into<SharedString>,
    active: bool,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    theater_bar_button(id, active, click)
        .px(px(10.))
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(if active {
            rgb(palette().text)
        } else {
            alpha_color(palette().text, 0.74)
        })
        .child(name.into())
}

fn theater_bar_icon(
    id: impl Into<ElementId>,
    kind: Icon,
    sz: f32,
    active: bool,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    theater_bar_button(id, active, click)
        .w(even_px(26.))
        .child(draw_icon(
            kind,
            sz,
            if active {
                rgb(palette().accent).into()
            } else {
                alpha_color(palette().text, 0.76).into()
            },
        ))
}

fn theater_icon_button(
    id: impl Into<ElementId>,
    kind: Icon,
    sz: f32,
    active: bool,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    keyboard_control(div().id(id))
        .size(even_px(32.))
        .rounded_full()
        .border_1()
        .border_color(if active {
            alpha_color(palette().accent, 0.50)
        } else {
            alpha_color(0xffffff, 0.07)
        })
        .bg(if active {
            alpha_color(palette().accent, 0.20)
        } else {
            alpha_color(palette().panel, 0.34)
        })
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .cursor_pointer()
        .hover(|el| {
            el.bg(if active {
                alpha_color(palette().accent, 0.28)
            } else {
                alpha_color(palette().panel, 0.52)
            })
            .border_color(if active {
                alpha_color(palette().accent, 0.68)
            } else {
                alpha_color(0xffffff, 0.14)
            })
        })
        .child(draw_icon(
            kind,
            sz,
            if active {
                rgb(palette().accent).into()
            } else {
                alpha_color(palette().text, 0.78).into()
            },
        ))
        .on_click(click)
}

struct TheaterTooltip(&'static str, &'static str);

fn tooltip_lines(text: &str, width: Pixels, measure: impl Fn(&str) -> Pixels) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut remaining = text.trim();
    while measure(remaining) > width {
        let mut last_fit = None;
        let mut balanced = None;
        let mut smallest_gap = f32::INFINITY;
        // Balance the last two lines at word boundaries when both can fit.
        for (index, _) in remaining.match_indices(char::is_whitespace) {
            let first = remaining[..index].trim_end();
            let rest = remaining[index..].trim_start();
            let first_width = measure(first);
            if first_width > width {
                break;
            }
            last_fit = Some((first, rest));
            let rest_width = measure(rest);
            let gap = f32::from(first_width - rest_width).abs();
            if rest_width <= width && gap < smallest_gap {
                smallest_gap = gap;
                balanced = Some((first, rest));
            }
        }
        let Some((first, rest)) = balanced.or(last_fit) else {
            break;
        };
        lines.push(first);
        remaining = rest;
    }
    lines.push(remaining);
    lines
}

impl Render for TheaterTooltip {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let padding = gpui::px(10.);
        let horizontal_inset = (padding + gpui::px(1.)) * 2.;
        let max_width = (window.viewport_size().width - gpui::px(20.)).min(gpui::px(340.));
        let text_width_limit = (max_width - horizontal_inset).max(gpui::px(1.));
        let measure = |text: &str, size, weight| {
            let style = gpui::TextStyle {
                font_family: THEATER_FONT_FAMILY.into(),
                font_weight: weight,
                ..Default::default()
            };
            window
                .text_system()
                .shape_line(
                    SharedString::new(text),
                    size,
                    &[style.to_run(text.len())],
                    None,
                )
                .width
        };
        let measure_body = |text: &str| measure(text, text_px(15.), FontWeight::NORMAL);
        let width = measure(self.0, text_px(16.), FontWeight::SEMIBOLD)
            .max(measure_body(self.1))
            .ceil()
            .min(text_width_limit);
        let body = tooltip_lines(self.1, width, measure_body).join("\n");
        let tooltip = div()
            .w(width + horizontal_inset)
            .p(padding)
            .rounded(gpui::px(8.))
            .bg(rgb(palette().modal))
            .border_1()
            .border_color(rgb(palette().outline))
            .shadow_md()
            .flex()
            .flex_col()
            .gap(gpui::px(3.))
            .font_family(THEATER_FONT_FAMILY)
            .text_color(rgb(palette().text))
            .child(
                div()
                    .truncate()
                    .text_size(text_px(16.))
                    .line_height(even_px(22.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.0),
            )
            .child(
                div()
                    .whitespace_nowrap()
                    .text_size(text_px(15.))
                    .line_height(even_px(20.))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(rgb(palette().muted))
                    .child(body),
            );
        motion::reveal(
            "theater-tooltip",
            tooltip,
            !window.interactive_style_animations_enabled(),
        )
    }
}

fn theater_help_label(label: &'static str, description: &'static str) -> Stateful<Div> {
    div()
        .id(SharedString::from(format!("lyric-help-{label}")))
        .min_w_0()
        .flex()
        .items_center()
        .gap(gpui::px(4.))
        .tooltip(theater_tooltip(label, description))
        .child(div().min_w_0().truncate().child(label))
        .child(draw_icon(Icon::Help, 12., rgb(palette().muted).into()))
}

fn theater_tooltip(
    title: &'static str,
    description: &'static str,
) -> impl Fn(&mut Window, &mut App) -> AnyView {
    move |_, cx| cx.new(|_| TheaterTooltip(title, description)).into()
}

fn theater_reset_button(id: &'static str, cx: &Context<Desk>) -> Stateful<Div> {
    home::section_tab(
        id,
        "Restore default",
        false,
        cx.listener(|s, _, _, cx| {
            s.edit(|lib| {
                lib.lyrics.look = Look::default();
                Ok(())
            });
            cx.notify();
        }),
    )
    .h(px(28.))
    .whitespace_nowrap()
    .tooltip(theater_tooltip(
        "Restore default",
        "Return to the default Aurora look.",
    ))
}

fn preview_lyrics(look: Look, font: LyricsFont, large: bool) -> Div {
    let size = if large {
        (f32::from(look.font_size) * 0.44).clamp(10., 27.)
    } else {
        (f32::from(look.font_size) * 0.25).clamp(8., 15.)
    };
    let inactive = 0.18 + 0.72 * f32::from(look.inactive_opacity.min(100)) / 100.;
    let glow = if look.ambient_text {
        f32::from(look.glow.min(200)) / 200.
    } else {
        0.
    };
    let sample_line = |line, active| {
        div()
            .text_size(text_px(if active { size } else { size * 0.75 }))
            .line_height(even_px(if active { size * 1.24 } else { size * 0.98 }))
            .font(lyrics_font(
                font,
                if active {
                    FontWeight::BOLD
                } else {
                    FontWeight::MEDIUM
                },
            ))
            .text_color(alpha_color(0xffffff, if active { 0.97 } else { inactive }))
            .truncate()
            .child(line)
    };
    div()
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .justify_center()
        .px(px(if large { 17. } else { 8. }))
        .bg(linear_gradient(
            90.,
            linear_color_stop(alpha_color(palette().shell, 0.55 - glow * 0.18), 0.),
            linear_color_stop(alpha_color(palette().shell, 0.03), 1.),
        ))
        .when(look.lines_before > 0, |el| {
            el.child(sample_line("Past the last light", false))
        })
        .child(sample_line("The city fades", true))
        .when(look.lines_after > 0, |el| {
            el.child(sample_line("We keep moving", false))
        })
}

fn current_look_preview(
    artwork: Option<&artwork::TheaterArtwork>,
    look: Look,
    font: LyricsFont,
) -> Div {
    home::inset_surface()
        .overflow_hidden()
        .child(
            div()
                .relative()
                .h(px(96.))
                .overflow_hidden()
                .child(backdrop(artwork, look, 0.72, [0., 0.], 1., 0., true))
                .child(preview_lyrics(look, font, true)),
        )
        .child(
            div()
                .px_3()
                .py_1()
                .flex()
                .justify_between()
                .items_center()
                .text_size(text_px(14.))
                .line_height(even_px(19.))
                .child(
                    theater_help_label("Preview", "Hover over a preset to see what changes.")
                        .text_color(rgb(palette().muted)),
                )
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(look.preset_name().unwrap_or("Custom")),
                ),
        )
}

fn preview_tile(
    id: impl Into<ElementId>,
    (title, description): (&'static str, &'static str),
    artwork: Option<&artwork::TheaterArtwork>,
    look: Look,
    lyric_font: Option<LyricsFont>,
    selected: bool,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    keyboard_control(home::inset_surface().id(id))
        .h_full()
        .min_w_0()
        .p_1()
        .when(selected, |el| {
            el.border_color(rgba(accent_rgba(0x60)))
                .bg(rgba(accent_rgba(0x16)))
        })
        .cursor_pointer()
        .hover(|el| {
            el.border_color(rgba(accent_rgba(0x59)))
                .bg(rgb(palette().hover))
        })
        .tooltip(theater_tooltip(title, description))
        .on_click(click)
        .child(
            div()
                .relative()
                .h(px(if lyric_font.is_some() { 54. } else { 40. }))
                .overflow_hidden()
                .rounded(px(5.))
                .child(backdrop(artwork, look, 0.72, [0., 0.], 1., 0., true))
                .when_some(lyric_font, |el, font| {
                    el.child(preview_lyrics(look, font, false))
                }),
        )
        .child(
            div()
                .h(even_px(24.))
                .px(gpui::px(4.))
                .flex()
                .items_center()
                .justify_between()
                .gap_1()
                .text_size(text_px(14.))
                .line_height(even_px(19.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(if selected {
                    palette().accent
                } else {
                    palette().text
                }))
                .child(div().min_w_0().truncate().child(title))
                .child(
                    div()
                        .size(even_px(14.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(selected, |el| {
                            el.child(draw_icon(Icon::Check, 12., rgb(palette().accent).into()))
                        }),
                ),
        )
}

fn theater_settings_section(title: &'static str, controls: Div) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .truncate()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(palette().heading))
                .child(title),
        )
        .child(controls)
}

fn settings_row(label: &'static str, help: &'static str) -> Div {
    home::inset_surface()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .px_2p5()
        .py_1p5()
        .child(
            theater_help_label(label, help)
                .flex_shrink_0()
                .max_w(relative(0.5))
                .text_size(text_px(15.))
                .line_height(even_px(20.))
                .font_weight(FontWeight::MEDIUM),
        )
}

fn number_text(value: i32, units_per_value: i32) -> String {
    if units_per_value == 1 {
        value.to_string()
    } else {
        format!("{:.3}", f64::from(value) / f64::from(units_per_value))
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    }
}

fn set_number(
    label: &'static str,
    help: &'static str,
    value: i32,
    range: std::ops::RangeInclusive<i32>,
    step: i32,
    (suffix, units_per_value): (&'static str, i32),
    set: impl Fn(&mut Desk, i32) + Clone + 'static,
    number_edit: Option<&TheaterNumberEdit>,
    dragging: bool,
    cx: &mut Context<Desk>,
) -> Stateful<Div> {
    let (min, max) = range.into_inner();
    let edit = number_edit.filter(|edit| edit.label == label);
    let value_text = number_text(value, units_per_value);
    let fraction = ((value.clamp(min, max) - min) as f32 / (max - min).max(1) as f32).clamp(0., 1.);
    let bounds = std::rc::Rc::new(std::cell::Cell::<Option<Bounds<Pixels>>>::new(None));
    let measured = bounds.clone();
    let bounds_down = bounds.clone();
    let bounds_move = bounds.clone();
    let apply_x = move |s: &mut Desk,
                        x: Pixels,
                        bounds: &std::cell::Cell<Option<Bounds<Pixels>>>,
                        set: &dyn Fn(&mut Desk, i32)| {
        if let Some(bounds) = bounds.get() {
            let val = f64::from(min) + ratio_for_x(bounds, x) * f64::from(max - min);
            set(
                s,
                ((val / f64::from(step)).round() as i32 * step).clamp(min, max),
            );
        }
    };
    let set_down = set.clone();
    let set_move = set.clone();
    let step_button = |direction: i32| {
        let set = set.clone();
        div()
            .id(SharedString::from(format!(
                "lyric-step-{label}-{direction}"
            )))
            .size(even_px(24.))
            .flex_shrink_0()
            .rounded(px(5.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|el| el.bg(rgb(palette().hover)))
            .on_click(cx.listener(move |s, _, _, cx| {
                set(s, (value + direction * step).clamp(min, max));
                cx.notify();
            }))
            .child(
                div()
                    .relative()
                    .size(gpui::px(10.))
                    .child(
                        div()
                            .absolute()
                            .top(gpui::px(4.))
                            .left_0()
                            .w_full()
                            .h(gpui::px(2.))
                            .bg(rgb(palette().muted)),
                    )
                    .when(direction > 0, |el| {
                        el.child(
                            div()
                                .absolute()
                                .top_0()
                                .left(gpui::px(4.))
                                .h_full()
                                .w(gpui::px(2.))
                                .bg(rgb(palette().muted)),
                        )
                    }),
            )
    };
    let clear_drag = || {
        cx.listener(move |s, _, _, cx| {
            if s.settings_slider_drag == Some(label) {
                s.settings_slider_drag = None;
                cx.notify();
            }
        })
    };
    let value_field = div()
        .id("lyric-edit-value")
        .min_w(gpui::px(38.))
        .h(even_px(24.))
        .px(gpui::px(3.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(gpui::px(5.))
        .border_1()
        .border_color(rgba(0x00000000))
        .text_color(rgb(palette().muted))
        .cursor_text()
        .when(edit.is_none(), |el| {
            let apply = set.clone();
            let initial = value_text.clone();
            el.hover(|el| el.bg(rgb(palette().hover)).text_color(rgb(palette().text)))
                .tooltip(theater_tooltip(
                    label,
                    "Click to type a value, then press Enter.",
                ))
                .on_click(cx.listener(move |s, _, window, cx| {
                    s.focus.focus(window);
                    s.close_search();
                    s.theater.offset_input = None;
                    let mut input = Input::default();
                    input.set(initial.clone(), true);
                    s.theater.number_edit = Some(TheaterNumberEdit {
                        label,
                        input,
                        range: (min, max),
                        units_per_value,
                        suffix,
                        invalid: false,
                        apply: Box::new(apply.clone()),
                    });
                    cx.notify();
                }))
                .child(
                    div()
                        .text_size(text_px(14.))
                        .line_height(even_px(19.))
                        .font_weight(FontWeight::MEDIUM)
                        .whitespace_nowrap()
                        .child(format!("{value_text}{suffix}")),
                )
        })
        .when_some(edit, |el, edit| {
            el.max_w(gpui::px(64.))
                .bg(rgb(palette().elevated))
                .border_color(rgb(if edit.invalid {
                    0xff8787
                } else {
                    palette().accent
                }))
                .on_mouse_down_out(cx.listener(move |s, _, _, cx| {
                    if s.theater
                        .number_edit
                        .as_ref()
                        .is_some_and(|edit| edit.label == label)
                    {
                        s.theater.number_edit = None;
                        cx.notify();
                    }
                }))
                .child(input_display(&edit.input, true, ""))
        });
    let row = settings_row(label, help)
        .id(SharedString::from(format!("lyric-value-{label}")))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .max_w(relative(0.55))
                .flex()
                .items_center()
                .gap_1()
                .child(
                    settings_slider(
                        SharedString::from(format!("lyric-slider-{label}")),
                        value,
                        min..=max,
                        step,
                        set.clone(),
                        cx,
                    )
                    .relative()
                    .flex_1()
                    .min_w(px(26.))
                    .h(even_px(24.))
                    .mx_1()
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, event: &gpui::MouseDownEvent, _, cx| {
                            s.settings_slider_drag = Some(label);
                            apply_x(s, event.position.x, &bounds_down, &set_down);
                            cx.notify();
                        }),
                    )
                    .on_mouse_move(cx.listener(move |s, event: &gpui::MouseMoveEvent, _, cx| {
                        if s.settings_slider_drag == Some(label) {
                            if event.dragging() {
                                apply_x(s, event.position.x, &bounds_move, &set_move);
                                cx.notify();
                            } else {
                                s.settings_slider_drag = None;
                                cx.notify();
                            }
                        }
                    }))
                    .on_mouse_up(MouseButton::Left, clear_drag())
                    .on_mouse_up_out(MouseButton::Left, clear_drag())
                    .child(
                        canvas(
                            move |bounds, _, _| measured.set(Some(bounds)),
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .child(motion::animate_value(
                        "slider-position",
                        fraction,
                        dragging,
                        |fraction| {
                            div()
                                .relative()
                                .w_full()
                                .h(gpui::px(2.))
                                .rounded_full()
                                .bg(rgb(palette().outline))
                                .child(
                                    div()
                                        .h_full()
                                        .w(relative(fraction))
                                        .rounded_full()
                                        .bg(rgb(palette().accent)),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .left(relative(fraction))
                                        .top(gpui::px(-3.))
                                        .ml(gpui::px(-4.))
                                        .size(gpui::px(8.))
                                        .rounded_full()
                                        .bg(rgb(palette().accent))
                                        .shadow_xs(),
                                )
                                .into_any_element()
                        },
                    )),
                )
                .child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .rounded(px(6.))
                        .bg(rgb(palette().panel))
                        .child(step_button(-1))
                        .child(value_field)
                        .child(step_button(1)),
                ),
        );
    div()
        .id(SharedString::from(format!("lyric-number-{label}")))
        .flex()
        .flex_col()
        .child(row)
        .when(edit.is_some_and(|edit| edit.invalid), |el| {
            let min = number_text(min, units_per_value);
            let max = number_text(max, units_per_value);
            let instruction = if units_per_value == 1 {
                "Enter a whole number"
            } else {
                "Use up to 3 decimal places"
            };
            el.child(
                div()
                    .px_2()
                    .text_size(text_px(14.))
                    .line_height(even_px(19.))
                    .text_color(rgb(0xff8787))
                    .child(format!("{instruction} ({min} to {max}{suffix}).")),
            )
        })
}

impl Desk {
    fn edit_lyric_look(&mut self, update: impl FnOnce(&mut Look)) {
        self.edit(|library| {
            update(&mut library.lyrics.look);
            library.lyrics.custom_look = Some(library.lyrics.look);
            Ok(())
        });
    }

    pub(super) fn lyrics_settings_controls(
        &self,
        wide: bool,
        tab: Option<TheaterSettingsTab>,
        cx: &mut Context<Self>,
    ) -> Div {
        let in_theater = tab.is_some();
        let prefs = &self.library.data.lyrics;
        let look = prefs.look;
        let lyric_font = prefs.font;
        let preset = look.preset_name();
        let mut presets = Vec::new();
        for (name, snapshot) in Look::presets()
            .into_iter()
            .filter(|_| tab.is_none_or(|tab| tab == TheaterSettingsTab::Presets))
        {
            let hint = match name {
                "Balanced" => "Soft album artwork with a steady drift and an audio pulse.",
                "Vivid" => "Brighter artwork, stronger glow, and faster motion.",
                "Minimal" => "A still, softly blurred backdrop with restrained lyric styling.",
                _ => "Larger lyrics on a still, darker backdrop.",
            };
            presets.push(
                preview_tile(
                    SharedString::from(format!("theater-preset-{name}")),
                    (name, hint),
                    self.theater.artwork.as_ref(),
                    snapshot,
                    Some(lyric_font),
                    preset == Some(name),
                    cx.listener(move |s, _, _, cx| {
                        s.edit(|lib| {
                            lib.lyrics.look = snapshot;
                            Ok(())
                        });
                        cx.notify();
                    }),
                )
                .into_any_element(),
            );
        }
        let mut presets_body = home::shelf(presets, if in_theater || !wide { 2 } else { 4 }, 6.);
        if let Some(custom) = prefs
            .custom_look
            .filter(|custom| custom.preset_name().is_none())
        {
            presets_body = presets_body.child(
                div().flex().child(
                    home::section_tab(
                        "theater-custom",
                        "Custom",
                        look == custom,
                        cx.listener(move |s, _, _, cx| {
                            s.edit(|lib| {
                                lib.lyrics.look = custom;
                                Ok(())
                            });
                            cx.notify();
                        }),
                    )
                    .tooltip(theater_tooltip(
                        "Custom",
                        "Reapply your most recent custom Theatre look.",
                    )),
                ),
            );
        }

        let mini = prefs.mini;
        let reduced = prefs.reduce_motion;
        let offset = prefs.offset_ms;

        let general_controls = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                settings_row(
                    "Player bar lyrics",
                    "Show the current and next lyric above the player bar.",
                )
                .child(switch_pill(
                    "setting-mini-lyrics",
                    mini,
                    cx.listener(|s, _, _, cx| {
                        s.edit(|lib| {
                            lib.lyrics.mini = !lib.lyrics.mini;
                            Ok(())
                        });
                        cx.notify();
                    }),
                )),
            )
            .child(
                settings_row(
                    "Reduce motion",
                    "Turn off interface animations, including animated artwork and lyric transitions.",
                )
                .child(switch_pill(
                    "setting-lyric-motion",
                    reduced,
                    cx.listener(|s, _, _, cx| {
                        s.edit(|lib| {
                            lib.lyrics.reduce_motion = !lib.lyrics.reduce_motion;
                            Ok(())
                        });
                        cx.notify();
                    }),
                )),
            )
            .child(set_number(
                "Default timing offset",
                "Shift when synced lyrics appear. Positive values delay the lyrics.",
                offset,
                -300_000..=300_000,
                100,
                (" s", 1000),
                |s, v| {
                    s.edit(|lib| {
                        lib.lyrics.offset_ms = v;
                        Ok(())
                    });
                },
                self.theater.number_edit.as_ref(),
                self.settings_slider_drag == Some("Default timing offset"),
                cx,
            ))
            .when(!in_theater, |el| {
                el.child(
                    div()
                        .pt_1()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(pill_btn(
                            "theater-advanced",
                            if self.theater.advanced {
                                "Hide advanced appearance"
                            } else {
                                "Advanced appearance"
                            },
                            self.theater.advanced,
                            cx.listener(|s, _, _, cx| {
                                s.theater.advanced = !s.theater.advanced;
                                cx.notify();
                            }),
                        ))
                        .child(theater_reset_button("theater-reset-top", cx)),
                )
            });

        if tab == Some(TheaterSettingsTab::Presets) {
            return div()
                .flex()
                .flex_col()
                .gap_3()
                .child(current_look_preview(
                    self.theater.artwork.as_ref(),
                    look,
                    lyric_font,
                ))
                .child(presets_body)
                .child(theater_settings_section("Playback", general_controls));
        }

        let mut scene_tiles = Vec::new();
        for (name, help, mode) in [
            (
                "Fluid",
                "Blend large, softly overlapping pieces of the cover.",
                Background::Fluid,
            ),
            (
                "Grid",
                "Repeat the artwork in an even grid.",
                Background::Grid,
            ),
            (
                "Mosaic",
                "Stagger softly rounded artwork tiles.",
                Background::Mosaic,
            ),
            (
                "Strips",
                "Repeat the cover in narrow vertical strips.",
                Background::Strips,
            ),
            (
                "Orbit",
                "Arrange rounded pieces of artwork around the center.",
                Background::Orbit,
            ),
            (
                "Aurora",
                "Sweep wide, diagonal bands of artwork across the screen.",
                Background::Aurora,
            ),
            (
                "Prism",
                "Layer angled regions of color and artwork.",
                Background::Prism,
            ),
            (
                "Focus",
                "Use one broad artwork layer behind the lyrics.",
                Background::Focus,
            ),
        ]
        .into_iter()
        .filter(|_| tab != Some(TheaterSettingsTab::Lyrics))
        {
            scene_tiles.push(
                preview_tile(
                    SharedString::from(format!("theater-background-{name}")),
                    (name, help),
                    self.theater.artwork.as_ref(),
                    Look {
                        background: mode,
                        artwork_opacity: 83,
                        shade: 46,
                        ..look
                    },
                    None,
                    look.background == mode,
                    cx.listener(move |s, _, _, cx| {
                        s.edit_lyric_look(|look| look.background = mode);
                        cx.notify();
                    }),
                )
                .into_any_element(),
            );
        }

        fn choices<T: Copy + PartialEq + 'static>(
            title: &'static str,
            current: T,
            options: &[(&'static str, &'static str, T)],
            field: fn(&mut Look) -> &mut T,
            cx: &Context<Desk>,
        ) -> Stateful<Div> {
            div()
                .id(SharedString::from(format!("lyric-choice-{title}")))
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    theater_help_label(title, "Hover over an option to see what it changes.")
                        .px_1()
                        .text_size(text_px(14.))
                        .line_height(even_px(19.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(palette().muted)),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(2.))
                        .p(px(2.))
                        .rounded(px(6.))
                        .bg(rgb(palette().panel))
                        .children(options.iter().map(|&(label, help, value)| {
                            let selected = current == value;
                            div()
                                .id(SharedString::from(format!("lyric-option-{title}-{label}")))
                                .flex_1()
                                .min_w_0()
                                .h(even_px(28.))
                                .px(gpui::px(3.))
                                .rounded(px(4.))
                                .border_1()
                                .border_color(rgba(0x00000000))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .text_size(text_px(14.))
                                .line_height(even_px(19.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(palette().muted))
                                .when(selected, |el| {
                                    el.bg(rgba(accent_rgba(0x20)))
                                        .border_color(rgba(accent_rgba(0x43)))
                                        .text_color(rgb(palette().accent))
                                        .font_weight(FontWeight::SEMIBOLD)
                                })
                                .when(!selected, |el| {
                                    el.hover(|el| {
                                        el.bg(rgb(palette().hover)).text_color(rgb(palette().text))
                                    })
                                })
                                .tooltip(theater_tooltip(label, help))
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    s.edit_lyric_look(|look| *field(look) = value);
                                    cx.notify();
                                }))
                                .child(div().min_w_0().truncate().child(label))
                        })),
                )
        }

        let toggle = |label: &'static str,
                      help: &'static str,
                      mut look: Look,
                      field: fn(&mut Look) -> &mut bool,
                      cx: &Context<Self>| {
            let enabled = *field(&mut look);
            settings_row(label, help)
                .id(SharedString::from(format!("lyric-toggle-{label}")))
                .child(switch_pill(
                    SharedString::from(format!("lyric-toggle-switch-{label}")),
                    enabled,
                    cx.listener(move |s, _, _, cx| {
                        s.edit_lyric_look(|look| *field(look) = !enabled);
                        cx.notify();
                    }),
                ))
        };

        let number = |label: &'static str,
                      help: &'static str,
                      min: i32,
                      max: i32,
                      unit: &'static str,
                      field: fn(&mut Look) -> &mut u16,
                      cx: &mut Context<Self>| {
            let value = i32::from(*field(&mut look.clone()));
            set_number(
                label,
                help,
                value,
                min..=max,
                1,
                (unit, 1),
                move |s, value| {
                    s.edit_lyric_look(|look| *field(look) = value as u16);
                },
                self.theater.number_edit.as_ref(),
                self.settings_slider_drag == Some(label),
                cx,
            )
        };

        let appearance_choices = home::inset_surface()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .child(choices(
                "Color palette",
                look.scene,
                &[
                    (
                        "Art",
                        "Use colors from the current album cover.",
                        Scene::Artwork,
                    ),
                    ("Theme", "Use colors from the Sona theme.", Scene::Designed),
                    (
                        "Vivid",
                        "Blend album colors with more of your accent color.",
                        Scene::Vivid,
                    ),
                    (
                        "Minimal",
                        "Mute album colors with a darker tint.",
                        Scene::Minimal,
                    ),
                    (
                        "Contrast",
                        "Use neutral shades to make the lyrics stand out.",
                        Scene::Contrast,
                    ),
                ],
                |look| &mut look.scene,
                cx,
            ))
            .child(choices(
                "Blur style",
                look.blur,
                &[
                    (
                        "Soft",
                        "Gaussian blur softens the cover evenly in every direction.",
                        Blur::Gaussian,
                    ),
                    (
                        "Streak",
                        "Directional blur pulls color into diagonal streaks.",
                        Blur::Directional,
                    ),
                    (
                        "Liquid",
                        "Warp the softened artwork into flowing curves.",
                        Blur::Liquid,
                    ),
                    (
                        "Bloom",
                        "Spread the brighter colors into a soft glow.",
                        Blur::Bloom,
                    ),
                ],
                |look| &mut look.blur,
                cx,
            ))
            .child(choices(
                "Motion pattern",
                look.morph,
                &[
                    (
                        "Drift",
                        "Move the artwork in a slow, smooth drift.",
                        Morph::Drift,
                    ),
                    (
                        "Warp",
                        "Give the artwork a fluid, uneven movement.",
                        Morph::Liquid,
                    ),
                    (
                        "Wave",
                        "Move artwork layers in a repeating wave.",
                        Morph::Wave,
                    ),
                    (
                        "Ripple",
                        "Move artwork layers inward and outward in a ripple.",
                        Morph::Ripple,
                    ),
                ],
                |look| &mut look.morph,
                cx,
            ));

        let backdrop_section = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(appearance_choices)
            .child(theater_settings_section(
                "Backdrop layout",
                home::shelf(scene_tiles, 4, 6.),
            ))
            .child(toggle(
                "Animate artwork",
                "Move the artwork layers during playback.",
                look,
                |l| &mut l.animated,
                cx,
            ))
            .child(toggle(
                "React to audio",
                "Pulse the size and color of the artwork with the track.",
                look,
                |l| &mut l.reactive,
                cx,
            ))
            .child(toggle(
                "Follow pointer",
                "Shift the artwork slightly as you move the pointer across the lyrics.",
                look,
                |l| &mut l.interactive,
                cx,
            ));

        let levels_section = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(number(
                "Effect intensity",
                "Control how strongly the backdrop effect is applied.",
                0,
                200,
                "%",
                |l| &mut l.effect,
                cx,
            ))
            .child(number(
                "Artwork opacity",
                "Set how much of the album artwork shows through.",
                0,
                100,
                "%",
                |l| &mut l.artwork_opacity,
                cx,
            ))
            .child(number(
                "Artwork blur",
                "Set the amount of blur used by the selected blur style.",
                0,
                160,
                "",
                |l| &mut l.artwork_blur,
                cx,
            ))
            .child(number(
                "Motion cycle",
                "Set how long one loop of artwork motion takes.",
                2,
                120,
                " s",
                |l| &mut l.speed,
                cx,
            ))
            .child(number(
                "Motion depth",
                "Set how far the artwork layers move from their starting positions.",
                0,
                100,
                "%",
                |l| &mut l.depth,
                cx,
            ))
            .child(number(
                "Audio response",
                "Set how strongly the artwork pulses when React to audio is on.",
                0,
                200,
                "%",
                |l| &mut l.reactive_strength,
                cx,
            ))
            .child(number(
                "Backdrop shade",
                "Darken the backdrop so lyrics are easier to read.",
                0,
                100,
                "%",
                |l| &mut l.shade,
                cx,
            ))
            .child(number(
                "Entrance fade",
                "Set how long the Theatre view and artwork take to fade in.",
                0,
                2000,
                " ms",
                |l| &mut l.fade_ms,
                cx,
            ));

        let font_buttons = [
            (LyricsFont::Roboto, "Roboto"),
            (LyricsFont::OriginalMac, "Original Mac"),
        ]
        .map(|(choice, label)| {
            keyboard_control(home::section_tab(
                ("lyrics-font", choice as usize),
                label,
                lyric_font == choice,
                cx.listener(move |s, _, _, cx| {
                    s.edit(|lib| {
                        lib.lyrics.font = choice;
                        Ok(())
                    });
                    cx.notify();
                }),
            ))
            .h(px(28.))
            .px_2()
            .whitespace_nowrap()
        });

        let lines_section = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                settings_row(
                    "Lyrics font",
                    "Choose the font for Theatre and player bar lyrics.",
                )
                .child(div().flex().gap_1().children(font_buttons)),
            )
            .child(toggle(
                "Ambient text",
                "Allow a glow around the active lyric.",
                look,
                |l| &mut l.ambient_text,
                cx,
            ))
            .child(number(
                "Font size",
                "Set the size of synced lyrics.",
                20,
                72,
                " px",
                |l| &mut l.font_size,
                cx,
            ))
            .child(number(
                "Text glow",
                "Set the strength of the active lyric’s glow.",
                0,
                200,
                "%",
                |l| &mut l.glow,
                cx,
            ))
            .child(number(
                "Inactive opacity",
                "Set the brightness of lyrics around the active line.",
                0,
                100,
                "%",
                |l| &mut l.inactive_opacity,
                cx,
            ))
            .child(number(
                "Highlight lead",
                "Start highlighting the active lyric slightly before its timestamp.",
                0,
                1000,
                " ms",
                |l| &mut l.lead_ms,
                cx,
            ))
            .child(number(
                "Highlight duration",
                "Set how quickly a new active line brightens.",
                0,
                800,
                " ms",
                |l| &mut l.highlight_ms,
                cx,
            ))
            .child(number(
                "Scroll duration",
                "Set how long the lyrics take to scroll to the next line.",
                0,
                1200,
                " ms",
                |l| &mut l.scroll_ms,
                cx,
            ))
            .child(number(
                "Lines above",
                "Set how many earlier lines are visible around the active lyric.",
                0,
                12,
                "",
                |l| &mut l.lines_before,
                cx,
            ))
            .child(number(
                "Lines below",
                "Set how many upcoming lines are visible around the active lyric.",
                0,
                12,
                "",
                |l| &mut l.lines_after,
                cx,
            ));

        if tab == Some(TheaterSettingsTab::Artwork) {
            return div()
                .flex()
                .flex_col()
                .gap_4()
                .child(theater_settings_section(
                    "Backdrop & motion",
                    backdrop_section,
                ))
                .child(theater_settings_section("Artwork levels", levels_section));
        }
        if tab == Some(TheaterSettingsTab::Lyrics) {
            return theater_settings_section("Lyric lines", lines_section);
        }

        let presets_card = super::settings::settings_card(
            "Theater presets",
            "Choose a look for synced lyrics.",
            None,
            presets_body,
        );

        let playback_card = super::settings::settings_card(
            "Playback & behavior",
            "Control player-bar lyrics preview, motion reduction, and timing.",
            None,
            general_controls,
        );

        let mut root = div().flex().flex_col().gap_4().child(presets_card);
        if !self.theater.advanced {
            return root.child(playback_card);
        }

        let backdrop_card = super::settings::settings_card(
            "Backdrop & motion",
            "Select the animated shader pattern, palette mode, and motion behavior.",
            None,
            backdrop_section,
        );

        let levels_card = super::settings::settings_card(
            "Artwork levels & timing",
            "Fine-tune intensity, blur softness, speed, and lyric scroll behavior.",
            None,
            levels_section,
        );

        let lines_card = super::settings::settings_card(
            "Lyric lines",
            "Tune text size, glow, and scroll timing in the theater view.",
            None,
            lines_section,
        );

        if wide {
            root = root.child(
                div()
                    .flex()
                    .items_start()
                    .gap_5()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(340.))
                            .flex()
                            .flex_col()
                            .gap_4()
                            .child(playback_card)
                            .child(backdrop_card),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(340.))
                            .flex()
                            .flex_col()
                            .gap_4()
                            .child(levels_card)
                            .child(lines_card),
                    ),
            );
        } else {
            root = root
                .child(playback_card)
                .child(backdrop_card)
                .child(levels_card)
                .child(lines_card);
        }
        root
    }
}

fn backdrop(
    artwork: Option<&artwork::TheaterArtwork>,
    look: Look,
    phase: f32,
    interaction: [f32; 2],
    transparency: f32,
    pulse: f32,
    preview: bool,
) -> Div {
    let theme = palette();
    let designed = [
        mix_color(theme.home_glow, theme.home_line, 0.55),
        mix_color(theme.panel, theme.accent, 0.29),
        mix_color(theme.elevated, theme.home_line, 0.42),
    ];
    let artwork_colors = artwork.map_or(designed, |artwork| artwork.colors);
    let colors = match look.scene {
        Scene::Artwork => artwork_colors,
        Scene::Designed => designed,
        Scene::Vivid => artwork_colors.map(|color| mix_color(color, theme.accent, 0.23)),
        Scene::Minimal => artwork_colors.map(|color| mix_color(color, theme.panel, 0.55)),
        Scene::Contrast => [theme.outline, theme.active, theme.elevated],
    };
    let motion = f32::from(look.depth.min(100)) * 0.0018;
    let strength = f32::from(look.effect.min(200)) / 100.;
    let opacity =
        (f32::from(look.artwork_opacity.min(100)) * 0.01 * strength * transparency).min(1.);
    let drift = |slot: usize| {
        let step = phase + slot as f32 * 1.43;
        let (x, y) = match look.morph {
            Morph::Drift => (step.sin(), (step * 0.81).cos()),
            Morph::Liquid => (
                (step.sin() + (2. * step + 0.6).sin() * 0.35),
                (step * 1.3).cos(),
            ),
            Morph::Wave => ((step + slot as f32 * 0.9).cos() * 0.38, (step * 1.7).sin()),
            Morph::Ripple => (
                step.cos() * (step * 2.).sin(),
                step.sin() * (step * 2.).sin(),
            ),
        };
        [
            x * motion + interaction[0] * 0.10,
            y * motion + interaction[1] * 0.10,
        ]
    };
    let soft_layers = matches!(
        look.background,
        Background::Fluid | Background::Aurora | Background::Prism
    );
    let tile = |slot: usize,
                x: f32,
                y: f32,
                width: f32,
                height: f32,
                round: f32,
                alpha: f32|
     -> Option<Div> {
        let [dx, dy] = drift(slot);
        let left = x + dx;
        let top = y + dy;
        let w = width * (1. + pulse * 0.06);
        let h = height * (1. + pulse * 0.06);
        let eff_alpha = (alpha * opacity).clamp(0., 1.);
        if eff_alpha <= 0.002 || left >= 1.0 || top >= 1.0 || left + w <= 0.0 || top + h <= 0.0 {
            return None;
        }
        Some(
            div()
                .absolute()
                .left(relative(left))
                .top(relative(top))
                .w(relative(w))
                .h(relative(h))
                .rounded(px(round))
                .overflow_hidden()
                .opacity(eff_alpha)
                .when_some(artwork, |el, art| {
                    let source = if soft_layers {
                        &art.soft
                    } else if preview
                        && (art.blur != look.blur || art.amount != look.artwork_blur.min(160))
                    {
                        &art.preview
                    } else {
                        &art.image
                    };
                    el.child(
                        img(source.clone())
                            .absolute()
                            .left(relative(-0.02))
                            .top(relative(-0.02))
                            .w(relative(1.04))
                            .h(relative(1.04))
                            .object_fit(if soft_layers {
                                ObjectFit::Fill
                            } else {
                                ObjectFit::Cover
                            }),
                    )
                })
                .when(artwork.is_none() && !soft_layers, |el| {
                    el.bg(rgb(colors[slot % 3]))
                })
                .when(artwork.is_none() && soft_layers && preview, |el| {
                    el.bg(linear_gradient(
                        135.,
                        linear_color_stop(alpha_color(colors[slot % 3], 0.72), 0.),
                        linear_color_stop(alpha_color(colors[(slot + 1) % 3], 0.), 1.),
                    ))
                }),
        )
    };
    let mut layer = div()
        .absolute()
        .inset_0()
        .overflow_hidden()
        .when(preview, |el| el.bg(rgb(palette().shell)))
        .when_some(artwork.filter(|_| opacity > 0.005), |el, art| {
            let image = if preview { &art.preview } else { &art.image };
            el.child(
                img(image.clone())
                    .absolute()
                    .left(relative(-0.02))
                    .top(relative(-0.02))
                    .w(relative(1.04))
                    .h(relative(1.04))
                    .object_fit(ObjectFit::Cover)
                    .opacity(opacity * if preview { 0.9 } else { 0.48 }),
            )
        });
    // With no visible tiles, avoid submitting transparent screen-sized sprites.
    if opacity > 0. && (preview || artwork.is_some() || !soft_layers) {
        layer = match look.background {
            Background::Fluid => layer
                .children(tile(0, -0.30, -0.52, 1.43, 1.71, 0., 0.98))
                .children(tile(1, 0.31, -0.26, 1.45, 1.52, 0., 0.91))
                .children(tile(2, -0.15, 0.08, 1.73, 1.54, 0., 0.88)),
            Background::Grid | Background::Mosaic => {
                let stagger = look.background == Background::Mosaic;
                layer.children((0..20).filter_map(|slot| {
                    let i = slot % 5;
                    let j = slot / 5;
                    let x = i as f32 * 0.25 - 0.14 + if stagger && j % 2 == 0 { 0.12 } else { 0. };
                    tile(
                        slot,
                        x,
                        j as f32 * 0.33 - 0.18,
                        0.23,
                        0.30,
                        if stagger { 24. } else { 4. },
                        0.8,
                    )
                }))
            }
            Background::Strips => layer.children((0..7).filter_map(|slot| {
                tile(
                    slot,
                    slot as f32 * 0.20 - 0.15,
                    if slot % 2 == 0 { -0.24 } else { -0.09 },
                    0.185,
                    1.27,
                    8.,
                    0.87,
                )
            })),
            Background::Orbit => layer.children((0..8).filter_map(|slot| {
                let angle = slot as f32 * TAU / 8. + phase;
                tile(
                    slot,
                    0.35 + angle.cos() * 0.46,
                    0.26 + angle.sin() * 0.52,
                    0.29,
                    0.47,
                    180.,
                    0.87,
                )
            })),
            Background::Aurora => layer
                .children(tile(0, -0.38, -0.31, 1.90, 0.96, 0., 0.96))
                .children(tile(1, 0.18, 0.08, 1.45, 0.91, 0., 0.92))
                .children(tile(2, -0.31, 0.40, 1.83, 0.92, 0., 0.90)),
            Background::Prism => layer
                .children(tile(0, -0.20, -0.20, 1.35, 1.50, 0., 0.53))
                .children(tile(1, 0.57, -0.20, 0.63, 0.84, 38., 0.83))
                .children(tile(2, -0.12, 0.54, 0.76, 0.65, 38., 0.83)),
            Background::Focus => layer.children(tile(0, -0.17, -0.21, 1.34, 1.50, 0., 0.85)),
        };
    }
    let tint = |color: u32, alpha: f32| alpha_color(color, alpha * opacity);
    let shade = f32::from(look.shade.min(100)) / 100.;
    layer
        .when(opacity > 0., |el| {
            el.child(div().absolute().inset_0().bg(linear_gradient(
                115. + phase.sin() * 12.,
                linear_color_stop(tint(colors[0], 0.34 + pulse * 0.09), 0.),
                linear_color_stop(tint(colors[1], 0.27), 1.),
            )))
        })
        .child(div().absolute().inset_0().bg(linear_gradient(
            179.,
            linear_color_stop(alpha_color(palette().shell, 0.19 + shade * 0.20), 0.),
            linear_color_stop(alpha_color(palette().panel, 0.27 + shade * 0.35), 1.),
        )))
}

impl Desk {
    pub(crate) fn toggle_lyrics_settings(&mut self) {
        self.theater.settings_open = !self.theater.settings_open;
        self.settings_slider_drag = None;
        self.theater.number_edit = None;
        self.theater.versions_open = false;
        if self.theater.settings_open {
            self.theater
                .settings_scroll
                .set_offset(point(px(0.), px(0.)));
        }
    }

    pub(crate) fn toggle_lyric_timing(&mut self) {
        self.theater.timing = !self.theater.timing;
        self.theater.selected = self.theater.active;
        self.theater.offset_input = None;
        self.theater.offset_invalid = false;
        self.theater.previous = None;
        self.theater.follow_from = gpui::px(0.);
        self.theater.follow_offset = gpui::px(0.);
        self.theater.changed = Some(Instant::now());
        self.theater.timing_scroll_to = self
            .theater
            .timing
            .then(|| self.theater.active.unwrap_or_default().saturating_sub(2));
    }

    fn theater_settings_panel(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let tab = self.theater.settings_tab;
        let controls = self.lyrics_settings_controls(false, Some(tab), cx);
        home::surface()
            .id("theater-appearance-panel")
            .font_family(self.library.data.ui_font.family())
            .text_color(rgb(palette().text))
            .absolute()
            .top(px(54.))
            .right(px(THEATER_SETTINGS_MARGIN))
            .bottom(px(THEATER_SETTINGS_MARGIN))
            .w(px(THEATER_SETTINGS_WIDTH))
            .max_w(relative(0.96))
            .occlude()
            .overflow_hidden()
            .shadow_lg()
            .flex()
            .flex_col()
            .child(
                div()
                    .px_3()
                    .py_2()
                    .flex_shrink_0()
                    .bg(linear_gradient(
                        105.,
                        linear_color_stop(rgb(palette().panel), 0.),
                        linear_color_stop(rgb(palette().home_glow), 1.),
                    ))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        theater_help_label(
                            "Theatre settings",
                            "Hover for details. Click a number and press Enter to apply a typed value.",
                        )
                            .text_size(text_px(19.))
                            .line_height(even_px(24.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(palette().heading)),
                    )
                    .child(
                        icon_btn(
                            "close-appearance-panel",
                            Icon::Close,
                            16.,
                            palette().text,
                            cx.listener(|s, _, _, cx| {
                                s.toggle_lyrics_settings();
                                cx.notify();
                            }),
                        )
                        .size(px(28.)),
                    ),
            )
            .child(motion::tab_rail(
                home::inset_surface()
                    .mx_2p5()
                    .mt_1p5()
                    .p(px(3.))
                    .flex()
                    .flex_shrink_0()
                    .gap_1()
                    .children(
                        [
                            (TheaterSettingsTab::Presets, "Presets"),
                            (TheaterSettingsTab::Artwork, "Artwork"),
                            (TheaterSettingsTab::Lyrics, "Lyrics"),
                        ]
                        .into_iter()
                        .map(|(choice, label)| {
                            home::section_tab(
                                ("theater-settings-tab", choice as usize),
                                label,
                                tab == choice,
                                cx.listener(move |s, _, _, cx| {
                                    if s.theater.settings_tab != choice {
                                        s.theater.settings_tab = choice;
                                        s.settings_slider_drag = None;
                                        s.theater.settings_scroll.set_offset(point(px(0.), px(0.)));
                                        cx.notify();
                                    }
                                }),
                            )
                            .h(even_px(30.))
                            .line_height(even_px(19.))
                            .px_2()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                        }),
                    ),
                "theater-tab-marker",
                tab as usize,
                rgb(palette().accent).into(),
            ))
            .child(
                div()
                    .id("theater-appearance-scroll")
                    .track_scroll(&self.theater.settings_scroll)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_2p5()
                    .child(motion::reveal(
                        ("theater-settings-content", tab as usize),
                        controls,
                        self.library.data.lyrics.reduce_motion,
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .justify_end()
                    .px_3()
                    .py_1()
                    .border_t_1()
                    .border_color(rgb(palette().border))
                    .child(theater_reset_button("theater-reset", cx)),
            )
    }

    fn display_lyric_time(&self, track: &Track, elapsed: f64) -> f64 {
        let prefs = &self.library.data.lyrics;
        let offset = f64::from(prefs.offset(&track.id)) / 1000.;
        let lead = if self.page == Page::Lyrics {
            f64::from(prefs.look.lead_ms.min(1000)) / 1000.
        } else {
            0.
        };
        elapsed - offset + lead
    }

    pub(super) fn next_lyric_delay(&self) -> Option<Duration> {
        let track = self.state.track.as_ref()?;
        let version = self.lyrics_version(track)?;
        let elapsed = self.elapsed();
        let time = self.display_lyric_time(track, elapsed);
        let next = version.active_line(time).map_or(0, |index| index + 1);
        let delay = version.lines.get(next)?.time? - time;
        (delay.is_finite() && delay <= self.state.duration - elapsed)
            .then(|| Duration::from_secs_f64(delay.max(0.001)))
    }

    pub(super) fn has_mini_lyrics(&self) -> bool {
        let Some(track) = self.state.track.as_ref() else {
            return false;
        };
        let Some(version) = self.lyrics_version(track) else {
            return false;
        };
        if !version.synced() {
            return false;
        }
        let time = self.display_lyric_time(track, self.elapsed());
        let active = version.active_line(time);
        let line_empty = active
            .and_then(|index| version.lines.get(index))
            .is_none_or(|line| line.text.is_empty());
        let next_empty = version
            .lines
            .get(active.map_or(0, |index| index + 1))
            .is_none_or(|line| line.text.is_empty());
        !(line_empty && next_empty)
    }

    pub(super) fn render_mini_lyrics(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let track = self.state.track.clone()?;
        let version = self.lyrics_version(&track)?;
        if !version.synced() {
            return None;
        }
        let time = self.display_lyric_time(&track, self.elapsed());
        let active = version.active_line(time);
        let line = active
            .and_then(|index| version.lines.get(index))
            .map(|line| line.text.clone())
            .unwrap_or_default();
        let next = version
            .lines
            .get(active.map_or(0, |index| index + 1))
            .map(|line| line.text.clone())
            .unwrap_or_default();
        if line.is_empty() && next.is_empty() {
            return None;
        }
        let cover = self.covers.get(&track, window, cx);
        Some(
            div()
                .flex_shrink_0()
                .bg(rgb(palette().elevated))
                .border_t_1()
                .border_color(rgb(palette().border))
                .child(
                    div()
                        .id("mini-lyrics")
                        .h(px(54.))
                        .mx(px(25.))
                        .flex()
                        .items_center()
                        .gap_3()
                        .cursor_pointer()
                        .hover(|el| el.text_color(rgb(palette().accent)))
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.navigate(Page::Lyrics);
                            cx.notify();
                        }))
                        .child(cover_tile(cover, 33., 5.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(gpui::px(4.))
                                .font_family(THEATER_FONT_FAMILY)
                                .child(motion::reveal(
                                    ("mini-lyric-line", crate::core::app::key_hash(&line)),
                                    div()
                                        .text_size(gpui::px(14.))
                                        .font(lyrics_font(
                                            self.library.data.lyrics.font,
                                            FontWeight::BOLD,
                                        ))
                                        .truncate()
                                        .child(line),
                                    self.library.data.lyrics.reduce_motion,
                                ))
                                .child(
                                    div()
                                        .text_size(gpui::px(9.))
                                        .text_color(alpha_color(0xffffff, 0.38))
                                        .truncate()
                                        .child(next),
                                ),
                        )
                        .child(draw_icon(Icon::Lyrics, 17., rgb(palette().accent).into())),
                ),
        )
    }

    pub(super) fn render_theater_backdrop(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let now = Instant::now();
        let look = self.library.data.lyrics.look;
        let reduced = self.library.data.lyrics.reduce_motion;
        let track = self.state.track.clone();
        let animate_artwork =
            self.state.playing && !reduced && look.artwork_opacity > 0 && look.effect > 0;
        let morphing = animate_artwork && look.animated;
        let reactive = animate_artwork && look.reactive;
        let last = self.theater.last_frame.replace(now).unwrap_or(now);
        let id = track.as_ref().map_or("", |track| track.id.as_str());
        if self.theater.phase_track != id {
            self.theater.phase_track.clear();
            self.theater.phase_track.push_str(id);
            self.theater.phase = 0.;
        }
        if morphing {
            let delta = now.duration_since(last).as_secs_f32().min(0.1);
            self.theater.phase += delta * TAU / f32::from(look.speed.clamp(2, 120));
        }
        let cover = track
            .as_ref()
            .and_then(|track| self.covers.get(track, window, cx))
            .map(|cover| cover.image);
        let artwork_key = cover
            .as_ref()
            .map(|cover| (cover.id, look.blur, look.artwork_blur.min(160)));
        if self
            .theater
            .artwork_task
            .as_ref()
            .is_some_and(|(key, _)| Some(*key) != artwork_key)
        {
            self.theater.artwork_task = None;
        }
        if let (Some(cover), Some(key @ (_, blur, amount))) = (&cover, artwork_key)
            && self.theater.artwork_task.is_none()
            && self
                .theater
                .artwork
                .as_ref()
                .is_none_or(|art| (art.id, art.blur, art.amount) != key)
        {
            let cover = Arc::clone(cover);
            let prepared = self
                .theater
                .artwork
                .as_ref()
                .filter(|art| art.id == cover.id)
                .map(|art| (art.preview.clone(), art.colors));
            let task = cx.spawn_in(window, async move |weak, cx| {
                let artwork = cx
                    .background_executor()
                    .spawn(
                        async move { artwork::TheaterArtwork::new(&cover, blur, amount, prepared) },
                    )
                    .await;
                if let Some(artwork) = artwork {
                    let _ = weak.update_in(cx, |desk, window, cx| {
                        if desk
                            .theater
                            .artwork_task
                            .as_ref()
                            .is_none_or(|(pending, _)| *pending != key)
                        {
                            return;
                        }
                        let preview_id = artwork.preview.id;
                        if let Some(old) = desk.theater.artwork.replace(artwork) {
                            for image in [old.image, old.soft, old.preview] {
                                if image.id != old.id && image.id != preview_id {
                                    cx.drop_image(image, Some(window));
                                }
                            }
                        }
                        cx.notify();
                    });
                }
            });
            self.theater.artwork_task = Some((key, task));
        }
        let artwork = self
            .theater
            .artwork
            .as_ref()
            .filter(|art| artwork_key.is_some_and(|(id, _, _)| art.id == id));
        let entered = self.theater.entered.unwrap_or(now);
        let entrance = if reduced {
            1.
        } else {
            progress(entered, look.fade_ms)
        };
        let art_visibility = if reduced {
            1.
        } else {
            artwork.map_or(entrance, |art| {
                progress(art.loaded, look.fade_ms).min(entrance)
            })
        };
        let mut interaction = [0., 0.];
        let bounds = self.theater.scroll.bounds();
        if look.interactive
            && !reduced
            && bounds.contains(&window.mouse_position())
            && bounds.size.width > px(0.)
            && bounds.size.height > px(0.)
        {
            let position = window.mouse_position() - bounds.origin;
            interaction = [
                position.x / bounds.size.width - 0.5,
                position.y / bounds.size.height - 0.5,
            ];
        }
        let pulse = if reactive {
            self.state.audio_level() * f32::from(look.reactive_strength.min(200)) / 100.
        } else {
            0.
        };
        let scene = backdrop(
            artwork,
            look,
            self.theater.phase,
            interaction,
            art_visibility,
            pulse,
            false,
        );
        if art_visibility < 1. || morphing || reactive {
            window.request_animation_frame();
        }
        div().relative().size_full().child(scene).into_any_element()
    }

    pub(super) fn render_theater(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let now = Instant::now();
        let look = self.library.data.lyrics.look;
        let reduced = self.library.data.lyrics.reduce_motion;
        let track = self.state.track.clone();
        let id = track.as_ref().map_or("", |track| track.id.as_str());
        let version = track.as_ref().and_then(|track| self.lyrics_version(track));
        let version_id = version.as_ref().map_or("", |version| version.id.as_str());
        let track_changed = self.theater.track_id != id;
        let version_changed = self.theater.version != version_id;
        if reduced || track_changed {
            self.theater.version_changed_at = None;
        } else if version_changed && !self.theater.version.is_empty() && !version_id.is_empty() {
            self.theater.version_changed_at = Some(now);
        }
        if reduced {
            self.theater.lyric_loading = None;
            self.theater.lyric_reveal = None;
            self.theater.outgoing_lyrics.clear();
        }
        if track_changed {
            self.theater.outgoing_lyrics = if !reduced {
                self.theater.painted_lyrics.borrow().clone()
            } else {
                Vec::new()
            };
            self.theater.painted_lyrics.borrow_mut().clear();
            self.theater.lyric_loading = (!reduced && track.is_some()).then_some(now);
            self.theater.lyric_reveal = None;
        }
        if track_changed || version_changed {
            self.theater.track_id = id.into();
            self.theater.version = version_id.into();
            self.theater.active = None;
            self.theater.previous = None;
            self.theater.selected = None;
            self.theater.timing_scroll_to = None;
            self.theater.offset_input = None;
            self.theater.offset_invalid = false;
            if !version.as_ref().is_some_and(|version| version.synced()) {
                self.theater.timing = false;
            }
            self.theater.changed = None;
            self.theater.follow_from = gpui::px(0.);
            self.theater.follow_offset = gpui::px(0.);
            self.theater.scroll = gpui::ScrollHandle::new();
            self.theater.shaped_layout = None;
            if track_changed {
                self.theater.versions_open = false;
                self.theater_versions_motion = Default::default();
            }
        }
        let entrance = if reduced {
            1.
        } else {
            progress(self.theater.entered.unwrap_or(now), look.fade_ms)
        };
        if entrance < 1. {
            window.request_animation_frame();
        }
        let mut pane = div().relative().size_full();
        let mut actions = div()
            .flex_shrink_0()
            .h(even_px(32.))
            .px(px(3.))
            .rounded_full()
            .bg(alpha_color(palette().panel, 0.34))
            .border_1()
            .border_color(alpha_color(0xffffff, 0.07))
            .flex()
            .items_center()
            .gap(px(2.));
        let loading = track
            .as_ref()
            .and_then(|track| self.lyrics.entry(&track.id))
            .is_some_and(|entry| entry.loading());
        if let Some(track) = &track {
            actions = actions
                .child(theater_bar_pill(
                    "theater-versions",
                    "Versions",
                    self.theater.versions_open,
                    cx.listener(|s, _, _, cx| {
                        s.theater.versions_open = !s.theater.versions_open;
                        s.theater.settings_open = false;
                        cx.notify();
                    }),
                ))
                .when(
                    version.as_ref().is_some_and(|version| version.synced()),
                    |el| {
                        el.child(theater_bar_pill(
                            "theater-sync",
                            "Timing",
                            self.theater.timing,
                            cx.listener(|s, _, _, cx| {
                                s.toggle_lyric_timing();
                                cx.notify();
                            }),
                        ))
                    },
                )
                .child(
                    div()
                        .w(px(1.))
                        .h(px(14.))
                        .mx(px(2.))
                        .bg(alpha_color(0xffffff, 0.09)),
                )
                .child(
                    theater_bar_icon(
                        "theater-refresh",
                        Icon::Repeat,
                        14.,
                        false,
                        cx.listener(|s, _, _, cx| {
                            s.ensure_lyrics(true);
                            cx.notify();
                        }),
                    )
                    .when(loading, |el| el.opacity(0.55).tab_stop(false))
                    .tooltip(control_tooltip(if loading {
                        "Finding lyrics…"
                    } else {
                        "Refresh lyrics"
                    })),
                );
            if let Some(amount) =
                self.theater_versions_motion
                    .update(self.theater.versions_open, reduced, window)
            {
                pane = pane.child(deferred(motion::pointer_events(
                    motion::panel_fade(self.lyrics_versions_menu(track, cx), amount),
                    self.theater.versions_open,
                )));
            }
        }
        let controls = div()
            .absolute()
            .top(px(14.))
            .left(px(16.))
            .right(px(16.))
            .flex()
            .items_center()
            .justify_between()
            .child(
                theater_icon_button(
                    "theater-back",
                    Icon::Close,
                    14.,
                    false,
                    cx.listener(|s, _, _, cx| {
                        s.toggle_lyrics();
                        cx.notify();
                    }),
                )
                .tooltip(control_tooltip("Close lyrics theater (Esc)")),
            )
            .child(
                actions
                    .child(
                        theater_bar_icon(
                            "theater-fullscreen",
                            Icon::Maximize(window.is_fullscreen()),
                            14.,
                            window.is_fullscreen(),
                            cx.listener(|_, _, window, cx| {
                                window.toggle_fullscreen();
                                cx.notify();
                            }),
                        )
                        .tooltip(control_tooltip(
                            if window.is_fullscreen() {
                                "Exit fullscreen (F11)"
                            } else {
                                "Fullscreen (F11)"
                            },
                        )),
                    )
                    .child(
                        theater_bar_icon(
                            "theater-settings",
                            Icon::Settings,
                            15.,
                            self.theater.settings_open,
                            cx.listener(|s, _, _, cx| {
                                s.toggle_lyrics_settings();
                                cx.notify();
                            }),
                        )
                        .tooltip(control_tooltip("Lyrics appearance")),
                    ),
            );
        let settings_amount =
            self.theater_settings_motion
                .update(self.theater.settings_open, reduced, window);
        let mut content = div()
            .relative()
            .size_full()
            .pt(gpui::px(44.))
            .pr(self.theater_settings_inset(window))
            .flex()
            .flex_col();
        let version_reveal = motion::active_reveal(
            &mut self.theater.version_changed_at,
            motion::SECTION_DURATION,
            reduced,
        );
        if !reduced && version.is_none() && loading && self.theater.lyric_loading.is_none() {
            self.theater.lyric_loading = Some(now);
            self.theater.lyric_reveal = None;
        }
        let departing = self.theater.lyric_loading.is_some_and(|since| {
            !self.theater.outgoing_lyrics.is_empty() && since.elapsed() < Duration::from_millis(616)
        });
        if !departing && (version.is_some() || !loading) {
            if self.theater.lyric_loading.take().is_some() && !reduced && version.is_some() {
                self.theater.lyric_reveal = Some(now);
            }
            self.theater.outgoing_lyrics.clear();
        }
        if self
            .theater
            .lyric_reveal
            .is_some_and(|since| since.elapsed() >= Duration::from_millis(1000))
        {
            self.theater.lyric_reveal = None;
        }
        if !reduced
            && (departing || loading && version.is_none() || self.theater.lyric_reveal.is_some())
        {
            window.request_animation_frame();
        }
        if departing || version.is_none() && loading {
            content = content.child(self.theater_lyric_loader(reduced, window));
        } else if let Some((track, version)) = track.as_ref().zip(version) {
            if version.instrumental {
                content = content.child(Self::theater_empty("Instrumental track", window));
            } else {
                if self.theater.timing && version.synced() {
                    content = content.child(motion::reveal(
                        "theater-timing-controls",
                        self.lyrics_timing_toolbar(track, &version, cx),
                        reduced,
                    ));
                }
                content = content.child(
                    self.theater_lines(track, &version, look, reduced, entrance, window, cx),
                );
            }
        } else {
            let entry = track
                .as_ref()
                .and_then(|track| self.lyrics.entry(&track.id));
            let failed = entry.is_some_and(|entry| entry.failed());
            content = content.child(
                Self::theater_empty(
                    match entry {
                        _ if track.is_none() => "Play a song to see lyrics",
                        Some(entry) if entry.loading() => "Finding lyrics…",
                        Some(entry) if entry.failed() => "Couldn’t load lyrics",
                        _ => "No lyrics available for this track",
                    },
                    window,
                )
                .when(track.is_none(), |el| el.child(self.find_music_button(cx)))
                .when(failed, |el| {
                    el.child(keyboard_control(theater_button(
                        "retry-lyrics",
                        "Retry",
                        false,
                        cx.listener(|s, _, _, cx| {
                            s.ensure_lyrics(true);
                            cx.notify();
                        }),
                    )))
                }),
            );
        }
        pane.child(motion::reveal_at(version_reveal, content))
            .child(controls)
            .when_some(settings_amount, |el, amount| {
                el.child(deferred(motion::pointer_events(
                    motion::panel_fade(self.theater_settings_panel(cx), amount),
                    self.theater.settings_open,
                )))
            })
            .into_any_element()
    }

    pub(crate) fn theater_text_metrics(
        &self,
        window: &Window,
        synced: bool,
    ) -> (f32, f32, f32, f32) {
        let width = f32::from(window.viewport_size().width);
        let pane_width =
            self.theater_pane_width(window) - f32::from(self.theater_settings_inset(window));
        let (size, left, right) = theater_lyric_metrics(
            self.library.data.lyrics.look.font_size,
            width,
            pane_width,
            synced,
        );
        (size, left, right, pane_width)
    }

    fn theater_pane_width(&self, window: &Window) -> f32 {
        let side_width = if window.is_fullscreen() && self.page == Page::Lyrics {
            0.
        } else {
            let scale = window.scale_factor();
            (self.sidebar_width(window) * UI_SCALE * scale).round() / scale
        };
        f32::from(window.viewport_size().width) - side_width
    }

    fn theater_settings_inset(&self, window: &Window) -> Pixels {
        if self.theater_pane_width(window) < f32::from(px(940.)) {
            return px(0.);
        }
        let amount = if self.library.data.lyrics.reduce_motion {
            f32::from(self.theater.settings_open)
        } else {
            self.theater_settings_motion.progress()
        };
        px(THEATER_SETTINGS_WIDTH + 2. * THEATER_SETTINGS_MARGIN) * amount
    }

    fn theater_lyric_loader(&self, reduced: bool, window: &Window) -> Div {
        let (_, left, right, _) = self.theater_text_metrics(window, true);
        let insets = (left + 8., right + 8.);
        let outgoing = self.theater.outgoing_lyrics.clone();
        let elapsed = self
            .theater
            .lyric_loading
            .map_or(0., |since| since.elapsed().as_secs_f32() * 1000.);
        let first = outgoing
            .iter()
            .position(|row| row.active)
            .unwrap_or(0)
            .min(outgoing.len().saturating_sub(3));
        let copy_alpha = if reduced || outgoing.is_empty() {
            1.
        } else {
            ((elapsed - 240.) / 320.).clamp(0., 1.)
        };
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        for index in 0..3 {
                            let bar = lyric_bar(bounds, insets, index);
                            let source = outgoing.get(first + index);
                            let t = if reduced {
                                1.
                            } else {
                                ((elapsed - index as f32 * 28.) / 560.).clamp(0., 1.)
                            };
                            let motion = lyric_curve(t, 0.4, 0., 0.2, 1.);
                            if let Some(row) = source {
                                let from =
                                    bounds.origin + (row.bounds.origin - row.viewport.origin);
                                let rect = Bounds {
                                    origin: from + (bar.origin - from) * motion,
                                    size: row.bounds.size
                                        + (bar.size - row.bounds.size).map(|value| value * motion),
                                };
                                paint_lyric_bar(
                                    rect,
                                    motion,
                                    elapsed / 2200. - index as f32 * 0.055,
                                    window,
                                );
                                paint_morph_words(
                                    row,
                                    rect.origin,
                                    (1. - t / 0.6).max(0.),
                                    6. * motion,
                                    window,
                                );
                            } else {
                                paint_lyric_bar(
                                    bar,
                                    1.,
                                    if reduced {
                                        0.
                                    } else {
                                        elapsed / 2200. - index as f32 * 0.055
                                    },
                                    window,
                                );
                            }
                        }
                        for (index, row) in outgoing.iter().enumerate() {
                            if (first..first + 3).contains(&index) {
                                continue;
                            }
                            let t = (elapsed / 240.).clamp(0., 1.);
                            let origin = bounds.origin + (row.bounds.origin - row.viewport.origin)
                                - point(gpui::px(0.), gpui::px(t * 6.));
                            paint_morph_words(row, origin, 1. - t, 5. * t, window);
                        }
                    },
                )
                .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .top(relative(0.5))
                    .mt(gpui::px(-90.))
                    .left(gpui::px(insets.0))
                    .right(gpui::px(insets.1))
                    .opacity(copy_alpha)
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(draw_icon(Icon::Lyrics, 38., rgb(palette().accent).into()))
                    .child(
                        div()
                            .font_family(THEATER_FONT_FAMILY)
                            .text_size(gpui::px(32.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(palette().text))
                            .child("Finding lyrics…"),
                    ),
            )
    }

    fn theater_empty(message: &'static str, window: &Window) -> Div {
        let font_size = (f32::from(window.viewport_size().width) * 0.0245).clamp(27., 38.);
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_4()
            .child(draw_icon(Icon::Lyrics, 38., rgb(palette().accent).into()))
            .child(
                div()
                    .font_family(THEATER_FONT_FAMILY)
                    .text_size(gpui::px(font_size))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(palette().text))
                    .child(message),
            )
    }

    fn theater_lines(
        &mut self,
        track: &Track,
        version: &Arc<Version>,
        look: Look,
        reduced: bool,
        entrance: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let synced = version.synced();
        let correction = self.theater.timing && synced;
        let timing_offset = f64::from(self.library.data.lyrics.offset(&track.id)) / 1000.;
        let time = self.display_lyric_time(track, self.elapsed());
        let current = version.active_line(time);
        let before_first = synced && current.is_none();
        let focus = current.unwrap_or_default();
        let follow = synced && !correction;
        let (font_size, inset_start, inset_end, pane_width) =
            self.theater_text_metrics(window, synced);
        let font_size = gpui::px(font_size);
        let line_height = font_size * if synced { 1.25 } else { 1.3 };
        let row_padding = gpui::px(3.);
        let font_weight = if synced {
            FontWeight::BOLD
        } else {
            FontWeight::MEDIUM
        };
        let font_choice = self.library.data.lyrics.font;
        let width = gpui::px(pane_width - inset_start - inset_end - 16.);
        let layout = (width, font_size, font_choice);
        let geometry_changed = self.theater.shaped_layout != Some(layout)
            || self
                .theater
                .shaped_version
                .as_ref()
                .is_none_or(|previous| !Arc::ptr_eq(previous, version));
        if geometry_changed {
            self.theater.shaped_layout = Some(layout);
            self.theater.shaped_version = Some(Arc::clone(version));
            self.theater.shaped_lines.clear();
            self.theater.shaped_offsets = None;
            self.theater.follow_from = gpui::px(0.);
            self.theater.follow_offset = gpui::px(0.);
        }
        let changed = self.theater.active != current || self.theater.changed.is_none();
        if changed {
            self.theater.previous = self.theater.active;
            self.theater.active = current;
            self.theater.changed = Some(Instant::now());
        }
        let switched = self.theater.changed.unwrap();
        if reduced && let Some(settled) = Instant::now().checked_sub(Duration::from_millis(1200)) {
            // Refocusing during a background lyric change should not replay its animation.
            self.theater.changed = Some(switched.min(settled));
        }
        let before = usize::from(look.lines_before.min(12));
        let after = usize::from(look.lines_after.min(12));
        let nearby_lines = |center: usize| {
            center.saturating_sub(before)..(center + after + 1).min(version.lines.len())
        };
        let previous = self.theater.previous;
        let previous_focus = previous.unwrap_or(focus);
        let showing = nearby_lines(focus);
        let outgoing = nearby_lines(previous_focus);
        // A seek beyond the current lyric window can center the new line immediately.
        let distant = follow && (showing.start > outgoing.end || outgoing.start > showing.end);
        let stationary = reduced || distant;
        let highlight = if stationary {
            1.
        } else {
            progress(switched, look.highlight_ms.min(800))
        };
        let slide = if stationary {
            1.
        } else {
            progress(switched, look.scroll_ms.min(1200))
        };
        let boundary = if stationary {
            1.
        } else {
            progress(switched, look.highlight_ms.min(800) + 20)
        };
        if follow && (slide < 1. || highlight < 1. || (boundary < 1. && previous_focus != focus)) {
            window.request_animation_frame();
        }
        let inactive = (f32::from(look.inactive_opacity.min(100)) * 0.62).round() / 100.;
        let glow = if look.ambient_text {
            f32::from(look.glow.min(200)) / 100.
        } else {
            0.
        };
        let view = div()
            .relative()
            .flex_1()
            .min_h_0()
            .opacity(0.55 + entrance * 0.45);
        let selected_line = self.theater.selected;
        let capture = std::rc::Rc::default();
        self.theater.painted_lyrics = std::rc::Rc::clone(&capture);
        let reveal = self.theater.lyric_reveal;
        let reveal_first = focus.min(version.lines.len().saturating_sub(3));
        // Synchronized playback only revisits the neighboring lines. Keep the
        // outgoing and incoming windows through a transition, even on a seek.
        // Manual scrolling uses the full set of measured offsets instead.
        if follow && self.theater.shaped_lines.len() > (before + after + 1) * 2 {
            self.theater.shaped_lines.retain(|index, _| {
                showing.contains(index) || outgoing.contains(index)
            });
        }
        let mut shape = |index: usize| -> ShapedLyric {
            std::rc::Rc::clone(self.theater.shaped_lines.entry(index).or_insert_with(|| {
                let text = &version.lines[index].text;
                TheaterWords::shape(
                    if text.is_empty() { "♪" } else { text },
                    width,
                    font_size,
                    lyrics_font(font_choice, font_weight),
                    window,
                )
            }))
        };
        let row_height = |lines: &ShapedLyric| line_height * lines.line_count + row_padding * 2.;
        let render_line = |index: usize, fade: f32, lines: ShapedLyric| {
            let line = &version.lines[index];
            let active = current == Some(index);
            let selected = correction && selected_line == Some(index);
            let queued = before_first && index == 0;
            let emphasis = if active {
                highlight
            } else if previous == Some(index) {
                1. - highlight
            } else {
                0.
            };
            let alpha = if !synced {
                0.78
            } else if queued {
                0.82
            } else {
                inactive + (1. - inactive) * emphasis
            };
            let shade = if queued { 0.065 } else { 0.10 * emphasis };
            let shift = if follow && fade < 1. {
                if index < focus {
                    -7. * (1. - fade)
                } else {
                    7. * (1. - fade)
                }
            } else {
                0.
            };
            div()
                .id(("lyric-line", index))
                .relative()
                .flex_shrink_0()
                .py(row_padding)
                .px(gpui::px(8.))
                .rounded(gpui::px(3.))
                .text_color(alpha_color(0xffffff, alpha))
                .when(selected, |el| el.bg(rgba(0xffffff24)))
                .when(!selected && shade > 0.001, |el| {
                    el.bg(linear_gradient(
                        90.,
                        linear_color_stop(alpha_color(0, shade), 0.),
                        linear_color_stop(rgba(0x00000000), if queued { 0.76 } else { 0.82 }),
                    ))
                })
                .opacity(fade)
                .when_some(line.time.filter(|_| fade > 0.01), |el, time| {
                    el.cursor_pointer()
                        .when(!active || correction, |el| {
                            el.hover(|el| {
                                el.bg(if correction {
                                    rgba(0xffffff21)
                                } else {
                                    rgba(0xffffff0e)
                                })
                                .text_color(alpha_color(
                                    0xffffff,
                                    if correction { 1. } else { 0.82 },
                                ))
                            })
                        })
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if s.theater.timing {
                                s.theater.selected = Some(index);
                            } else {
                                s.seek_to(time + timing_offset);
                            }
                            cx.notify();
                        }))
                })
                .child(
                    TheaterWords {
                        font_size,
                        line_height,
                        shift: gpui::px(shift),
                        emphasis,
                        inactive,
                        glow,
                        capture: std::rc::Rc::clone(&capture),
                        index,
                        active,
                        reveal: reveal.map(|since| (since, reveal_first)),
                        insets: (inset_start + 8., inset_end + 8.),
                    }
                    .render(lines),
                )
                .into_any_element()
        };

        if !follow {
            let (top, bottom) = if correction {
                (gpui::px(12.), gpui::px(12.))
            } else {
                (gpui::px(32.), gpui::px(56.))
            };
            let view = view
                .flex()
                .flex_col()
                .pl(gpui::px(inset_start))
                .pr(gpui::px(inset_end));
            let scroll_to = self.theater.timing_scroll_to.take();
            if version.lines.len() <= 24 {
                if let Some(index) = scroll_to {
                    self.theater.scroll.scroll_to_top_of_item(index + 1);
                }
                return view
                    .id("theater-lines")
                    .track_scroll(&self.theater.scroll)
                    .overflow_y_scroll()
                    .child(div().h(top).flex_shrink_0())
                    .children(
                        (0..version.lines.len()).map(|index| render_line(index, 1., shape(index))),
                    )
                    .child(div().h(bottom).flex_shrink_0());
            }

            let offsets = self.theater.shaped_offsets.get_or_insert_with(|| {
                let mut offsets = Vec::with_capacity(version.lines.len() + 1);
                offsets.push(gpui::px(0.));
                for index in 0..version.lines.len() {
                    offsets.push(offsets[index] + row_height(&shape(index)));
                }
                offsets.into()
            });
            let scroll = self.theater.scroll.clone();
            if let Some(index) = scroll_to {
                scroll.set_offset(point(gpui::px(0.), -top - offsets[index]));
            }
            let range = visible_lyrics(offsets, top, &scroll);
            let leading = top + offsets[range.start];
            let trailing = bottom + offsets[version.lines.len()] - offsets[range.end];
            let offsets = offsets.clone();
            let rendered = range.clone();
            let lyric_pane = self.panes.lyrics.entity_id();
            return view
                .on_children_prepainted(move |_, window, _| {
                    if visible_lyrics(&offsets, top, &scroll) != rendered {
                        window.on_next_frame(move |_, cx| cx.notify(lyric_pane));
                    }
                })
                .id("theater-lines")
                .track_scroll(&self.theater.scroll)
                .overflow_y_scroll()
                .child(div().h(leading).flex_shrink_0())
                .children(range.map(|index| render_line(index, 1., shape(index))))
                .child(div().h(trailing).flex_shrink_0());
        }

        // Keep the outgoing rows alive through the fade, with the lyric window
        // positioned relative to the current line rather than the entire song.
        let range = if boundary < 1. {
            showing.start.min(outgoing.start)..showing.end.max(outgoing.end)
        } else {
            showing.clone()
        };
        let mut group = div().relative().w_full().flex().flex_col();
        let mut height = gpui::px(0.);
        let mut center = gpui::px(0.);
        let mut previous_center = None;
        for index in range {
            let shaped = shape(index);
            let row = row_height(&shaped);
            if index == focus {
                center = height + row * 0.5;
            }
            if index == previous_focus {
                previous_center = Some(height + row * 0.5);
            }
            let fade = match (outgoing.contains(&index), showing.contains(&index)) {
                (true, true) => 1.,
                (true, false) => 1. - boundary,
                (false, true) => boundary,
                (false, false) => 0.,
            };
            group = group.child(if fade > 0. {
                render_line(index, fade, shaped)
            } else {
                div().h(row).flex_shrink_0().into_any_element()
            });
            height += row;
        }
        if changed {
            self.theater.follow_from = previous_center
                .filter(|_| !stationary && !geometry_changed)
                .map_or(gpui::px(0.), |last| {
                    self.theater.follow_offset + center - last
                });
        }
        self.theater.follow_offset = self.theater.follow_from * (1. - slide);
        view.id("theater-lines")
            .track_scroll(&self.theater.scroll)
            .overflow_hidden()
            .child(
                div()
                    .absolute()
                    .top(relative(0.5))
                    .left(gpui::px(inset_start))
                    .right(gpui::px(inset_end))
                    .h(gpui::px(0.))
                    .child(group.top(self.theater.follow_offset - center)),
            )
    }

    fn lyrics_timing_toolbar(
        &self,
        track: &Track,
        version: &Version,
        cx: &mut Context<Self>,
    ) -> Div {
        let timing = self.library.data.lyrics.offset(&track.id);
        let invalid = self.theater.offset_input.is_some() && self.theater.offset_invalid;
        let id = track.id.clone();
        let selected = self
            .theater
            .selected
            .and_then(|index| version.lines.get(index))
            .and_then(|line| line.time);
        let nudge = |key, label, direction| {
            let id = id.clone();
            theater_button(
                key,
                label,
                false,
                cx.listener(move |s, _, window, cx| {
                    let step = if window.modifiers().shift { 1000 } else { 100 };
                    let current = s.library.data.lyrics.offset(&id);
                    s.theater.offset_input = None;
                    s.set_lyrics_offset(&id, Some(current + step * direction));
                    cx.notify();
                }),
            )
        };
        let align_id = id.clone();
        div()
            .mt(px(10.))
            .mx_4()
            .px_3()
            .py_2()
            .rounded(px(12.))
            .border_1()
            .border_color(rgba(0xffffff18))
            .flex_shrink_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .bg(rgba((palette().panel << 8) | 0x98))
            .child(nudge("offset-earlier", "−0.1 s", -1))
            .child(
                keyboard_control(div().id("timing-value"))
                    .min_w(px(70.))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(rgba(0xffffff18))
                    .when(invalid, |el| el.border_color(rgb(0xff7a7a)))
                    .text_sm()
                    .cursor_text()
                    .tooltip(control_tooltip("Enter timing offset in seconds"))
                    .on_click(cx.listener(move |s, _, window, cx| {
                        s.close_search();
                        s.focus.focus(window);
                        if s.theater.offset_input.is_none() {
                            let mut input = Input::default();
                            input.set(format!("{:.3}", f64::from(timing) / 1000.), true);
                            s.theater.offset_input = Some(input);
                            s.theater.offset_invalid = false;
                        }
                        cx.notify();
                    }))
                    .child(match &self.theater.offset_input {
                        Some(input) => input_display(input, true, "Seconds").into_any_element(),
                        None => div()
                            .child(format!("{:+.3} s", f64::from(timing) / 1000.))
                            .into_any_element(),
                    }),
            )
            .child(nudge("offset-later", "+0.1 s", 1))
            .child(theater_button(
                "offset-reset",
                "Reset",
                false,
                cx.listener(move |s, _, _, cx| {
                    s.theater.offset_input = None;
                    s.set_lyrics_offset(&id, None);
                    cx.notify();
                }),
            ))
            .when_some(selected, |el, time| {
                el.child(theater_button(
                    "offset-align",
                    "Align selected line now",
                    true,
                    cx.listener(move |s, _, _, cx| {
                        s.theater.offset_input = None;
                        s.set_lyrics_offset(
                            &align_id,
                            Some(((s.elapsed() - time) * 1000.).round() as i32),
                        );
                        cx.notify();
                    }),
                ))
            })
            .when(invalid || selected.is_none(), |el| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(rgb(if invalid { 0xff7a7a } else { palette().muted }))
                        .child(if invalid {
                            "Enter seconds between −300 and +300."
                        } else {
                            "Select a line to align it"
                        }),
                )
            })
    }

    fn lyrics_versions_menu(&self, track: &Track, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = track.id.clone();
        let selected = self
            .library
            .data
            .lyrics
            .track(&id)
            .and_then(|entry| entry.version.as_deref());
        let button = |version: Option<String>, label: String| {
            let id = id.clone();
            let active = selected == version.as_deref();
            theater_button(
                SharedString::from(version.as_deref().unwrap_or("automatic").to_owned()),
                label,
                active,
                cx.listener(move |s, _, _, cx| {
                    s.edit(|library| {
                        library.lyrics.edit_track(&id, |entry| {
                            if entry.version != version {
                                entry.offset_ms = None;
                            }
                            entry.version = version.clone();
                        });
                        Ok(())
                    });
                    s.theater.versions_open = false;
                    cx.notify();
                }),
            )
        };
        let entry = self.lyrics.entry(&id);
        div()
            .id("lyrics-versions")
            .absolute()
            .top(px(53.))
            .right(px(40.))
            .w(px(316.))
            .max_h(px(290.))
            .occlude()
            .overflow_y_scroll()
            .rounded(px(11.))
            .border_1()
            .border_color(rgba(0xffffff2c))
            .bg(rgb(palette().elevated))
            .shadow_2xl()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .on_mouse_down_out(cx.listener(|s, event: &gpui::MouseDownEvent, _, cx| {
                if event.position.y >= px(108.) {
                    s.theater.versions_open = false;
                    cx.notify();
                }
            }))
            .child(button(None, "Automatic".into()))
            .children(
                entry
                    .into_iter()
                    .flat_map(|entry| entry.versions())
                    .map(|version| {
                        let kind = if version.instrumental {
                            "Instrumental"
                        } else if version.synced() {
                            "Synced"
                        } else {
                            "Plain"
                        };
                        button(
                            Some(version.id.clone()),
                            format!("{}  ·  {kind}", version.name),
                        )
                    }),
            )
            .when(entry.is_some_and(|entry| entry.loading()), |el| {
                el.child(
                    div()
                        .px_2()
                        .text_xs()
                        .text_color(rgb(palette().muted))
                        .child("Checking for releases…"),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::theater_lyric_metrics;

    #[test]
    fn theater_typography_matches_extension_breakpoints() {
        for (window, pane) in [(720., 520.), (1040., 820.), (1400., 1180.), (3840., 3840.)] {
            assert_eq!(theater_lyric_metrics(40, window, pane, true).0, 40.);
        }
        assert_eq!(theater_lyric_metrics(40, 390., 390., true), (39., 28., 34.));
        assert_eq!(theater_lyric_metrics(72, 640., 500., true), (64., 28., 34.));
        assert_eq!(
            theater_lyric_metrics(48, 1920., 1680., true),
            (48., 96., 152.)
        );
        assert_eq!(theater_lyric_metrics(72, 840., 760., true), (72., 28., 34.));
        let (_, left, right) = theater_lyric_metrics(72, 840., 761., true);
        assert!((left - 54.6).abs() < 0.001 && (right - 75.6).abs() < 0.001);
        for (window, expected) in [(800., 24.), (1440., 31.68), (1920., 34.)] {
            assert!((theater_lyric_metrics(72, window, window, false).0 - expected).abs() < 0.001);
        }
    }
}
