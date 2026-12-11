use super::*;

pub(crate) struct DialogMotion {
    pub(super) dialog: Dialog,
    pub(super) page: Page,
    reveal: Reveal,
    pub(super) amount: Option<f32>,
}

pub(crate) struct DialogKeys {
    pub(super) scope: FocusHandle,
    origin: Option<(Page, Option<FocusHandle>)>,
    pub(super) items: Vec<DialogKey>,
    pub(super) scroll: ScrollHandle,
}

pub(super) struct DialogKey {
    pub(super) id: ElementId,
    pub(super) focus: FocusHandle,
    scroll: Option<DialogScroll>,
}

pub(super) enum DialogScroll {
    Item(ScrollHandle, usize),
    Row(ScrollHandle, Pixels, Pixels),
}

impl DialogKeys {
    pub(crate) fn new(cx: &App) -> Self {
        Self {
            scope: cx.focus_handle(),
            origin: None,
            items: Vec::new(),
            scroll: ScrollHandle::new(),
        }
    }

    pub(crate) fn text_focused(&self, id: &'static str, window: &Window) -> bool {
        self.scope.is_focused(window)
            || self
                .items
                .iter()
                .any(|item| item.id == ElementId::from(id) && item.focus.is_focused(window))
    }

    pub(crate) fn handle(&self, key: &Keystroke, window: &mut Window) -> bool {
        if self.items.is_empty()
            || key.modifiers.control
            || key.modifiers.alt
            || key.modifiers.platform
        {
            return false;
        }
        let current = self
            .items
            .iter()
            .position(|item| item.focus.is_focused(window));
        let last = self.items.len() - 1;
        let next = match (key.key.as_str(), key.modifiers.shift) {
            ("up", false) | ("tab", true) => current
                .filter(|&index| index > 0)
                .map_or(last, |index| index - 1),
            ("down" | "tab", false) => current
                .filter(|&index| index < last)
                .map_or(0, |index| index + 1),
            ("home", false) => 0,
            ("end", false) => last,
            _ => return false,
        };
        let item = &self.items[next];
        match &item.scroll {
            Some(DialogScroll::Item(scroll, index)) => scroll.scroll_to_item(*index),
            Some(DialogScroll::Row(scroll, top, height)) => {
                let viewport = scroll.bounds().size.height;
                let mut offset = scroll.offset();
                offset.y = offset
                    .y
                    .clamp((viewport - *top - *height).min(-*top), -*top);
                scroll.set_offset(offset);
            }
            None => (),
        }
        item.focus.focus(window);
        window.prevent_default();
        true
    }

    pub(super) fn focus_after_dismiss(&self, id: &ElementId, window: &mut Window) {
        if let Some(index) = self
            .items
            .iter()
            .position(|item| &item.id == id && item.focus.is_focused(window))
            && let Some(next) = self.items.get(index + 1).or_else(|| self.items.first())
        {
            next.focus.focus(window);
        }
    }
}

pub(super) fn register_dialog_key(
    items: &RefCell<Vec<DialogKey>>,
    previous: &HashMap<ElementId, FocusHandle>,
    id: ElementId,
    mut button: Stateful<Div>,
    scroll: Option<DialogScroll>,
    cx: &Context<Desk>,
) -> Stateful<Div> {
    let focus = previous
        .get(&id)
        .cloned()
        .unwrap_or_else(|| cx.focus_handle());
    items.borrow_mut().push(DialogKey {
        id,
        focus: focus.clone(),
        scroll,
    });
    let has_fill = button.style().background.is_some();
    button
        .style()
        .border_color
        .get_or_insert(rgba(0x00000000).into());
    button
        .track_focus(&focus)
        .border_1()
        .focus_visible(|style| {
            let style = style.border_color(rgb(mix_color(palette().outline, palette().text, 0.45)));
            if has_fill {
                style
            } else {
                style.bg(rgb(palette().hover))
            }
        })
}

fn dialog_anchor(dialog: &Dialog) -> Option<gpui::Point<Pixels>> {
    match dialog {
        Dialog::Track(_, _, point)
        | Dialog::Sidebar(_, point)
        | Dialog::Friend(_, point)
        | Dialog::AddTo(_, point)
        | Dialog::ProfileAvatar(point)
        | Dialog::ProfileBanner(point)
        | Dialog::OverviewCardSize(_, point)
        | Dialog::ThemePresetEditor(point)
        | Dialog::ThemePresetMenu(_, point)
        | Dialog::PlaylistEditor(_, point) => Some(*point),
        _ => None,
    }
}

pub(super) fn context_menu_surface() -> Div {
    div()
        .rounded(px(14.))
        .bg(linear_gradient(
            155.,
            linear_color_stop(rgb(mix_color(palette().card[0], palette().modal, 0.25)), 0.),
            linear_color_stop(rgb(palette().card[1]), 1.),
        ))
        .border_1()
        .border_color(rgb(mix_color(
            mix_color(palette().border, palette().outline, 0.25),
            palette().accent,
            0.065,
        )))
        .map(|mut menu| {
            menu.style().box_shadow = Some(vec![
                gpui::BoxShadow {
                    color: rgba(0x00000058).into(),
                    offset: point(px(0.), px(3.)),
                    blur_radius: px(10.),
                    spread_radius: px(-1.),
                },
                gpui::BoxShadow {
                    color: rgba(0x00000048).into(),
                    offset: point(px(0.), px(12.)),
                    blur_radius: px(32.),
                    spread_radius: px(1.),
                },
            ]);
            menu
        })
}

pub(super) fn context_menu_header() -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .min_w_0()
        .items_center()
        .gap(px(10.))
        .px(px(10.))
        .py(px(9.))
        .rounded(px(8.))
        .border_1()
        .border_color(rgb(palette().border))
        .bg(linear_gradient(
            132.,
            linear_color_stop(
                rgb(mix_color(palette().card[0], palette().active, 0.28)),
                0.,
            ),
            linear_color_stop(rgb(palette().card[0]), 1.),
        ))
}

pub(super) fn modal_surface() -> Div {
    let colors = palette();
    context_menu_surface()
        .rounded(px(18.))
        .bg(linear_gradient(
            145.,
            linear_color_stop(rgb(mix_color(colors.modal, colors.home_glow, 0.62)), 0.),
            linear_color_stop(rgb(colors.card[1]), 1.),
        ))
        .border_color(rgb(mix_color(colors.outline, colors.accent, 0.10)))
        .p(px(18.))
        .flex()
        .flex_col()
        .gap(px(16.))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

pub(super) fn modal_title(title: &'static str) -> Div {
    div()
        .min_w_0()
        .text_size(text_px(24.))
        .line_height(px(29.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(palette().text))
        .child(title)
}

pub(super) fn modal_icon(icon: Icon, tint: u32) -> Div {
    let colors = palette();
    div()
        .size(px(44.))
        .flex_shrink_0()
        .rounded(px(12.))
        .border_1()
        .border_color(rgba((tint << 8) | 0x37))
        .bg(linear_gradient(
            155.,
            linear_color_stop(rgb(mix_color(colors.elevated, tint, 0.23)), 0.),
            linear_color_stop(rgb(mix_color(colors.card[1], tint, 0.08)), 1.),
        ))
        .flex()
        .items_center()
        .justify_center()
        .child(draw_icon(icon, 22., rgb(tint).into()))
}

pub(super) fn modal_header(
    icon: Icon,
    title: &'static str,
    detail: impl Into<SharedString>,
    tint: u32,
) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_start()
        .gap(px(13.))
        .child(modal_icon(icon, tint))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(5.))
                .child(modal_title(title))
                .child(
                    div()
                        .text_size(text_px(16.))
                        .line_height(px(22.))
                        .text_color(rgb(palette().muted))
                        .child(detail.into()),
                ),
        )
}

pub(super) fn modal_footer() -> Div {
    div()
        .w_full()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(8.))
        .pt(px(12.))
        .border_t_1()
        .border_color(rgb(mix_color(palette().border, palette().outline, 0.30)))
}

pub(super) fn modal_button(
    id: &'static str,
    label: &'static str,
    icon: Option<Icon>,
    tone: ButtonTone,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    action_button(id, label, icon, tone, on_click)
        .h(px(38.))
        .rounded(px(9.))
}

