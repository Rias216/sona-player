use gpui::{prelude::*, *};
use std::{cell::RefCell, ops::Range, rc::Rc};

struct FieldLayout {
    line: ShapedLine,
    origin: Point<Pixels>,
    bounds: Bounds<Pixels>,
}

impl FieldLayout {
    fn index_at(&self, position: Point<Pixels>) -> usize {
        self.line.closest_index_for_x(position.x - self.origin.x)
    }

    fn bounds_for(&self, range: Range<usize>) -> Bounds<Pixels> {
        let start = self.origin.x + self.line.x_for_index(range.start);
        let end = self.origin.x + self.line.x_for_index(range.end);
        Bounds::new(
            point(start.min(end), self.origin.y),
            size((end - start).abs().max(px(1.)), px(20.)),
        )
    }
}

pub(super) struct Input {
    value: String,
    selection: Range<usize>,
    marked: Option<Range<usize>>,
    focus: FocusHandle,
    hint: SharedString,
    glyph: Option<&'static str>,
    clearable: bool,
    layout: Rc<RefCell<Option<FieldLayout>>>,
}

pub(super) struct Submit;
pub(super) struct Changed;

impl EventEmitter<Changed> for Input {}

impl EventEmitter<Submit> for Input {}

impl Input {
    pub fn new(hint: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            value: String::new(),
            selection: 0..0,
            marked: None,
            focus: cx.focus_handle(),
            hint: hint.into(),
            glyph: None,
            clearable: false,
            layout: Rc::default(),
        }
    }

    pub fn with_glyph(mut self, glyph: &'static str) -> Self {
        self.glyph = Some(glyph);
        self
    }

    pub fn clearable(mut self) -> Self {
        self.clearable = true;
        self
    }

    pub fn value(&self) -> &str {
        &self.value
    }

    pub fn set_value(&mut self, value: String, cx: &mut Context<Self>) {
        let length = value.encode_utf16().count();
        self.value = value;
        self.selection = length..length;
        self.marked = None;
        cx.notify();
    }

    fn indices(&self, range: Range<usize>) -> Range<usize> {
        let to_byte = |offset| {
            let mut utf16 = 0;
            for (byte, ch) in self.value.char_indices() {
                if utf16 >= offset {
                    return byte;
                }
                utf16 += ch.len_utf16();
            }
            self.value.len()
        };
        to_byte(range.start)..to_byte(range.end.max(range.start))
    }

    fn replace(&mut self, range: Option<Range<usize>>, text: &str) -> Range<usize> {
        let range = range
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection.clone());
        let indices = self.indices(range.clone());
        let start = self.value[..indices.start].encode_utf16().count();
        self.value.replace_range(indices, text);
        let end = start + text.encode_utf16().count();
        self.selection = end..end;
        start..end
    }
}

impl EntityInputHandler for Input {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let byte_range = self.indices(range);
        *adjusted_range = Some(
            self.value[..byte_range.start].encode_utf16().count()
                ..self.value[..byte_range.end].encode_utf16().count(),
        );
        Some(self.value[byte_range].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.selection.clone(),
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.clone()
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.marked.take().is_some() {
            cx.emit(Changed);
        }
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if text.contains(['\n', '\r']) {
            self.marked = None;
            cx.emit(Submit);
        } else {
            self.replace(range, text);
            self.marked = None;
            cx.emit(Changed);
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let inserted = self.replace(range, text);
        if let Some(selection) = selection {
            self.selection = (inserted.start + selection.start).min(inserted.end)
                ..(inserted.start + selection.end).min(inserted.end);
        }
        self.marked = (!inserted.is_empty()).then_some(inserted);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        self.layout
            .borrow()
            .as_ref()
            .map_or(Some(bounds), |layout| {
                Some(
                    layout
                        .bounds_for(self.indices(range))
                        .intersect(&layout.bounds),
                )
            })
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let layout = self.layout.borrow();
        let index = layout.as_ref()?.index_at(point).min(self.value.len());
        self.value
            .get(..index)
            .map(|prefix| prefix.encode_utf16().count())
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let bytes = self.indices(range);
        self.selection = self.value[..bytes.start].encode_utf16().count()
            ..self.value[..bytes.end].encode_utf16().count();
        cx.notify();
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.value.encode_utf16().count())
    }
}