impl Desk {
    fn render_playlist_editor(
        &self,
        editor: &PlaylistEditor,
        position: gpui::Point<Pixels>,
        amount: f32,
        interactive: bool,
        window: &Window,
        cx: &Context<Self>,
        text_focused: bool,
        control: &impl Fn(Stateful<Div>) -> Stateful<Div>,
    ) -> Option<AnyElement> {
        let row = || div().flex().items_center().gap_2();
        let input = |placeholder| {
            home::inset_surface()
                .flex_1()
                .min_w_0()
                .px_3()
                .py_2()
                .cursor_text()
                .child(input_display(
                    &self.playlist_input,
                    text_focused,
                    placeholder,
                ))
                .id("playlist-text")
                .map(control)
        };
        let heading = |title: &'static str| {
            div()
                .text_base()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(palette().heading))
                .child(title)
        };
        let summary = |name: String, detail: String| {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(palette().text))
                        .truncate()
                        .child(name),
                )
                .child(div().text_xs().child(detail))
        };
        let (title, body) = match editor {
            PlaylistEditor::New(track) => {
                let form = row().child(input("Playlist name")).child(
                    pill_btn(
                        "playlist-create",
                        "Create",
                        true,
                        cx.listener(|s, _, _, cx| {
                            s.commit_playlist_name();
                            cx.notify();
                        }),
                    )
                    .map(control),
                );
                (
                    "New playlist",
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .when_some(track.as_ref(), |el, track| {
                            el.child(
                                div()
                                    .text_xs()
                                    .truncate()
                                    .child(format!("Includes {}", track.title)),
                            )
                        })
                        .child(form),
                )
            }
            PlaylistEditor::Rename(_) => (
                "Rename playlist",
                row().child(input("Playlist name")).child(
                    pill_btn(
                        "playlist-save-name",
                        "Save",
                        true,
                        cx.listener(|s, _, _, cx| {
                            s.commit_playlist_name();
                            cx.notify();
                        }),
                    )
                    .map(control),
                ),
            ),
            PlaylistEditor::Import(PlaylistImport::Link) => (
                "Import playlist",
                row()
                    .child(input("Spotify or YouTube Music playlist link"))
                    .child(
                        pill_btn(
                            "playlist-paste",
                            "Paste",
                            false,
                            cx.listener(|s, _, window, cx| {
                                s.dialog_keys.scope.focus(window);
                                s.paste_playlist_link(cx);
                                cx.notify();
                            }),
                        )
                        .map(control),
                    )
                    .child(
                        pill_btn(
                            "playlist-start-import",
                            "Import",
                            true,
                            cx.listener(|s, _, _, cx| {
                                s.start_playlist_import(cx);
                                cx.notify();
                            }),
                        )
                        .map(control),
                    ),
            ),
            PlaylistEditor::Import(PlaylistImport::Loading {
                source,
                progress,
                started,
                ..
            }) => {
                use crate::library::playlist_import::Progress;
                let (status, count, fraction) = match *progress {
                    Progress::Fetching(entries) => (
                        format!("Loading from {source}…"),
                        (entries > 0).then(|| format!("{entries} entries loaded")),
                        None,
                    ),
                    Progress::Matching {
                        checked,
                        matched,
                        total,
                    } => (
                        "Matching tracks in Sona…".into(),
                        Some(format!("{checked}/{total} checked · {matched} matched")),
                        Some(checked as f32 / total.max(1) as f32),
                    ),
                };
                let (left, width) = if let Some(fraction) = fraction {
                    (0., fraction.clamp(0., 1.))
                } else if self.library.data.lyrics.reduce_motion {
                    (0.38, 0.24)
                } else {
                    window.request_animation_frame();
                    let phase = started.elapsed().as_secs_f32() * std::f32::consts::TAU / 1.6;
                    (0.38 * (1. - phase.cos()), 0.24)
                };
                (
                    "Import playlist",
                    row()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(
                                    row()
                                        .justify_between()
                                        .child(div().truncate().child(status))
                                        .children(count.map(|count| {
                                            div().text_xs().whitespace_nowrap().child(count)
                                        })),
                                )
                                .child(
                                    div()
                                        .relative()
                                        .h(px(5.))
                                        .rounded_full()
                                        .overflow_hidden()
                                        .bg(rgb(palette().active))
                                        .child(motion::animate_values(
                                            "playlist-import-progress",
                                            [left, width],
                                            motion::VALUE_DURATION,
                                            fraction.is_none(),
                                            |[left, width]| {
                                                div()
                                                    .id("playlist-import-fill")
                                                    .absolute()
                                                    .left(relative(left))
                                                    .top_0()
                                                    .h_full()
                                                    .w(relative(width))
                                                    .rounded_full()
                                                    .bg(rgb(palette().accent))
                                                    .into_any_element()
                                            },
                                        )),
                                ),
                        )
                        .child(
                            pill_btn(
                                "playlist-cancel-import",
                                "Cancel",
                                false,
                                cx.listener(|s, _, _, cx| {
                                    s.close_playlist_editor();
                                    cx.notify();
                                }),
                            )
                            .map(control),
                        ),
                )
            }
            PlaylistEditor::Import(PlaylistImport::Review(playlist)) => {
                let mut detail = format!("{} ready to import", song_count(playlist.tracks.len()));
                if playlist.skipped > 0 {
                    detail.push_str(&format!(" · {} skipped", playlist.skipped));
                }
                (
                    "Review import",
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            row().child(summary(playlist.name.clone(), detail)).child(
                                pill_btn(
                                    "playlist-save-import",
                                    "Save playlist",
                                    true,
                                    cx.listener(|s, _, _, cx| {
                                        s.commit_playlist_import();
                                        cx.notify();
                                    }),
                                )
                                .map(control),
                            ),
                        )
                        .when(playlist.spotify_preview_limit_reached, |el| {
                            el.child(
                                div().text_xs().child(
                                    "Spotify’s public preview covers the first 100 entries.",
                                ),
                            )
                        }),
                )
            }
            PlaylistEditor::Saved(id) => {
                let id = *id;
                let playlist = self.library.data.playlists.iter().find(|p| p.id == id)?;
                (
                    "Saved to Playlists",
                    row()
                        .child(
                            div()
                                .size(px(28.))
                                .flex_shrink_0()
                                .rounded(px(7.))
                                .bg(rgba(accent_rgba(0x20)))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(draw_icon(Icon::Check, 15., rgb(palette().accent).into())),
                        )
                        .child(summary(
                            playlist.name.clone(),
                            song_count(playlist.tracks.len()),
                        ))
                        .child(
                            pill_btn(
                                "playlist-open-saved",
                                "Open playlist",
                                false,
                                cx.listener(move |s, _, _, cx| {
                                    s.navigate(Page::Playlist(id));
                                    cx.notify();
                                }),
                            )
                            .map(control),
                        ),
                )
            }
        };
        let modes = if matches!(
            editor,
            PlaylistEditor::New(None) | PlaylistEditor::Import(PlaylistImport::Link)
        ) {
            let tabs = home::inset_surface()
                .flex()
                .gap(px(3.))
                .p(px(3.))
                .child(
                    home::section_tab(
                        "playlist-mode-new",
                        "New playlist",
                        matches!(editor, PlaylistEditor::New(_)),
                        cx.listener(move |s, _, window, cx| {
                            if !matches!(
                                s.dialog,
                                Some(Dialog::PlaylistEditor(PlaylistEditor::New(_), _))
                            ) {
                                s.dialog_keys.scope.focus(window);
                                s.open_playlist_editor(PlaylistEditor::New(None), position);
                                cx.notify();
                            }
                        }),
                    )
                    .map(control),
                )
                .child(
                    home::section_tab(
                        "playlist-mode-import",
                        "Import",
                        matches!(editor, PlaylistEditor::Import(_)),
                        cx.listener(move |s, _, window, cx| {
                            if !matches!(
                                s.dialog,
                                Some(Dialog::PlaylistEditor(PlaylistEditor::Import(_), _))
                            ) {
                                s.dialog_keys.scope.focus(window);
                                s.open_playlist_editor(
                                    PlaylistEditor::Import(PlaylistImport::Link),
                                    position,
                                );
                                cx.notify();
                            }
                        }),
                    )
                    .map(control),
                );
            motion::tab_rail(
                tabs,
                "playlist-mode-marker",
                usize::from(matches!(editor, PlaylistEditor::Import(_))),
                rgb(palette().accent).into(),
            )
        } else {
            heading(title)
        };
        let close_on_outside = !matches!(
            editor,
            PlaylistEditor::Import(PlaylistImport::Loading { .. } | PlaylistImport::Review(_))
        );
        let card = context_menu_surface()
            .when(interactive, |el| el.track_focus(&self.dialog_keys.scope))
            .id("playlist-popover")
            .w(px(490.))
            .max_w(window.viewport_size().width - px(24.))
            .p_3()
            .flex()
            .flex_col()
            .gap_3()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when(close_on_outside, |el| {
                el.on_mouse_down_out(cx.listener(|s, _, _, cx| {
                    s.close_playlist_editor();
                    cx.notify();
                }))
            })
            .child(
                row().justify_between().child(modes).child(
                    icon_btn(
                        "close-playlist-editor",
                        Icon::Close,
                        15.,
                        palette().muted,
                        cx.listener(|s, _, _, cx| {
                            s.close_playlist_editor();
                            cx.notify();
                        }),
                    )
                    .map(control),
                ),
            )
            .child(motion::reveal(
                (
                    "playlist-editor-step",
                    match editor {
                        PlaylistEditor::New(_) => 0u64,
                        PlaylistEditor::Rename(_) => 1,
                        PlaylistEditor::Import(PlaylistImport::Link) => 2,
                        PlaylistEditor::Import(PlaylistImport::Loading { .. }) => 3,
                        PlaylistEditor::Import(PlaylistImport::Review(_)) => 4,
                        PlaylistEditor::Saved(_) => 5,
                    },
                ),
                body.text_sm().text_color(rgb(palette().muted)),
                self.library.data.lyrics.reduce_motion,
            ))
            .when(!self.feedback.is_empty(), |el| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(rgb(0xff7a7a))
                        .child(self.feedback.clone()),
                )
            });
        let below = position.y + px(190.) < window.viewport_size().height;
        let direction = if below { 1. } else { -1. };
        Some(
            deferred(
                anchored()
                    .anchor(if below {
                        gpui::Corner::TopLeft
                    } else {
                        gpui::Corner::BottomLeft
                    })
                    .position(position + point(px(8.), px(12. * direction)))
                    .snap_to_window_with_margin(gpui::Edges::all(px(10.)))
                    .child(motion::pointer_events(
                        motion::panel_fade(card, amount),
                        interactive,
                    )),
            )
            .into_any_element(),
        )
    }

    pub(super) fn sync_dialog_focus(&mut self, window: &mut Window, cx: &App) {
        let keys = &mut self.dialog_keys;
        if self
            .dialog
            .as_ref()
            .is_some_and(|dialog| !matches!(dialog, Dialog::ProfileBannerCrop(_)))
        {
            if keys.origin.is_none() {
                keys.origin = Some((self.page, window.focused(cx)));
                keys.scope.focus(window);
            }
        } else if let Some((page, origin)) = keys.origin.take() {
            keys.items.clear();
            keys.scroll = ScrollHandle::new();
            if keys.scope.contains_focused(window, cx) {
                if self.editing_search {
                    self.search_focus.focus(window);
                } else {
                    origin
                        .filter(|_| self.page == page && self.dialog.is_none())
                        .unwrap_or_else(|| self.focus.clone())
                        .focus(window);
                }
            }
        }
    }

    pub(super) fn update_dialog_motion(&mut self, window: &mut Window) {
        let reduced = self.library.data.lyrics.reduce_motion;
        if let Some(dialog) = self.dialog.as_ref() {
            let mut presentation = dialog.clone();
            if let Dialog::PlaylistEditor(
                PlaylistEditor::Import(PlaylistImport::Loading { request, .. }),
                _,
            ) = &mut presentation
            {
                // A closing popover can keep painting without keeping the import alive.
                *request = None;
            }
            let motion = self.dialog_motion.get_or_insert_with(|| DialogMotion {
                dialog: presentation.clone(),
                page: self.page,
                reveal: Reveal::default(),
                amount: None,
            });
            if motion.page != self.page
                || std::mem::discriminant(&motion.dialog) != std::mem::discriminant(dialog)
                || dialog_anchor(&motion.dialog) != dialog_anchor(dialog)
            {
                motion.reveal = Reveal::default();
                if self
                    .dialog_keys
                    .items
                    .iter()
                    .any(|item| item.focus.is_focused(window))
                {
                    self.dialog_keys.scope.focus(window);
                }
                self.dialog_keys.items.clear();
                self.dialog_keys.scroll = ScrollHandle::new();
            }
            motion.dialog = presentation;
            motion.page = self.page;
        }
        if let Some(motion) = self.dialog_motion.as_mut() {
            if motion.page != self.page {
                self.dialog_motion = None;
                return;
            }
            let open = self.dialog.is_some();
            let previous = motion.amount;
            motion.amount = motion.reveal.update(open, reduced, window);
            if matches!(motion.dialog, Dialog::Notifications)
                && (motion.amount != previous || motion.amount.is_some_and(|amount| amount < 1.))
            {
                let titlebar = self.panes.titlebar.entity_id();
                window.on_next_frame(move |_, cx| cx.notify(titlebar));
            }
            if motion.amount.is_none() {
                self.dialog_motion = None;
            }
        }
    }

    pub(super) fn render_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let presentation = self.dialog_motion.as_ref()?;
        let amount = presentation.amount?;
        let dialog = presentation.dialog.clone();
        if matches!(dialog, Dialog::Notifications) {
            return None;
        }
        let interactive = self.dialog.is_some();
        let received_track = match &dialog {
            Dialog::ReceivedSong(share) => share.song.track.playable(),
            _ => None,
        };
        let dialog_cover = match &dialog {
            Dialog::Track(t, _, _) | Dialog::SendSong(t, _) => self.covers.get(t, window, cx),
            _ => received_track
                .as_ref()
                .and_then(|track| self.covers.get(track, window, cx)),
        };
        let session_dialog = matches!(dialog, Dialog::ListeningSession);
        let listening_room = session_dialog
            .then(|| self.listening_room_content(window, cx))
            .flatten();
        let items = RefCell::new(Vec::new());
        let previous_focus: HashMap<_, _> = std::mem::take(&mut self.dialog_keys.items)
            .into_iter()
            .map(|item| (item.id, item.focus))
            .collect();
        let scope = self.dialog_keys.scope.clone();
        let scroll = self.dialog_keys.scroll.clone();
        let track_scroll = matches!(dialog, Dialog::Track(..) | Dialog::Sidebar(..));
        let next_scroll_row = Cell::new(1);
        let scroll_row = || {
            track_scroll.then(|| {
                let index = next_scroll_row.get();
                next_scroll_row.set(index + 1);
                index
            })
        };
        let menu_divider = || {
            scroll_row();
            div()
                .flex_shrink_0()
                .mx(px(9.))
                .my(px(4.))
                .h(px(1.))
                .bg(rgb(palette().border))
        };
        let register_control =
            |id: ElementId, button: Stateful<Div>, scroll: Option<(ScrollHandle, usize)>| {
                if !interactive {
                    return button;
                }
                register_dialog_key(
                    &items,
                    &previous_focus,
                    id,
                    button,
                    scroll.map(|(handle, index)| DialogScroll::Item(handle, index)),
                    cx,
                )
            };
        let register = |id, button, index: Option<usize>| {
            register_control(id, button, index.map(|index| (scroll.clone(), index)))
        };
        let suggestion_scroll = self.session_panel_motion.suggestion_scroll.clone();
        let register_suggestion = |id, button, index| {
            register_control(id, button, Some((suggestion_scroll.clone(), index)))
        };
        let menu_item =
            |id: &'static str,
             label: String,
             kind: Icon,
             accent: u32,
             on_click: Box<dyn Fn(&mut Self, &mut Context<Self>)>| {
                let scroll_index = scroll_row();
                let label_color = if accent == palette().accent {
                    palette().text
                } else if accent == 0xff7a7a {
                    mix_color(palette().text, accent, 0.65)
                } else {
                    accent
                };
                let icon_color = if accent == palette().text {
                    palette().muted
                } else {
                    mix_color(palette().muted, accent, 0.42)
                };
                register(
                    id.into(),
                    div()
                        .id(id)
                        .px(px(7.))
                        .h(px(38.))
                        .flex_shrink_0()
                        .rounded(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .cursor_pointer()
                        .hover(|style| {
                            style
                                .bg(rgb(mix_color(palette().hover, palette().accent, 0.035)))
                                .border_color(rgb(palette().border))
                        })
                        .child(
                            div()
                                .size(px(26.))
                                .rounded(px(6.))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(rgb(mix_color(palette().card[0], palette().outline, 0.15)))
                                .child(draw_icon(kind, 15., rgb(icon_color).into())),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(text_px(14.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(label_color))
                                .truncate()
                                .child(label),
                        )
                        .on_click(cx.listener(move |s, _, _, cx| {
                            on_click(s, cx);
                            cx.notify();
                        })),
                    scroll_index,
                )
            };

        let banner_menu = matches!(&dialog, Dialog::ProfileBanner(_));
        let menu_position = match &dialog {
            Dialog::Track(_, _, position)
            | Dialog::Sidebar(_, position)
            | Dialog::Friend(_, position)
            | Dialog::AddTo(_, position)
            | Dialog::ProfileAvatar(position)
            | Dialog::OverviewCardSize(_, position)
            | Dialog::ThemePresetEditor(position)
            | Dialog::ThemePresetMenu(_, position)
            | Dialog::ProfileBanner(position) => Some(*position),
            _ => None,
        };
        let context_menu = |id, width| {
            context_menu_surface()
                .id(id)
                .occlude()
                .w(px(width))
                .p(px(7.))
                .flex()
                .flex_col()
                .gap(px(2.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        };
        let menu_header = || context_menu_header().mb(px(5.));
        let menu_heading = |title: String| {
            menu_header().child(
                div()
                    .min_w_0()
                    .text_size(text_px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette().heading))
                    .truncate()
                    .child(title),
            )
        };
        let primary_menu_action = |row: Stateful<Div>| {
            row.bg(rgb(mix_color(palette().card[0], palette().active, 0.35)))
                .border_color(rgb(palette().border))
        };
        let card: AnyElement = match dialog {
            Dialog::ThemePresetEditor(_) => {
                let name_focused = scope.is_focused(window)
                    || previous_focus
                        .get(&ElementId::from("theme-preset-name"))
                        .is_some_and(|focus| focus.is_focused(window));
                let input = home::inset_surface()
                    .id("theme-preset-name")
                    .flex_1()
                    .min_w_0()
                    .h(px(36.))
                    .px_2()
                    .flex()
                    .items_center()
                    .cursor_text()
                    .child(input_display(
                        &self.theme_preset_name,
                        interactive && name_focused,
                        "Theme name",
                    ));
                let save = pill_btn(
                    "save-theme-preset",
                    "Create",
                    true,
                    cx.listener(|s, _, _, cx| {
                        s.save_named_theme(cx);
                        cx.notify();
                    }),
                );
                context_menu("theme-preset-editor", 304.)
                    .child(menu_heading("New theme".into()))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_1()
                            .child(register("theme-preset-name".into(), input, None))
                            .child(register("save-theme-preset".into(), save, None)),
                    )
                    .when(!self.feedback.is_empty(), |menu| {
                        menu.child(
                            div()
                                .px_2()
                                .text_xs()
                                .text_color(rgb(0xff7a7a))
                                .child(self.feedback.clone()),
                        )
                    })
                    .child(menu_divider())
                    .child(menu_item(
                        "paste-theme-code",
                        "Paste theme code".into(),
                        Icon::Clipboard,
                        palette().text,
                        Box::new(|s, cx| s.paste_theme_code(cx)),
                    ))
                    .into_any_element()
            }
            Dialog::ThemePresetMenu(preset, _) => {
                let copy_preset = preset.clone();
                let send_preset = preset.clone();
                context_menu("theme-preset-menu", 196.)
                    .child(menu_item(
                        "send-theme",
                        "Send theme".into(),
                        Icon::Forward,
                        palette().text,
                        Box::new(move |s, _| {
                            s.dialog = Some(Dialog::SendTheme(
                                send_preset.clone(),
                                Rc::new(RefCell::new(ThemeShareDraft::default())),
                            ));
                        }),
                    ))
                    .child(menu_item(
                        "copy-theme-code",
                        "Copy theme code".into(),
                        Icon::Copy,
                        palette().text,
                        Box::new(move |s, cx| {
                            s.dialog = None;
                            if let Ok(code) = copy_preset.share_code() {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(code));
                                s.show_action_notice("Theme code copied", cx);
                            } else {
                                s.show_action_notice("Could not copy theme code", cx);
                            }
                        }),
                    ))
                    .child(menu_item(
                        "remove-theme",
                        "Remove theme".into(),
                        Icon::Trash,
                        0xff7a7a,
                        Box::new(move |s, cx| {
                            let removed = s.edit(|lib| lib.remove_theme_preset(preset.key()));
                            s.dialog = None;
                            match removed {
                                Some(true) => s.close_theme_picker(),
                                Some(false) => {}
                                None => s.show_action_notice("Could not remove theme", cx),
                            }
                        }),
                    ))
                    .into_any_element()
            }
            Dialog::Friend(peer, _) => {
                let contact = self
                    .library
                    .data
                    .social
                    .contacts
                    .get(&peer)
                    .filter(|contact| self.library.data.social.enabled && contact.mutual());
                let invite = self.friend_invite_action(peer);
                let invite_label = contact.and_then(|_| invite.label());
                context_menu("friend-context-menu", 240.)
                    .child(menu_heading(
                        contact
                            .map_or("Friend", crate::social::Contact::name)
                            .to_owned(),
                    ))
                    .when(
                        contact.is_some() && self.page != Page::Friend(peer),
                        |menu| {
                            menu.child(primary_menu_action(menu_item(
                                "friend-menu-view",
                                "Open profile".into(),
                                Icon::Person,
                                palette().accent,
                                Box::new(move |s, _| s.open_friend_profile(peer)),
                            )))
                        },
                    )
                    .when_some(invite_label, |menu, label| {
                        menu.child(menu_item(
                            "friend-menu-invite",
                            label.into(),
                            Icon::Radio,
                            palette().text,
                            Box::new(move |s, cx| {
                                s.dialog = None;
                                s.apply_friend_invite(peer, invite, cx);
                            }),
                        ))
                    })
                    .when(contact.is_some(), |menu| {
                        menu.child(menu_divider()).child(menu_item(
                            "friend-menu-remove",
                            "Remove friend".into(),
                            Icon::Trash,
                            0xff7a7a,
                            Box::new(move |s, cx| {
                                s.dialog = None;
                                s.remove_friend(peer, cx);
                            }),
                        ))
                    })
                    .into_any_element()
            }
            Dialog::OverviewCardSize(panel, _) => {
                use crate::library::OverviewWidth;
                let current = self.library.data.listener.overview_width(panel);
                let custom = match current {
                    OverviewWidth::Custom(percent) => Some(percent),
                    _ => None,
                };
                let choices = [
                    (
                        "overview-size-auto",
                        "Automatic width",
                        Icon::Grid,
                        OverviewWidth::Automatic,
                    ),
                    (
                        "overview-size-full",
                        "Full width",
                        Icon::Maximize(false),
                        OverviewWidth::Full,
                    ),
                    (
                        "overview-size-custom",
                        "Custom width",
                        Icon::Settings,
                        OverviewWidth::Custom(custom.unwrap_or(OverviewWidth::DEFAULT_CUSTOM)),
                    ),
                ];
                context_menu("overview-card-size", 218.)
                    .child(menu_heading(panel.title().into()))
                    .children(choices.map(|(id, label, icon, width)| {
                        let selected = current == width;
                        let color = if selected {
                            palette().accent
                        } else {
                            palette().text
                        };
                        menu_item(
                            id,
                            label.into(),
                            icon,
                            color,
                            Box::new(move |s, _| {
                                if !matches!(width, OverviewWidth::Custom(_)) {
                                    s.dialog = None;
                                }
                                if !selected {
                                    s.set_overview_width(panel, width);
                                }
                            }),
                        )
                        .when(selected, |row| {
                            primary_menu_action(row).child(draw_icon(
                                Icon::Check,
                                14.,
                                rgb(palette().muted).into(),
                            ))
                        })
                    }))
                    .when_some(custom, |menu, percent| {
                        let step = |id: &'static str, label: &'static str, value: u8| {
                            let enabled = value != percent;
                            let button = div()
                                .id(id)
                                .size(px(30.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(6.))
                                .bg(rgb(palette().pill))
                                .text_size(text_px(17.))
                                .text_color(rgb(if enabled {
                                    palette().text
                                } else {
                                    palette().dim
                                }))
                                .child(label);
                            if enabled {
                                register(
                                    id.into(),
                                    button
                                        .cursor_pointer()
                                        .hover(|style| style.bg(rgb(palette().hover)))
                                        .on_click(cx.listener(move |s, _, _, cx| {
                                            s.set_overview_width(
                                                panel,
                                                OverviewWidth::Custom(value),
                                            );
                                            cx.notify();
                                        })),
                                    None,
                                )
                            } else {
                                button
                            }
                        };
                        menu.child(
                            div()
                                .rounded(px(8.))
                                .bg(rgb(palette().panel))
                                .border_1()
                                .border_color(rgb(palette().border))
                                .mx(px(3.))
                                .mt(px(3.))
                                .p(px(5.))
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(step(
                                    "overview-width-decrease",
                                    "−",
                                    percent
                                        .saturating_sub(OverviewWidth::STEP)
                                        .max(OverviewWidth::MIN),
                                ))
                                .child(
                                    div()
                                        .text_size(text_px(15.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(palette().text))
                                        .child(format!("{percent}%")),
                                )
                                .child(step(
                                    "overview-width-increase",
                                    "+",
                                    (percent + OverviewWidth::STEP).min(OverviewWidth::MAX),
                                )),
                        )
                    })
                    .into_any_element()
            }
            Dialog::ProfileAvatar(_) => context_menu("profile-avatar-menu", 228.)
                .child(menu_heading("Profile picture".into()))
                .child(menu_item(
                    "profile-photo-remove",
                    "Remove picture".into(),
                    Icon::Trash,
                    0xff7a7a,
                    Box::new(|s, _| {
                        s.remove_listener_avatar();
                        s.dialog = None;
                    }),
                ))
                .into_any_element(),
            Dialog::ProfileBanner(_) => {
                use crate::library::ListenerBanner;
                let listener = &self.library.data.listener;
                let selected = listener.active_banner();
                let has_collage = !listener.banner_collage.is_empty();
                let style_item = |id, label: &'static str, icon, style| {
                    let active = selected == style;
                    menu_item(
                        id,
                        label.into(),
                        if active { Icon::Check } else { icon },
                        if active {
                            palette().accent
                        } else {
                            palette().text
                        },
                        Box::new(move |s, cx| {
                            s.dialog = None;
                            if active {
                                return;
                            }
                            if style == ListenerBanner::Collage && !has_collage {
                                s.create_listener_collage(cx);
                            } else {
                                s.select_listener_banner(style);
                            }
                        }),
                    )
                };
                context_menu("profile-banner-menu", 270.)
                    .child(menu_heading("Profile banner".into()))
                    .child(style_item(
                        "profile-use-collage",
                        "Listening amalgamation",
                        Icon::Grid,
                        ListenerBanner::Collage,
                    ))
                    .child(style_item(
                        "profile-default-banner",
                        "Default background",
                        Icon::Back,
                        ListenerBanner::Default,
                    ))
                    .when(!listener.banner.is_empty(), |el| {
                        el.child(style_item(
                            "profile-use-upload",
                            "Uploaded image",
                            Icon::Note,
                            ListenerBanner::Uploaded,
                        ))
                    })
                    .child(menu_divider())
                    .child(menu_item(
                        "profile-change-banner",
                        "Upload image or GIF…".into(),
                        Icon::Edit,
                        palette().text,
                        Box::new(|s, cx| {
                            s.dialog = None;
                            s.choose_listener_image(ProfileImage::Banner, cx);
                        }),
                    ))
                    .when(selected == ListenerBanner::Uploaded, |el| {
                        el.child(menu_item(
                            "profile-reposition-banner",
                            "Reposition image…".into(),
                            Icon::Grid,
                            palette().text,
                            Box::new(|s, _| s.reposition_listener_banner()),
                        ))
                    })
                    .when(has_collage, |el| {
                        el.child(menu_item(
                            "profile-create-collage",
                            "Refresh amalgamation".into(),
                            Icon::Repeat,
                            palette().text,
                            Box::new(|s, cx| {
                                s.dialog = None;
                                s.create_listener_collage(cx);
                            }),
                        ))
                    })
                    .when(!has_collage, |el| {
                        el.child(
                            div()
                                .px_3()
                                .py_2()
                                .text_xs()
                                .text_color(rgb(palette().muted))
                                .child("The amalgamation uses at least two different covers from your listening history."),
                        )
                    })
                    .into_any_element()
            }
            Dialog::ProfileBannerCrop(crop) => self.render_banner_crop(crop, window, cx),
            Dialog::SendSong(track, draft) => self
                .render_song_composer(
                    &track,
                    dialog_cover,
                    &draft.borrow(),
                    |id| {
                        previous_focus
                            .get(&ElementId::from(id))
                            .is_some_and(|focus| focus.is_focused(window))
                    },
                    window,
                    cx,
                    &register_control,
                )
                .into_any_element(),
            Dialog::ReceivedSong(share) => self
                .render_received_song(&share, received_track?, dialog_cover, window, cx, &register)
                .into_any_element(),
            Dialog::SendTheme(preset, draft) => self
                .render_theme_composer(&preset, &draft.borrow(), window, cx, &register_control)
                .into_any_element(),
            Dialog::Track(t, source, position) => {
                let cover = dialog_cover;
                let liked = self.is_liked(&t.id);
                let source = source.filter(|&(page, index)| {
                    self.track_at(page, index)
                        .is_some_and(|track| track.id == t.id)
                });
                let queued = source.is_some_and(|(page, _)| page == Page::Queue);
                let current = !queued && self.is_current_track(&t.id);
                let playing = current && self.state.can_pause();
                let release = self.album_for_track(&t);
                let album_artist = t.artist.clone();
                let song_link = format!("https://music.youtube.com/watch?v={}", t.id);
                let downloaded = self.downloads.path(&t.id).is_some();
                let downloading = self.pending_downloads.iter().any(|track| track.id == t.id);
                let suggestion = crate::social::SharedTrack::new(&t);
                let share_track = t.clone();
                let download_track = t.clone();
                let header_artists = Self::artist_links("track-menu-artists", &t.credits_cow(), cx);
                let (t1, t2, t3, t4, t5) = (t.clone(), t.clone(), t.clone(), t.clone(), t.clone());
                let mut list = div()
                    .id("track-menu-items")
                    .max_h((window.viewport_size().height - px(42.)).max(px(80.)))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .track_scroll(&scroll)
                    .overflow_y_scroll()
                    .child(
                        menu_header().child(cover_tile(cover, 46., 6.)).child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .text_size(text_px(15.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(palette().heading))
                                        .truncate()
                                        .child(t.title.clone()),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(palette().muted))
                                        .child(header_artists),
                                ),
                        ),
                    )
                    .when(
                        self.room_accepts_suggestions() && suggestion.video.is_some(),
                        |el| {
                            el.child(menu_item(
                                "dlg-suggest",
                                "Add to Suggestions".into(),
                                Icon::Plus,
                                palette().accent,
                                Box::new(move |s, cx| s.suggest_to_room(suggestion.clone(), cx)),
                            ))
                        },
                    )
                    .child(menu_item(
                        "dlg-play",
                        match (current, playing) {
                            (true, true) => "Pause",
                            (true, false) => "Resume",
                            _ => "Play now",
                        }
                        .into(),
                        if playing { Icon::Pause } else { Icon::Play },
                        palette().text,
                        Box::new(move |s, _| {
                            match source {
                                Some((Page::Search, _)) if s.page == Page::Search => {
                                    s.play_search_track(&t1.id);
                                }
                                Some((page, index)) => s.play_track_row(page, index, &t1.id),
                                None if s.is_current_track(&t1.id) => s.toggle(),
                                None => s.play(t1.clone()),
                            }
                            s.dialog = None;
                        }),
                    ))
                    .child(menu_item(
                        "dlg-next",
                        "Play next".into(),
                        Icon::Queue,
                        palette().text,
                        Box::new(move |s, cx| {
                            if let Some((Page::Queue, i)) = source {
                                let queue_len = s.queue.len();
                                if !s
                                    .track_at(Page::Queue, i)
                                    .is_some_and(|track| track.id == t2.id)
                                {
                                    s.dialog = None;
                                    return;
                                }
                                if i < queue_len {
                                    s.queue.remove(i);
                                } else {
                                    s.upcoming.remove(i - queue_len);
                                }
                            }
                            s.enqueue(t2.clone(), true, cx);
                            s.dialog = None;
                        }),
                    ))
                    .when(!queued, |el| {
                        el.child(menu_item(
                            "dlg-queue",
                            "Add to queue".into(),
                            Icon::Plus,
                            palette().text,
                            Box::new(move |s, cx| {
                                s.enqueue(t3.clone(), false, cx);
                                s.dialog = None;
                            }),
                        ))
                    })
                    .child(menu_divider())
                    .child(menu_item(
                        "dlg-like",
                        if liked {
                            "Remove from Liked Songs".into()
                        } else {
                            "Save to Liked Songs".into()
                        },
                        Icon::Heart(liked),
                        if liked {
                            palette().accent
                        } else {
                            palette().text
                        },
                        Box::new(move |s, cx| {
                            if s.like(t4.clone()) {
                                s.show_action_notice(
                                    if s.is_liked(&t4.id) {
                                        "Saved to Liked Songs"
                                    } else {
                                        "Removed from Liked Songs"
                                    },
                                    cx,
                                );
                            }
                            s.dialog = None;
                        }),
                    ))
                    .child(menu_item(
                        "dlg-addto",
                        "Add to playlist".into(),
                        Icon::Library,
                        palette().text,
                        Box::new(move |s, _| {
                            s.dialog = Some(Dialog::AddTo(t5.clone(), position));
                        }),
                    ))
                    .when_some(release, |list, release| {
                        list.child(menu_item(
                            "dlg-album",
                            "Go to album".into(),
                            Icon::Library,
                            palette().text,
                            Box::new(move |s, cx| {
                                s.open_album(release.clone(), album_artist.clone(), cx);
                            }),
                        ))
                    })
                    .child(menu_divider())
                    .child(menu_item(
                        "dlg-send-song",
                        "Send to a friend…".into(),
                        Icon::Person,
                        palette().accent,
                        Box::new(move |s, cx| {
                            s.open_song_composer(share_track.clone(), cx);
                        }),
                    ))
                    .child(menu_item(
                        "dlg-copy-link",
                        "Copy song link".into(),
                        Icon::Forward,
                        palette().text,
                        Box::new(move |s, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                song_link.clone(),
                            ));
                            s.show_action_notice("Song link copied", cx);
                            s.dialog = None;
                        }),
                    ))
                    .when(!downloading, |list| {
                        list.child(menu_item(
                            "dlg-download",
                            if downloaded {
                                "Remove download".into()
                            } else {
                                "Download".into()
                            },
                            Icon::Download,
                            palette().text,
                            Box::new(move |s, cx| {
                                if downloaded {
                                    s.remove_download(&download_track, cx);
                                } else {
                                    s.download(download_track.clone(), cx);
                                }
                            }),
                        ))
                    });
                if let Some((page @ (Page::Playlist(_) | Page::Queue), index)) = source {
                    let track_id = t.id.clone();
                    let label = if queued {
                        "Remove from queue"
                    } else {
                        "Remove from this playlist"
                    };
                    list = list.child(menu_divider()).child(menu_item(
                        "dlg-remove",
                        label.into(),
                        Icon::Trash,
                        0xff7a7a,
                        Box::new(move |s, cx| {
                            if s.page == page
                                && s.track_at(page, index)
                                    .is_some_and(|track| track.id == track_id)
                                && s.remove_row(index)
                            {
                                s.show_action_notice(
                                    if queued {
                                        "Removed from queue"
                                    } else {
                                        "Removed from playlist"
                                    },
                                    cx,
                                );
                            }
                            s.dialog = None;
                        }),
                    ));
                }
                context_menu("track-menu", 290.)
                    .child(list.when(downloading, |el| {
                        el.child(
                            div()
                                .px_3()
                                .py_2()
                                .text_sm()
                                .text_color(rgb(palette().muted))
                                .child("Download in progress"),
                        )
                    }))
                    .into_any_element()
            }
            Dialog::Sidebar(item, _) => {
                let page = item.page();
                let title = self.page_title(page);
                let hidden = self.library.data.sidebar.hidden_items.contains(&item);
                let playable = self.size_of(page) > 0
                    && matches!(
                        item,
                        crate::library::SidebarItem::Playlist(_)
                            | crate::library::SidebarItem::Liked
                    );
                let mut list = div()
                    .id("sidebar-menu-items")
                    .max_h((window.viewport_size().height - px(42.)).max(px(80.)))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .track_scroll(&scroll)
                    .overflow_y_scroll()
                    .child(menu_heading(title))
                    .child(primary_menu_action(menu_item(
                        "sb-open",
                        "Open".into(),
                        Icon::Forward,
                        palette().accent,
                        Box::new(move |s, _| {
                            s.navigate(page);
                        }),
                    )));
                if playable {
                    list = list
                        .child(menu_item(
                            "sb-play",
                            "Play".into(),
                            Icon::Play,
                            palette().text,
                            Box::new(move |s, _| {
                                s.play_from(page, 0);
                                s.dialog = None;
                            }),
                        ))
                        .child(menu_item(
                            "sb-shuffle",
                            "Shuffle".into(),
                            Icon::Shuffle,
                            palette().text,
                            Box::new(move |s, _| {
                                s.shuffle_play(page);
                                s.dialog = None;
                            }),
                        ));
                }
                list = list.child(menu_divider());
                let playlist_id = if let crate::library::SidebarItem::Playlist(id) = item {
                    let fav = self
                        .library
                        .data
                        .playlists
                        .iter()
                        .find(|p| p.id == id)
                        .is_some_and(|p| p.favorite);
                    list = list.child(menu_item(
                        "sb-fav",
                        if fav {
                            "Remove from Quick Access".into()
                        } else {
                            "Pin to Quick Access".into()
                        },
                        Icon::Heart(fav),
                        if fav {
                            palette().accent
                        } else {
                            palette().text
                        },
                        Box::new(move |s, _| {
                            s.edit(|lib| {
                                let p = lib.playlist_mut(id)?;
                                p.favorite = !p.favorite;
                                Ok(())
                            });
                            s.dialog = None;
                        }),
                    ));
                    Some(id)
                } else {
                    None
                };
                list = list.child(menu_item(
                    "sb-hide",
                    if hidden {
                        "Show in sidebar".into()
                    } else {
                        "Hide from sidebar".into()
                    },
                    if hidden { Icon::Check } else { Icon::Close },
                    if hidden {
                        palette().accent
                    } else {
                        palette().muted
                    },
                    Box::new(move |s, _| {
                        s.edit(|lib| {
                            if lib.sidebar.hidden_items.contains(&item) {
                                lib.sidebar.hidden_items.retain(|hidden| *hidden != item);
                            } else {
                                lib.sidebar.hidden_items.push(item);
                            }
                            Ok(())
                        });
                        s.dialog = None;
                    }),
                ));
                if let Some(id) = playlist_id {
                    list = list.child(menu_divider()).child(menu_item(
                        "sb-delete",
                        "Delete playlist".into(),
                        Icon::Trash,
                        0xff7a7a,
                        Box::new(move |s, _| {
                            s.dialog = Some(Dialog::Confirm(Confirmation::DeletePlaylist(id)));
                        }),
                    ));
                }
                context_menu("sidebar-menu", 230.)
                    .child(list)
                    .into_any_element()
            }
            Dialog::AddTo(t, position) => {
                let t_new = t.clone();
                let mut menu = context_menu("add-to-menu", 300.)
                    .max_h((window.viewport_size().height - px(36.)).min(px(380.)))
                    .gap_2()
                    .child(
                        menu_header()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(text_px(15.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(palette().heading))
                                    .child("Add to playlist"),
                            )
                            .child(icon_btn(
                                "addto-x",
                                Icon::Close,
                                15.,
                                palette().muted,
                                cx.listener(|s, _, _, cx| {
                                    s.dialog = None;
                                    cx.notify();
                                }),
                            )),
                    )
                    .child(primary_menu_action(menu_item(
                        "addto-new",
                        "New playlist".into(),
                        Icon::Plus,
                        palette().accent,
                        Box::new(move |s, _| {
                            s.open_playlist_editor(
                                PlaylistEditor::New(Some(t_new.clone())),
                                position,
                            );
                        }),
                    )));
                let playlists: Vec<_> = self
                    .library
                    .data
                    .playlists
                    .iter()
                    .map(|p| (p.id, p.name.clone(), p.tracks.iter().any(|x| x.id == t.id)))
                    .collect();
                let mut rows = div()
                    .id("addto-rows")
                    .track_scroll(&scroll)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_1();
                for (index, (id, name, present)) in playlists.into_iter().enumerate() {
                    let t_add = t.clone();
                    rows = rows.child(register(
                        ("addto-pl", id).into(),
                        div()
                            .id(("addto-pl", id))
                            .px_3()
                            .py_2()
                            .flex_shrink_0()
                            .rounded_md()
                            .flex()
                            .items_center()
                            .justify_between()
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(palette().hover)))
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.add_to(id, t_add.clone(), cx);
                                cx.notify();
                            }))
                            .child(div().text_sm().truncate().child(name))
                            .when(present, |el| {
                                el.child(draw_icon(Icon::Check, 15., rgb(palette().accent).into()))
                            }),
                        Some(index),
                    ));
                }
                menu = menu.child(rows);
                menu.into_any_element()
            }
            Dialog::Confirm(Confirmation::ClearQueue) => {
                let cancel = modal_button(
                    "del-cancel",
                    "Cancel",
                    None,
                    ButtonTone::Secondary,
                    cx.listener(|s, _, _, cx| {
                        s.dialog = None;
                        cx.notify();
                    }),
                );
                let clear = modal_button(
                    "del-confirm",
                    "Clear queue",
                    None,
                    ButtonTone::Primary,
                    cx.listener(|s, _, _, cx| {
                        s.queue.clear();
                        s.upcoming.clear();
                        if matches!(s.context, Page::Station(_)) {
                            s.context = Page::Radio;
                        }
                        s.sync_preload();
                        s.dialog = None;
                        s.show_action_notice("Queue cleared", cx);
                        cx.notify();
                    }),
                );
                context_menu_surface()
                    .id("confirmation-dialog")
                    .occlude()
                    .w(px(360.))
                    .max_w(window.viewport_size().width - px(24.))
                    .p(px(18.))
                    .flex()
                    .flex_col()
                    .gap(px(18.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(5.))
                            .child(modal_title("Clear your queue?"))
                            .child(div().text_sm().text_color(rgb(palette().muted)).child(
                                format!(
                                    "Remove {} from the playback queue.",
                                    song_count(self.size_of(Page::Queue))
                                ),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .items_center()
                            .gap(px(8.))
                            .child(register("del-cancel".into(), cancel, None))
                            .child(register("del-confirm".into(), clear, None)),
                    )
                    .into_any_element()
            }
            Dialog::Confirm(Confirmation::UnlinkDevice(peer)) => {
                let linked = self.linked_device().filter(|(id, _)| *id == peer);
                let detail = linked.map_or_else(
                    || "This device is already unlinked.".to_owned(),
                    |(_, platform)| {
                        format!(
                            "Sync with {} will stop. Both devices keep their libraries and listening history.",
                            platform.label(),
                        )
                    },
                );
                let cancel = modal_button(
                    "unlink-cancel",
                    "Cancel",
                    None,
                    ButtonTone::Secondary,
                    cx.listener(|s, _, _, cx| s.open_device_sync(cx)),
                );
                modal_surface()
                    .id("unlink-device-dialog")
                    .occlude()
                    .w(px(360.))
                    .max_w(window.viewport_size().width - px(24.))
                    .child(modal_title("Unlink device?"))
                    .child(div().text_sm().text_color(rgb(palette().muted)).child(detail))
                    .when(!self.feedback.is_empty(), |el| {
                        el.child(
                            div().text_xs().text_color(rgb(DESTRUCTIVE_TINT)).child(self.feedback.clone()),
                        )
                    })
                    .child(
                        modal_footer()
                            .justify_end()
                            .child(register("unlink-cancel".into(), cancel, None))
                            .when(linked.is_some(), |footer| {
                                footer.child(register(
                                    "unlink-confirm".into(),
                                    modal_button(
                                        "unlink-confirm",
                                        "Unlink",
                                        Some(Icon::Trash),
                                        ButtonTone::Destructive,
                                        cx.listener(move |s, _, _, cx| s.unlink_device(peer, cx)),
                                    ),
                                    None,
                                ))
                            }),
                    )
                    .into_any_element()
            }
            Dialog::Confirm(Confirmation::DeletePlaylist(id)) => {
                let location = if self.library.data.social.device_confirmed() {
                    "Your Library on both linked devices"
                } else {
                    "Your Library"
                };
                let detail = format!(
                    "This will delete “{}” from {location}.",
                    self.page_title(Page::Playlist(id)),
                );
                let confirm = modal_button(
                    "del-confirm",
                    "Delete playlist",
                    Some(Icon::Trash),
                    ButtonTone::Destructive,
                    cx.listener(move |s, _, _, cx| {
                        if s.edit(|lib| {
                            lib.playlists.retain(|p| p.id != id);
                            Ok(())
                        })
                        .is_some()
                        {
                            if s.page == Page::Playlist(id) {
                                s.navigate(Page::Playlists);
                            } else {
                                s.dialog = None;
                            }
                        }
                        cx.notify();
                    }),
                );
                modal_surface()
                    .id("confirmation-dialog")
                    .occlude()
                    .w(px(438.))
                    .max_w(window.viewport_size().width - px(24.))
                    .child(modal_header(
                        Icon::Library,
                        "Delete playlist?",
                        detail,
                        DESTRUCTIVE_TINT,
                    ))
                    .child(
                        modal_footer()
                            .justify_end()
                            .child(register(
                                "del-cancel".into(),
                                modal_button(
                                    "del-cancel",
                                    "Cancel",
                                    None,
                                    ButtonTone::Secondary,
                                    cx.listener(|s, _, _, cx| {
                                        s.dialog = None;
                                        cx.notify();
                                    }),
                                ),
                                None,
                            ))
                            .child(register("del-confirm".into(), confirm, None)),
                    )
                    .into_any_element()
            }
            Dialog::PlaylistEditor(editor, position) => {
                let input_id = ElementId::from("playlist-text");
                let text_focused = scope.is_focused(window)
                    || previous_focus
                        .get(&input_id)
                        .is_some_and(|f| f.is_focused(window));
                let editor = self.render_playlist_editor(
                    &editor,
                    position,
                    amount,
                    interactive,
                    window,
                    cx,
                    text_focused,
                    &|button| {
                        let id = gpui::Element::id(&button).expect("playlist controls have IDs");
                        register_control(id, button, None)
                    },
                );
                self.dialog_keys.items = items.into_inner();
                if interactive
                    && (scope.is_focused(window)
                        || previous_focus.values().any(|f| f.is_focused(window))
                            && !self
                                .dialog_keys
                                .items
                                .iter()
                                .any(|item| item.focus.is_focused(window)))
                {
                    self.dialog_keys
                        .items
                        .iter()
                        .find(|item| item.id == input_id)
                        .map_or(&scope, |item| &item.focus)
                        .focus(window);
                }
                return editor;
            }
            Dialog::ListeningSession => self
                .render_listening_room(
                    listening_room?,
                    window,
                    cx,
                    &register,
                    &register_suggestion,
                )?
                .into_any_element(),
            Dialog::DeviceSync => {
                if let Some(choice_view) = self.device_profile_choice() {
                    let local = choice_view.local.clone();
                    let remote = choice_view.remote.clone();
                    let choice = choice_view.choice;
                    let waiting = choice_view.waiting_confirm;
                    let identity_differs = choice_view.identity_differs;
                    let name_differs = choice_view.name_differs;
                    let art_differs = choice_view.art_differs;
                    let all_local = (!identity_differs || choice.use_local_identity)
                        && (!name_differs || choice.use_local_name)
                        && (!art_differs || choice.use_local_art);
                    let all_remote = (!identity_differs || !choice.use_local_identity)
                        && (!name_differs || !choice.use_local_name)
                        && (!art_differs || !choice.use_local_art);

                    let count_text = |count: u64, singular: &str, plural: &str| -> String {
                        if count == 1 {
                            format!("1 {singular}")
                        } else {
                            format!("{count} {plural}")
                        }
                    };
                    let profile_card = |id: &'static str,
                                        tag: &'static str,
                                        preview: &crate::device_sync::ProfilePreview,
                                        selected: bool,
                                        use_local: bool| {
                        let colors = palette();
                        let card_bg = if selected {
                            mix_color(colors.elevated, colors.accent, 0.12)
                        } else {
                            colors.elevated
                        };
                        let border = if selected {
                            colors.accent
                        } else {
                            colors.border
                        };
                        let banner = social::preview_photo(&preview.banner);
                        let avatar = social::preview_photo(&preview.avatar);
                        let display_name = if preview.name.trim().is_empty() {
                            "Unnamed listener".to_owned()
                        } else {
                            preview.name.clone()
                        };
                        let stats = format!(
                            "{} · {} · {} liked",
                            count_text(u64::from(preview.friends), "friend", "friends"),
                            count_text(u64::from(preview.playlists), "playlist", "playlists"),
                            preview.liked,
                        );
                        register(
                            id.into(),
                            div()
                                .id(id)
                                .flex_1()
                                .min_w_0()
                                .rounded(px(12.))
                                .border_1()
                                .border_color(rgb(border))
                                .bg(rgb(card_bg))
                                .overflow_hidden()
                                .when(!waiting, |el| el.cursor_pointer())
                                .hover(|style| {
                                    if waiting || selected {
                                        style
                                    } else {
                                        style.bg(rgb(mix_color(colors.elevated, colors.text, 0.04)))
                                    }
                                })
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    s.select_profile_card(use_local, cx);
                                }))
                                .child(
                                    div()
                                        .w_full()
                                        .h(px(50.))
                                        .relative()
                                        .overflow_hidden()
                                        .bg(linear_gradient(
                                            135.,
                                            linear_color_stop(
                                                rgb(mix_color(colors.home_glow, colors.accent, 0.25)),
                                                0.,
                                            ),
                                            linear_color_stop(rgb(colors.card[0]), 1.),
                                        ))
                                        .when_some(banner, |el, image| {
                                            el.child(
                                                img(image)
                                                    .size_full()
                                                    .object_fit(ObjectFit::Cover),
                                            )
                                        })
                                        .child(
                                            div()
                                                .absolute()
                                                .inset_0()
                                                .bg(linear_gradient(
                                                    180.,
                                                    linear_color_stop(rgba(0x00000018), 0.),
                                                    linear_color_stop(rgba(0x00000066), 1.),
                                                )),
                                        )
                                        .child(
                                            div()
                                                .absolute()
                                                .top(px(7.))
                                                .left(px(8.))
                                                .px(px(7.))
                                                .py(px(2.))
                                                .rounded(px(6.))
                                                .bg(rgba(0x00000088))
                                                .text_size(text_px(11.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(rgb(0xffffff))
                                                .child(tag),
                                        )
                                        .when(selected, |el| {
                                            el.child(
                                                div()
                                                    .absolute()
                                                    .top(px(7.))
                                                    .right(px(8.))
                                                    .size(px(20.))
                                                    .rounded_full()
                                                    .bg(rgb(colors.accent))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(draw_icon(
                                                        Icon::Check,
                                                        12.,
                                                        rgb(colors.on_accent).into(),
                                                    )),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .px(px(12.))
                                        .pb(px(12.))
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.))
                                        .child(
                                            div()
                                                .mt(px(-20.))
                                                .size(px(42.))
                                                .rounded_full()
                                                .overflow_hidden()
                                                .border_2()
                                                .border_color(rgb(card_bg))
                                                .bg(rgb(colors.pill))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .child(if let Some(photo) = avatar {
                                                    img(photo)
                                                        .size_full()
                                                        .rounded_full()
                                                        .object_fit(ObjectFit::Cover)
                                                        .into_any_element()
                                                } else {
                                                    draw_icon(
                                                        Icon::Person,
                                                        20.,
                                                        rgb(colors.muted).into(),
                                                    )
                                                    .into_any_element()
                                                }),
                                        )
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(colors.text))
                                                .truncate()
                                                .child(display_name),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(rgb(colors.muted))
                                                .child(stats),
                                        ),
                                ),
                            None,
                        )
                    };

                    let toggle_row = |label: &'static str,
                                      left_id: &'static str,
                                      left_text: SharedString,
                                      right_id: &'static str,
                                      right_text: SharedString,
                                      use_local: bool,
                                      on_pick: fn(&mut Desk, bool, &mut Context<Desk>)| {
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(palette().muted))
                                    .child(label),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(register(
                                        left_id.into(),
                                        action_button(
                                            left_id,
                                            left_text,
                                            None,
                                            if use_local {
                                                ButtonTone::Primary
                                            } else {
                                                ButtonTone::Secondary
                                            },
                                            cx.listener(move |s, _, _, cx| on_pick(s, true, cx)),
                                        )
                                        .h(px(28.))
                                        .rounded(px(7.))
                                        .max_w(px(140.)),
                                        None,
                                    ))
                                    .child(register(
                                        right_id.into(),
                                        action_button(
                                            right_id,
                                            right_text,
                                            None,
                                            if !use_local {
                                                ButtonTone::Primary
                                            } else {
                                                ButtonTone::Secondary
                                            },
                                            cx.listener(move |s, _, _, cx| on_pick(s, false, cx)),
                                        )
                                        .h(px(28.))
                                        .rounded(px(7.))
                                        .max_w(px(140.)),
                                        None,
                                    )),
                            )
                    };

                    let mut customize = div()
                        .rounded(px(10.))
                        .border_1()
                        .border_color(rgb(palette().border))
                        .bg(rgba((palette().elevated << 8) | 0x80))
                        .p(px(10.))
                        .flex()
                        .flex_col()
                        .gap(px(8.));
                    if identity_differs {
                        customize = customize.child(toggle_row(
                            "Friends profile",
                            "choice-id-local",
                            format!(
                                "This ({})",
                                count_text(u64::from(local.friends), "friend", "friends")
                            )
                            .into(),
                            "choice-id-remote",
                            format!(
                                "Other ({})",
                                count_text(u64::from(remote.friends), "friend", "friends")
                            )
                            .into(),
                            choice.use_local_identity,
                            Desk::set_profile_choice_identity,
                        ));
                    }
                    if name_differs {
                        customize = customize.child(toggle_row(
                            "Display name",
                            "choice-name-local",
                            local.name.clone().into(),
                            "choice-name-remote",
                            remote.name.clone().into(),
                            choice.use_local_name,
                            Desk::set_profile_choice_name,
                        ));
                    }
                    if art_differs {
                        customize = customize.child(toggle_row(
                            "Avatar & banner",
                            "choice-art-local",
                            "This computer".into(),
                            "choice-art-remote",
                            "Other computer".into(),
                            choice.use_local_art,
                            Desk::set_profile_choice_art,
                        ));
                    }

                    let dropped_friends = if identity_differs {
                        if choice.use_local_identity {
                            remote.friends
                        } else {
                            local.friends
                        }
                    } else {
                        0
                    };

                    let footer = modal_footer()
                        .justify_between()
                        .child(register(
                            "choice-cancel".into(),
                            modal_button(
                                "choice-cancel",
                                "Cancel",
                                None,
                                ButtonTone::Secondary,
                                cx.listener(|s, _, _, cx| s.cancel_profile_choice(cx)),
                            ),
                            None,
                        ))
                        .child(register(
                            "choice-confirm".into(),
                            modal_button(
                                "choice-confirm",
                                if waiting { "Linking…" } else { "Merge & Link" },
                                Some(Icon::Check),
                                ButtonTone::Primary,
                                cx.listener(|s, _, _, cx| s.confirm_profile_choice(cx)),
                            ),
                            None,
                        ));

                    modal_surface()
                        .id("device-sync-dialog")
                        .occlude()
                        .w(px(560.))
                        .max_w(window.viewport_size().width - px(24.))
                        .child(modal_header(
                            Icon::Person,
                            "Choose your synced profile",
                            "Both computers have existing profiles. Playlists, liked songs, and listening history from both will merge automatically.",
                            palette().accent,
                        ))
                        .child(
                            div()
                                .flex()
                                .gap(px(10.))
                                .child(profile_card(
                                    "choice-card-local",
                                    "This computer",
                                    &local,
                                    all_local,
                                    true,
                                ))
                                .child(profile_card(
                                    "choice-card-remote",
                                    "Other computer",
                                    &remote,
                                    all_remote,
                                    false,
                                )),
                        )
                        .when(identity_differs || name_differs || art_differs, |el| {
                            el.child(customize)
                        })
                        .when(dropped_friends > 0, |el| {
                            el.child(
                                div()
                                    .px(px(10.))
                                    .py(px(8.))
                                    .rounded(px(8.))
                                    .border_1()
                                    .border_color(rgb(palette().border))
                                    .text_xs()
                                    .text_color(rgb(palette().muted))
                                    .child(format!(
                                        "Friends stay linked to the chosen Friends profile. Re-add the other computer’s {} afterward.",
                                        count_text(
                                            u64::from(dropped_friends),
                                            "friend",
                                            "friends",
                                        ),
                                    )),
                            )
                        })
                        .when(!self.feedback.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(0xff7a7a))
                                    .text_center()
                                    .child(self.feedback.clone()),
                            )
                        })
                        .child(footer)
                        .into_any_element()
                } else if let Some((peer, platform)) = self
                    .linked_device()
                    .filter(|_| self.device_qr().is_none() && !self.joining_computer())
                {
                    let unlink = modal_button(
                        "unlink-device",
                        "Unlink",
                        None,
                        ButtonTone::Secondary,
                        cx.listener(move |s, _, _, cx| {
                            s.feedback.clear();
                            s.dialog = Some(Dialog::Confirm(Confirmation::UnlinkDevice(peer)));
                            cx.notify();
                        }),
                    );
                    let link_again = modal_button(
                        "link-again",
                        "Link again",
                        Some(Icon::QrCode),
                        ButtonTone::Secondary,
                        cx.listener(|s, _, _, cx| s.start_device_qr(cx)),
                    );
                    let close = modal_button(
                        "linked-close",
                        "Close",
                        None,
                        ButtonTone::Secondary,
                        cx.listener(|s, _, _, cx| {
                            s.close_device_sync();
                            cx.notify();
                        }),
                    );
                    modal_surface()
                        .id("linked-device-dialog")
                        .occlude()
                        .w(px(452.))
                        .max_w(window.viewport_size().width - px(24.))
                        .child(modal_title("Linked devices"))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .p_3()
                                .rounded(px(10.))
                                .border_1()
                                .border_color(rgb(palette().border))
                                .bg(rgb(palette().elevated))
                                .child(draw_icon(Icon::Device(platform), 24., rgb(palette().accent).into()))
                                .child(
                                    div().flex_1().min_w_0().flex().flex_col().gap_1()
                                        .child(div().text_sm().text_color(rgb(palette().text)).child(platform.label()))
                                        .child(div().text_xs().text_color(rgb(palette().muted)).child(self.device_status())),
                                )
                                .child(register("unlink-device".into(), unlink, None)),
                        )
                        .child(
                            modal_footer()
                                .justify_between()
                                .child(register("link-again".into(), link_again, None))
                                .child(register("linked-close".into(), close, None)),
                        )
                        .into_any_element()
                } else {
                let qr = self.device_qr();
                let expired = qr
                    .as_ref()
                    .is_some_and(|qr| qr.stage == crate::social::QrPairingStage::Expired);
                let body = if let Some(qr) = qr {
                    let status = match qr.stage {
                        crate::social::QrPairingStage::Connecting => format!(
                            "Connecting to sync relays… · expires in {}:{:02}",
                            qr.remaining_secs / 60,
                            qr.remaining_secs % 60
                        ),
                        crate::social::QrPairingStage::WaitingForScan => format!(
                            "Code ready · expires in {}:{:02}",
                            qr.remaining_secs / 60,
                            qr.remaining_secs % 60
                        ),
                        crate::social::QrPairingStage::WaitingForChoice => {
                            "Other computer is choosing which profile to keep…".to_owned()
                        }
                        crate::social::QrPairingStage::Handshaking => {
                            "Finishing the device link…".to_owned()
                        }
                        crate::social::QrPairingStage::Expired => {
                            "This QR code expired. Generate a new one to continue.".to_owned()
                        }
                    };
                    let center = if expired {
                        div()
                            .size(px(244.))
                            .rounded(px(14.))
                            .border_1()
                            .border_color(rgb(palette().border))
                            .bg(rgb(palette().elevated))
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .gap(px(10.))
                            .p_4()
                            .child(draw_icon(Icon::QrCode, 34., rgb(palette().muted).into()))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(palette().muted))
                                    .text_center()
                                    .child("QR code expired"),
                            )
                            .into_any_element()
                    } else {
                        let width = qr.width;
                        let modules = qr.modules.to_vec();
                        div()
                            .p(px(22.))
                            .rounded(px(14.))
                            .bg(rgb(0xffffff))
                            .border_1()
                            .border_color(rgba(0xffffff38))
                            .child(
                                canvas(
                                    |_, _, _| {},
                                    move |bounds, _, window, _| {
                                        if width == 0 {
                                            return;
                                        }
                                        let side = bounds.size.width.min(bounds.size.height);
                                        let cell = side / width as f32;
                                        let origin = bounds.origin
                                            + point(
                                                (bounds.size.width - side) * 0.5,
                                                (bounds.size.height - side) * 0.5,
                                            );
                                        let ink: gpui::Hsla = rgb(0x111115).into();
                                        let overlap = gpui::px(0.25);
                                        for y in 0..width {
                                            let mut x = 0;
                                            while x < width {
                                                if !modules[y * width + x] {
                                                    x += 1;
                                                    continue;
                                                }
                                                let start = x;
                                                while x < width && modules[y * width + x] {
                                                    x += 1;
                                                }
                                                window.paint_quad(gpui::fill(
                                                    gpui::Bounds::new(
                                                        origin
                                                            + point(
                                                                cell * start as f32,
                                                                cell * y as f32,
                                                            ),
                                                        gpui::size(
                                                            cell * (x - start) as f32 + overlap,
                                                            cell + overlap,
                                                        ),
                                                    ),
                                                    ink,
                                                ));
                                            }
                                        }
                                    },
                                )
                                .size(px(200.)),
                            )
                            .into_any_element()
                    };
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(10.))
                        .child(center)
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(palette().muted))
                                .text_center()
                                .child(status),
                        )
                        .when(!expired, |el| {
                            el.child(register(
                                "qr-copy".into(),
                                action_button(
                                    "qr-copy",
                                    "Copy pairing code",
                                    Some(Icon::Copy),
                                    ButtonTone::Secondary,
                                    cx.listener(|s, _, _, cx| s.copy_device_qr(cx)),
                                )
                                .h(px(32.))
                                .rounded(px(8.)),
                                None,
                            ))
                        })
                        .into_any_element()
                } else {
                    div()
                        .h(px(244.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_sm()
                        .text_color(rgb(palette().muted))
                        .text_center()
                        .child(self.device_status())
                        .into_any_element()
                };
                let mut footer = modal_footer().justify_between().child(register(
                    "qr-paste-code".into(),
                    modal_button(
                        "qr-paste-code",
                        "Paste pairing code",
                        Some(Icon::Clipboard),
                        ButtonTone::Secondary,
                        cx.listener(|s, _, window, cx| s.paste_device_code(window, cx)),
                    ),
                    None,
                ));
                let mut right = div().flex().items_center().gap(px(8.));
                if expired || (self.device_qr().is_none() && !self.joining_computer()) {
                    right = right.child(register(
                        "qr-refresh".into(),
                        modal_button(
                            "qr-refresh",
                            if expired { "New code" } else { "Link device" },
                            Some(Icon::QrCode),
                            ButtonTone::Primary,
                            cx.listener(|s, _, _, cx| {
                                s.feedback.clear();
                                s.start_device_qr(cx);
                            }),
                        ),
                        None,
                    ));
                }
                right = right.child(register(
                    "qr-close".into(),
                    modal_button(
                        "qr-close",
                        "Close",
                        None,
                        ButtonTone::Secondary,
                        cx.listener(|s, _, _, cx| {
                            s.close_device_sync();
                            cx.notify();
                        }),
                    ),
                    None,
                ));
                footer = footer.child(right);
                modal_surface()
                    .id("device-sync-dialog")
                    .occlude()
                    .w(px(452.))
                    .max_w(window.viewport_size().width - px(24.))
                    .child(modal_header(
                        Icon::QrCode,
                        "Link a device",
                        "On Android, scan this QR code from Profile → Sync devices. To link two computers, copy the pairing code here and paste it in Device Sync on the other computer.",
                        palette().accent,
                    ))
                    .child(body)
                    .when(!self.feedback.is_empty(), |el| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(rgb(0xff7a7a))
                                .text_center()
                                .child(self.feedback.clone()),
                        )
                    })
                    .child(footer)
                    .into_any_element()
                }
            }
            Dialog::Notifications => return None,
        };

        self.dialog_keys.items = items.into_inner();
        if interactive
            && (window.keyboard_focus_visible()
                || matches!(self.dialog, Some(Dialog::ThemePresetEditor(_))))
            && scope.is_focused(window)
            && (menu_position.is_some()
                || matches!(self.dialog, Some(Dialog::Confirm(_) | Dialog::DeviceSync)))
            && let Some(first) = self.dialog_keys.items.first()
        {
            first.focus.focus(window);
        }
        if previous_focus
            .values()
            .any(|focus| focus.is_focused(window))
            && !self
                .dialog_keys
                .items
                .iter()
                .any(|item| item.focus.is_focused(window))
        {
            scope.focus(window);
        }
        let card = motion::panel_fade(card, amount);
        if let Some(position) = menu_position {
            return Some(
                deferred(motion::pointer_events(
                    div()
                        .id("track-menu-overlay")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .when(interactive, |el| el.track_focus(&scope))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|s, _, _, cx| {
                                s.dialog = None;
                                cx.notify();
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(|s, _, _, cx| {
                                s.dialog = None;
                                cx.notify();
                            }),
                        )
                        .child(
                            anchored()
                                .anchor(if banner_menu {
                                    gpui::Corner::TopRight
                                } else {
                                    gpui::Corner::TopLeft
                                })
                                .position(
                                    position
                                        + point(
                                            px(if banner_menu { -4. } else { 4. }),
                                            px(6. * amount),
                                        ),
                                )
                                .snap_to_window_with_margin(gpui::Edges::all(px(12.)))
                                .child(card),
                        ),
                    interactive,
                ))
                .with_priority(1)
                .into_any_element(),
            );
        }

        let veil = |color: u32, opacity: f32| gpui::Rgba {
            a: amount * opacity,
            ..rgb(color)
        };
        Some(motion::pointer_events(
            div()
                .id("dialog-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .when(
                    interactive && !matches!(self.dialog, Some(Dialog::ProfileBannerCrop(_))),
                    |el| el.track_focus(&scope),
                )
                .bg(linear_gradient(
                    155.,
                    linear_color_stop(veil(mix_color(0, palette().home_glow, 0.30), 0.58), 0.),
                    linear_color_stop(veil(0, 0.74), 1.),
                ))
                .flex()
                .items_center()
                .justify_center()
                .when(session_dialog, |el| {
                    el.on_mouse_move(cx.listener(|s, event: &gpui::MouseMoveEvent, _, cx| {
                        if let Some(redraw) = s.move_room_pointer(event) {
                            if redraw {
                                cx.notify();
                            }
                            cx.stop_propagation();
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|s, event: &gpui::MouseUpEvent, window, cx| {
                            if s.finish_suggestion_drag(event.position, window) {
                                cx.notify();
                            }
                        }),
                    )
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|s, _, _, cx| {
                        if matches!(s.dialog, Some(Dialog::ProfileBannerCrop(_))) {
                            s.cancel_listener_banner_crop();
                        } else if matches!(s.dialog, Some(Dialog::DeviceSync)) {
                            s.close_device_sync();
                        } else {
                            s.dialog = None;
                            s.feedback.clear();
                        }
                        cx.notify();
                    }),
                )
                .child(div().relative().top(px(8.) * (1. - amount)).child(card)),
            interactive,
        ))
    }
}