impl Focusable for Input {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Input {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        let focus = self.focus.clone();
        let focused = focus.is_focused(window);
        let placeholder = self.value.is_empty();
        let text = if placeholder {
            self.hint.clone()
        } else {
            self.value.clone().into()
        };
        let palette = super::palette();
        let foreground = if placeholder {
            palette.muted
        } else {
            palette.text
        };
        let glyph = self.glyph;
        let layout = self.layout.clone();
        let selection = self.indices(self.selection.clone());
        let marked = self.marked.clone().map(|range| self.indices(range));
        div()
            .id("field")
            .track_focus(&self.focus)
            .relative()
            .flex()
            .items_center()
            .w_full()
            .h(px(50.))
            .px_3()
            .gap_2()
            .rounded(px(9.))
            .border_1()
            .border_color(rgb(if focused {
                palette.accent
            } else {
                palette.outline
            }))
            .bg(rgb(palette.surface))
            .when_some(glyph, |field, glyph| {
                field.child(super::icon(glyph, palette.muted, 18.))
            })
            .on_click(cx.listener(|input, event: &ClickEvent, window, cx| {
                if let Some(position) =
                    input.character_index_for_point(event.position(), window, cx)
                {
                    input.selection = position..position;
                    input.marked = None;
                }
                window.focus(&input.focus, cx);
                gpui_mobile::show_keyboard();
                cx.notify();
            }))
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "enter" {
                    cx.emit(Submit);
                    cx.stop_propagation();
                }
            }))
            .child(
                canvas(
                    |bounds, _, _| bounds,
                    move |_, bounds, window, cx| {
                        let run = TextRun {
                            len: text.len(),
                            font: window.text_style().font(),
                            color: rgb(foreground).into(),
                            ..Default::default()
                        };
                        let line = window.text_system().shape_line(text, px(14.), &[run], None);
                        let caret = if placeholder {
                            px(0.)
                        } else {
                            line.x_for_index(selection.end)
                        };
                        let inset = if focused {
                            (caret + px(2.) - bounds.size.width).max(px(0.))
                        } else {
                            px(0.)
                        };
                        let origin = point(
                            bounds.origin.x - inset,
                            bounds.origin.y + (bounds.size.height - px(20.)) / 2.,
                        );
                        let field = FieldLayout {
                            line,
                            origin,
                            bounds,
                        };
                        window.with_content_mask(Some(ContentMask { bounds }), |window| {
                            if focused && !selection.is_empty() {
                                window.paint_quad(fill(
                                    field.bounds_for(selection.clone()),
                                    super::theme::alpha_rgba(palette.accent, 64),
                                ));
                            }
                            let _ = field.line.paint(
                                origin,
                                px(20.),
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            );
                            if focused && let Some(marked) = marked {
                                let mut underline = field.bounds_for(marked);
                                underline.origin.y += px(19.);
                                underline.size.height = px(1.);
                                window.paint_quad(fill(underline, rgb(palette.accent)));
                            }
                            if focused && selection.is_empty() {
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(origin.x + caret, origin.y + px(1.)),
                                        size(px(1.5), px(18.)),
                                    ),
                                    rgb(palette.accent),
                                ));
                            }
                        });
                        *layout.borrow_mut() = Some(field);
                        window.handle_input(&focus, ElementInputHandler::new(bounds, entity), cx);
                    },
                )
                .flex_1()
                .min_w_0()
                .h_full(),
            )
            .when(self.clearable && !placeholder, |field| {
                field.pr_1().child(
                    super::control("clear-input", "icons/close.svg", palette.muted).on_click(
                        cx.listener(|input, _, window, cx| {
                            cx.stop_propagation();
                            input.set_value(String::new(), cx);
                            window.focus(&input.focus, cx);
                            gpui_mobile::show_keyboard();
                            cx.emit(Changed);
                        }),
                    ),
                )
            })
    }
}
