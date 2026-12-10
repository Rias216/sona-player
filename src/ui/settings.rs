use super::color_picker::ThemeColor;
use super::fonts::UiFont;
use super::*;
use crate::library::{
    CustomTheme, EQ_FREQS, EQ_LABELS, EqPreset, EqualizerPreferences, SidebarItem,
    SidebarPreferences, Theme, ThemeChoice, ThemeColors, ThemePreset,
};
use crate::playback::engine::eq_magnitude_db;
use anyhow::Context as _;

const RAIL_WIDTH: f32 = 61.;
const COLLAPSE_AT: f32 = 138.;
const SIDEBAR_DURATION: Duration = Duration::from_millis(260);

impl SidebarItem {
    pub(super) fn page(self) -> Page {
        match self {
            Self::Home | Self::NightDrive => Page::Home,
            Self::Search => Page::Search,
            Self::Queue => Page::Queue,
            Self::Liked => Page::Liked,
            Self::Playlists => Page::Playlists,
            Self::Albums => Page::Albums,
            Self::Artists => Page::Artists,
            Self::Radio => Page::Radio,
            Self::Mixes => Page::Mixes,
            Self::Downloads => Page::Downloads,
            Self::Recent => Page::Recent,
            Self::Profile => Page::Profile,
            Self::Playlist(id) => Page::Playlist(id),
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::Home | Self::NightDrive => Icon::Home(false),
            Self::Search => Icon::Search,
            Self::Queue => Icon::Queue,
            Self::Liked => Icon::Heart(true),
            Self::Playlists => Icon::Note,
            Self::Albums => Icon::Library,
            Self::Artists => Icon::Person,
            Self::Radio => Icon::Radio,
            Self::Mixes => Icon::Grid,
            Self::Downloads => Icon::Download,
            Self::Recent => Icon::Clock,
            Self::Profile => Icon::Person,
            Self::Playlist(_) => Icon::Note,
        }
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn sidebar_item_key(item: SidebarItem) -> u64 {
    std::hash::BuildHasher::hash_one(
        &std::hash::BuildHasherDefault::<std::hash::DefaultHasher>::default(),
        item,
    )
}

pub(super) fn sidebar_row_height(open: f32, artwork: bool) -> f32 {
    if artwork {
        lerp(44., 52., open)
    } else {
        lerp(41., 44., open)
    }
}

fn keycap(label: &'static str) -> Div {
    div()
        .px_2()
        .py(px(2.))
        .rounded(px(5.))
        .bg(rgb(palette().active))
        .border_1()
        .border_color(rgba(0xffffff22))
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(palette().heading))
        .child(label)
}

pub(super) fn settings_card(
    title: &'static str,
    subtitle: &'static str,
    header_right: Option<AnyElement>,
    body: Div,
) -> Div {
    div()
        .p_5()
        .rounded(px(12.))
        .bg(rgb(palette().elevated))
        .border_1()
        .border_color(rgb(palette().border))
        .flex()
        .flex_col()
        .gap_4()
        .child(
            div()
                .flex()
                .items_start()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(140.))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(palette().text))
                                .child(title),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(palette().muted))
                                .child(subtitle),
                        ),
                )
                .when_some(header_right, |el, right| {
                    el.child(div().flex_shrink_0().child(right))
                }),
        )
        .child(body)
}

impl Desk {
    pub(super) fn clamp_sidebar_width(width: f32, window: &Window) -> f32 {
        if width < COLLAPSE_AT {
            return RAIL_WIDTH;
        }
        width.clamp(
            160.,
            (f32::from(window.viewport_size().width) / UI_SCALE * 0.36).clamp(160., 420.),
        )
    }

    fn expanded_sidebar_width(&self, window: &Window) -> f32 {
        let width = f32::from(window.viewport_size().width) / UI_SCALE;
        Self::clamp_sidebar_width(
            self.library
                .data
                .sidebar
                .width
                .unwrap_or_else(|| {
                    if width < 820. {
                        165.
                    } else if width < 1040. {
                        194.
                    } else {
                        244.
                    }
                })
                .max(160.),
            window,
        )
    }

    pub(crate) fn sidebar_width(&self, window: &Window) -> f32 {
        let settings = &self.library.data.sidebar;
        if let Some(width) = self.sidebar_drag_width {
            return width;
        }
        let target = if settings.collapsed {
            RAIL_WIDTH
        } else {
            self.expanded_sidebar_width(window)
        };
        if let Some((from, started)) = self.sidebar_motion {
            let time = (started.elapsed().as_secs_f32() / SIDEBAR_DURATION.as_secs_f32()).min(1.);
            from + (target - from) * motion::ease_out(time)
        } else {
            target
        }
    }

    pub(crate) fn toggle_sidebar(&mut self, window: &Window) {
        let from = self.sidebar_width(window);
        if self
            .edit(|lib| {
                lib.sidebar.collapsed = !lib.sidebar.collapsed;
                Ok(())
            })
            .is_some()
        {
            if self.library.data.sidebar.collapsed {
                self.sidebar_customizing = false;
            }
            self.sidebar_motion = (!self.library.data.lyrics.reduce_motion)
                .then(|| (from, std::time::Instant::now()));
        }
    }

    pub(super) fn update_sidebar_motion(&mut self, window: &Window) {
        if let Some((_, started)) = self.sidebar_motion {
            if self.library.data.lyrics.reduce_motion || started.elapsed() >= SIDEBAR_DURATION {
                self.sidebar_motion = None;
            } else {
                window.request_animation_frame();
            }
        }
    }

    pub(super) fn finish_sidebar_drag(&mut self) {
        if let Some(width) = self.sidebar_drag_width.take() {
            self.edit(|library| {
                library.sidebar.collapsed = width < COLLAPSE_AT;
                if !library.sidebar.collapsed {
                    library.sidebar.width = Some(width);
                }
                Ok(())
            });
            if self.library.data.sidebar.collapsed {
                self.sidebar_customizing = false;
            }
        }
    }

    pub(super) fn update_sidebar_drag(
        &mut self,
        start: Pixels,
        width: f32,
        x: Pixels,
        window: &Window,
    ) {
        let delta = f32::from(x - start) / UI_SCALE;
        if delta.abs() >= 1. || self.sidebar_drag_width.is_some() {
            self.sidebar_drag_width = Some(Self::clamp_sidebar_width(width + delta, window));
        }
    }

    pub(super) fn sidebar_toggle(&self, cx: &Context<Self>) -> Stateful<Div> {
        let collapsed = self.library.data.sidebar.collapsed;
        keyboard_control(icon_btn(
            "toggle-sidebar",
            Icon::Sidebar,
            17.,
            if collapsed {
                palette().dim
            } else {
                palette().text
            },
            cx.listener(|s, _, window, cx| {
                s.toggle_sidebar(window);
                cx.notify();
            }),
        ))
        .flex_shrink_0()
        .tooltip(move |_, cx| {
            cx.new(|_| {
                SidebarTooltip(
                    if collapsed {
                        "Expand sidebar"
                    } else {
                        "Collapse sidebar"
                    }
                    .into(),
                )
            })
            .into()
        })
    }

    pub(super) fn reorder_sidebar(&mut self, from: SidebarItem, to: SidebarItem) {
        if from == to {
            return;
        }
        self.edit(|lib| {
            let mut order = lib.sidebar_items();
            if let Some(source) = order.iter().position(|item| *item == from)
                && let Some(target) = order.iter().position(|item| *item == to)
            {
                order.remove(source);
                order.insert(target, from);
                lib.sidebar.order = order;
            }
            Ok(())
        });
    }

    fn toggle_sidebar_item(&mut self, item: SidebarItem) {
        self.edit(|lib| {
            if lib.sidebar.hidden_items.contains(&item) {
                lib.sidebar.hidden_items.retain(|hidden| *hidden != item);
            } else {
                lib.sidebar.hidden_items.push(item);
            }
            Ok(())
        });
    }

    pub(super) fn render_sidebar(
        &mut self,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use SidebarItem::*;
        let expanded_w = self.expanded_sidebar_width(window);
        let open_t = ((width - RAIL_WIDTH) / (expanded_w - RAIL_WIDTH).max(1.)).clamp(0., 1.);
        let rail = width < COLLAPSE_AT;
        let text_t = ((open_t - 0.16) / 0.64).clamp(0., 1.);
        let label_alpha = text_t * text_t * (3. - 2. * text_t);
        let customizing = self.sidebar_customizing && text_t > 0.45;

        let all = self.library.data.sidebar_items();
        let hidden_count = self
            .library
            .data
            .sidebar
            .hidden_items
            .iter()
            .filter(|item| all.contains(item))
            .count();
        let items_to_show: Vec<_> = if customizing {
            all
        } else {
            all.into_iter()
                .filter(|item| !self.library.data.sidebar.hidden_items.contains(item))
                .collect()
        };

        let gap = window.rem_size() * 0.25;
        let mut list = div().flex().flex_col().gap(gap);
        let resizing = self.sidebar_motion.is_some() || self.sidebar_drag_width.is_some();
        let layout = self.sidebar_reorder.layout(
            items_to_show,
            &self.sidebar_scroll,
            resizing || self.library.data.lyrics.reduce_motion,
            window,
        );
        for &item in &layout.order {
            let key = sidebar_item_key(item);
            let page = item.page();
            let hidden = self.library.data.sidebar.hidden_items.contains(&item);
            let mut row = match item {
                Liked => self.sidebar_playlist(
                    "lib-liked",
                    "Liked Songs".into(),
                    song_count(self.library.data.liked.len()),
                    liked_badge(36., 5.),
                    page,
                    open_t,
                    hidden,
                    cx,
                ),
                Playlist(id) => {
                    let Some(playlist) = self
                        .library
                        .data
                        .playlists
                        .iter()
                        .find(|playlist| playlist.id == id)
                    else {
                        continue;
                    };
                    let art = playlist_artwork(playlist, 36., 5., &mut self.covers, window, cx);
                    self.sidebar_playlist(
                        ("lib-playlist", id),
                        playlist.name.clone(),
                        song_count(playlist.tracks.len()),
                        art,
                        page,
                        open_t,
                        hidden,
                        cx,
                    )
                }
                _ => {
                    let (id, title, icon) = match item {
                        Home => ("nav-home", "Home", Icon::Home(false)),
                        Search => ("nav-search", "Search", Icon::Search),
                        Queue => ("nav-queue", "Queue", Icon::Queue),
                        Playlists => ("lib-playlists", "Playlists", Icon::Note),
                        Albums => ("lib-albums", "Albums", Icon::Library),
                        Artists => ("lib-artists", "Artists", Icon::Person),
                        Radio => ("lib-radio", "Radio", Icon::Radio),
                        Mixes => ("lib-mixes", "Mixes", Icon::Grid),
                        Downloads => ("lib-downloads", "Downloads", Icon::Download),
                        Recent => ("lib-recent", "Recently played", Icon::Clock),
                        Profile | NightDrive => continue,
                        Liked | Playlist(_) => {
                            unreachable!("playlist rows handled above")
                        }
                    };
                    self.nav_row(id, title, icon, page, open_t, hidden, cx)
                }
            };
            row = row.border_1().border_color(rgba(0x00000000));
            if customizing {
                row = row.child(
                    div()
                        .flex_shrink_0()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(pill_btn(
                            ("sidebar-inline-toggle", key),
                            if hidden { "Show" } else { "Hide" },
                            hidden,
                            cx.listener(move |s, _, _, cx| {
                                cx.stop_propagation();
                                s.toggle_sidebar_item(item);
                                cx.notify();
                            }),
                        )),
                );
            }

            let tooltip = self.page_title(page);
            let row = row
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |s, event: &gpui::MouseDownEvent, _, cx| {
                        s.close_search();
                        s.dialog = Some(Dialog::Sidebar(item, event.position));
                        cx.notify();
                    }),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |s, event: &gpui::MouseDownEvent, window, _| {
                        s.sidebar_reorder.start(
                            item,
                            event.position,
                            &s.sidebar_scroll,
                            motion::ReorderAnchor::Row,
                            window,
                        );
                    }),
                )
                .when(layout.is_lifted(item), |el| {
                    el.bg(rgb(palette().active))
                        .border_color(rgba(accent_rgba(0x88)))
                        .shadow_md()
                })
                .when(rail, |row| {
                    row.tooltip(move |_, cx| cx.new(|_| SidebarTooltip(tooltip.clone())).into())
                });
            list = list.child(layout.item(("sidebar-row-position", key), item, row));
        }

        let full_px = if expanded_w < 210. { 8. } else { 13. };
        let scroll_px = lerp(6., full_px, open_t);
        div()
            .id("sidebar")
            .relative()
            .w(px(width))
            .h_full()
            .overflow_hidden()
            .min_h_0()
            .flex_shrink_0()
            .bg(rgb(palette().sidebar))
            .border_r_1()
            .border_color(rgb(palette().border))
            .child(
                div()
                    .id("sidebar-scroll")
                    .h_full()
                    .track_scroll(&self.sidebar_scroll)
                    .overflow_y_scroll()
                    .px(px(scroll_px))
                    .pb_4()
                    .child(
                        div()
                            .h(px(52.))
                            .pl(px(lerp(9., 8., open_t)))
                            .pr(px(lerp(9., 0., open_t)))
                            .flex()
                            .items_center()
                            .gap(px(lerp(0., 4., text_t)))
                            .when(text_t > 0.01, |el| {
                                el.child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .opacity(label_alpha)
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .whitespace_nowrap()
                                        .child("Your Library"),
                                )
                            })
                            .when(text_t > 0.25, |el| {
                                el.child(
                                    icon_btn(
                                        "customize-sidebar",
                                        Icon::Edit,
                                        15.,
                                        if self.sidebar_customizing {
                                            palette().accent
                                        } else {
                                            palette().muted
                                        },
                                        cx.listener(|s, _, _, cx| {
                                            s.sidebar_customizing = !s.sidebar_customizing;
                                            cx.notify();
                                        }),
                                    )
                                    .opacity(label_alpha)
                                    .tooltip(|_, cx| {
                                        cx.new(|_| SidebarTooltip("Customize sidebar items".into()))
                                            .into()
                                    }),
                                )
                            })
                            .child(
                                icon_btn(
                                    "new-playlist",
                                    Icon::Plus,
                                    17.,
                                    palette().text,
                                    cx.listener(|s, event: &ClickEvent, window, cx| {
                                        s.focus.focus(window);
                                        s.open_playlist_editor(
                                            PlaylistEditor::New(None),
                                            event.position(),
                                        );
                                        cx.notify();
                                    }),
                                )
                                .tooltip(|_, cx| {
                                    cx.new(|_| SidebarTooltip("Create or import a playlist".into()))
                                        .into()
                                }),
                            ),
                    )
                    .when(customizing, |el| {
                        el.child(
                            div()
                                .mb_2()
                                .px_2()
                                .py(px(7.))
                                .rounded(px(8.))
                                .bg(rgb(palette().hover))
                                .border_1()
                                .border_color(rgba(accent_rgba(0x28)))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(palette().muted))
                                        .truncate()
                                        .child(if hidden_count > 0 {
                                            format!("{hidden_count} hidden")
                                        } else {
                                            "Drag or hide".into()
                                        }),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .gap_1()
                                        .when(hidden_count > 0, |row| {
                                            row.child(pill_btn(
                                                "sidebar-show-all",
                                                "Show all",
                                                false,
                                                cx.listener(|s, _, _, cx| {
                                                    s.edit(|lib| {
                                                        lib.sidebar.hidden_items.clear();
                                                        Ok(())
                                                    });
                                                    cx.notify();
                                                }),
                                            ))
                                        })
                                        .child(pill_btn(
                                            "sidebar-customize-done",
                                            "Done",
                                            true,
                                            cx.listener(|s, _, _, cx| {
                                                s.sidebar_customizing = false;
                                                cx.notify();
                                            }),
                                        )),
                                ),
                        )
                    })
                    .child(list),
            )
            .child(
                div()
                    .id("sidebar-resize")
                    .absolute()
                    .right_0()
                    .top_0()
                    .h_full()
                    .w(px(7.))
                    .cursor_col_resize()
                    .hover(|s| s.bg(rgba(accent_rgba(0x35))))
                    .when(matches!(self.drag, Some(Drag::Sidebar { .. })), |el| {
                        el.bg(rgba(accent_rgba(0x35)))
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, e: &gpui::MouseDownEvent, _, cx| {
                            s.drag = Some(Drag::Sidebar {
                                start: e.position.x,
                                width,
                            });
                            if s.sidebar_motion.take().is_some() {
                                s.sidebar_drag_width = Some(width);
                            }
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    ),
            )
            .into_any_element()
    }

    pub(crate) fn select_settings_section(&mut self, section: SettingsSection) {
        if self.settings_section == section {
            return;
        }
        self.theme_preset_name = Input::default();
        self.theme_edit = None;
        self.theme_picker_motion = Default::default();
        self.settings_slider_drag = None;
        self.sidebar_settings_reorder.cancel();
        self.theme_reorder.cancel();
        self.theme_preset_arrival = None;
        self.settings_section = section;
        self.settings_tab_changed =
            (!self.library.data.lyrics.reduce_motion).then(std::time::Instant::now);
        self.scroll.set_offset(point(px(0.), px(0.)));
    }

    pub(super) fn render_settings(&mut self, window: &Window, cx: &mut Context<Self>) -> Div {
        let sections = [
            (
                SettingsSection::Audio,
                "audio",
                "Audio & EQ",
                "Equalizer, loudness, playback",
                Icon::Speaker(false),
            ),
            (
                SettingsSection::Appearance,
                "appearance",
                "Appearance",
                "Workspace & sidebar items",
                Icon::Sidebar,
            ),
            (
                SettingsSection::Lyrics,
                "lyrics",
                "Lyrics Theater",
                "Theme presets & backdrop",
                Icon::Lyrics,
            ),
            (
                SettingsSection::Integrations,
                "integrations",
                "Integrations",
                "Discord Rich Presence",
                Icon::Bell,
            ),
            (
                SettingsSection::Shortcuts,
                "shortcuts",
                "Shortcuts",
                "Keyboard reference",
                Icon::Forward,
            ),
        ];

        let active_section = self.settings_section;
        let eq_active = self.library.data.playback.equalizer.enabled;
        let content_width =
            f32::from(window.viewport_size().width) / UI_SCALE - self.sidebar_width(window);
        let split_layout = content_width >= 780.;
        let wide_inner = content_width >= 1060.;

        let nav_rail = if split_layout {
            div()
                .w(px(228.))
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap(px(4.))
                .children(
                    sections
                        .into_iter()
                        .map(|(section, id, title, desc, icon)| {
                            let selected = active_section == section;
                            keyboard_control(
                                div().id(SharedString::from(format!("settings-nav-{id}"))),
                            )
                            .relative()
                            .px(px(12.))
                            .py(px(10.))
                            .rounded(px(10.))
                            .border_1()
                            .border_color(rgba(if selected {
                                accent_rgba(0x28)
                            } else {
                                0x00000000
                            }))
                            .bg(rgb(if selected {
                                palette().active
                            } else {
                                palette().panel
                            }))
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .cursor_pointer()
                            .hover(|s| {
                                if selected {
                                    s.bg(rgb(palette().active))
                                } else {
                                    s.bg(rgb(palette().hover))
                                }
                            })
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.select_settings_section(section);
                                cx.notify();
                            }))
                            .when(selected, |el| {
                                el.child(
                                    div()
                                        .w(px(3.))
                                        .h(px(20.))
                                        .rounded_full()
                                        .bg(rgb(palette().accent)),
                                )
                            })
                            .child(
                                div()
                                    .size(even_px(28.))
                                    .rounded(px(8.))
                                    .bg(rgb(if selected {
                                        palette().hover
                                    } else {
                                        palette().elevated
                                    }))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(draw_icon(
                                        icon,
                                        14.,
                                        rgb(if selected {
                                            palette().accent
                                        } else {
                                            palette().muted
                                        })
                                        .into(),
                                    )),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.))
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(if selected {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::MEDIUM
                                            })
                                            .text_color(rgb(if selected {
                                                palette().text
                                            } else {
                                                palette().heading
                                            }))
                                            .truncate()
                                            .child(title),
                                    )
                                    .child(
                                        div()
                                            .text_size(text_px(11.))
                                            .text_color(rgb(palette().dim))
                                            .truncate()
                                            .child(desc),
                                    ),
                            )
                            .when(
                                section == SettingsSection::Audio && eq_active,
                                |el| {
                                    el.child(
                                        div()
                                            .px(px(6.))
                                            .py(px(2.))
                                            .rounded_full()
                                            .bg(rgba(accent_rgba(0x22)))
                                            .text_size(text_px(10.))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(palette().accent))
                                            .child("EQ"),
                                    )
                                },
                            )
                        }),
                )
        } else {
            div()
                .flex()
                .flex_wrap()
                .gap(px(6.))
                .children(sections.into_iter().map(|(section, id, title, _, icon)| {
                    let selected = active_section == section;
                    keyboard_control(div().id(SharedString::from(format!("settings-pill-{id}"))))
                        .px(px(12.))
                        .py(px(7.))
                        .rounded_full()
                        .border_1()
                        .border_color(rgba(if selected {
                            accent_rgba(0x44)
                        } else {
                            0xffffff14
                        }))
                        .bg(rgb(if selected {
                            palette().active
                        } else {
                            palette().elevated
                        }))
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .cursor_pointer()
                        .hover(|el| el.bg(rgb(palette().hover)).text_color(rgb(palette().text)))
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(if selected {
                            palette().accent
                        } else {
                            palette().muted
                        }))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.select_settings_section(section);
                            cx.notify();
                        }))
                        .child(draw_icon(
                            icon,
                            13.,
                            rgb(if selected {
                                palette().accent
                            } else {
                                palette().muted
                            })
                            .into(),
                        ))
                        .child(title)
                }))
        };

        let nav_rail = if split_layout {
            nav_rail
        } else {
            motion::tab_rail(
                nav_rail,
                "settings-tab-marker",
                active_section as usize,
                rgb(palette().accent).into(),
            )
        };
        let panel = div()
            .relative()
            .flex_1()
            .min_w_0()
            .child(match active_section {
                SettingsSection::Audio => self.render_audio_settings(cx),
                SettingsSection::Appearance => self.render_appearance_settings(window, cx),
                SettingsSection::Lyrics => self.render_lyrics_settings_modern(wide_inner, cx),
                SettingsSection::Integrations => self.render_integrations_settings(cx),
                SettingsSection::Shortcuts => self.render_shortcuts_settings(),
            });

        let reveal = motion::active_reveal(
            &mut self.settings_tab_changed,
            motion::SECTION_DURATION,
            self.library.data.lyrics.reduce_motion,
        );
        let panel = motion::reveal_at(reveal, panel);

        let header = div()
            .mx_6()
            .pb_4()
            .mb_5()
            .border_b_1()
            .border_color(rgba(0xffffff0f))
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .text_size(text_px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette().accent))
                    .child("PREFERENCES"),
            )
            .child(
                div()
                    .text_size(px(28.))
                    .line_height(px(34.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(palette().text))
                    .child("Settings"),
            );

        let body = if split_layout {
            div()
                .mx_6()
                .flex()
                .items_start()
                .gap_6()
                .child(nav_rail)
                .child(panel)
        } else {
            div()
                .mx_6()
                .flex()
                .flex_col()
                .gap_5()
                .child(nav_rail)
                .child(panel)
        };

        div().pt_1().pb_8().child(header).child(body)
    }

    fn settings_section_banner(
        &self,
        icon: Icon,
        title: &'static str,
        subtitle: &'static str,
        action: Option<AnyElement>,
    ) -> Div {
        div()
            .mb_5()
            .flex()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .size(even_px(38.))
                            .rounded(px(10.))
                            .bg(linear_gradient(
                                135.,
                                linear_color_stop(rgb(palette().home_glow), 0.),
                                linear_color_stop(rgb(palette().elevated), 1.),
                            ))
                            .border_1()
                            .border_color(rgba(accent_rgba(0x28)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(draw_icon(icon, 18., rgb(palette().accent).into())),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_lg()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(palette().text))
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(palette().muted))
                                    .child(subtitle),
                            ),
                    ),
            )
            .when_some(action, |el, right| el.child(right))
    }

    fn settings_group(label: &'static str, rows: Vec<AnyElement>) -> Div {
        let len = rows.len();
        let mut group = div()
            .rounded(px(12.))
            .bg(rgb(palette().elevated))
            .border_1()
            .border_color(rgba(0xffffff10))
            .overflow_hidden()
            .flex()
            .flex_col();
        for (i, row) in rows.into_iter().enumerate() {
            group = group.child(
                div()
                    .when(i + 1 < len, |el| {
                        el.border_b_1().border_color(rgba(0xffffff0a))
                    })
                    .child(row),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .px(px(2.))
                    .text_size(text_px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette().dim))
                    .child(label),
            )
            .child(group)
    }

    fn group_row(
        title: &'static str,
        description: impl Into<SharedString>,
        control: impl IntoElement,
    ) -> Div {
        div()
            .px(px(16.))
            .py(px(13.))
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .flex_1()
                    .min_w(px(180.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(palette().text))
                            .child(title),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(palette().muted))
                            .child(description.into()),
                    ),
            )
            .child(control)
    }

    fn render_audio_settings(&mut self, cx: &mut Context<Self>) -> Div {
        let playback_pref = self.library.data.playback;
        let max_blend = crate::library::MAX_SONG_BLEND_SECONDS;
        let blend = playback_pref.song_blend_seconds.min(max_blend);
        let norm_enabled = playback_pref.loudness_normalization;
        let norm_target = playback_pref.loudness_target_lufs.round() as i32;
        let norm_boost = playback_pref.loudness_boost;
        let norm_custom = !norm_enabled || norm_target != -14 || norm_boost;

        let repeat_segment = Self::segmented_control(
            "repeat-seg",
            [
                (crate::library::Repeat::Off, "Off"),
                (crate::library::Repeat::All, "Collection"),
                (crate::library::Repeat::One, "Song"),
            ],
            self.repeat,
            |s, mode| s.set_repeat(mode),
            cx,
        );

        let shuffle_segment = Self::segmented_control(
            "shuffle-seg",
            [
                (ShuffleMode::Off, "Off"),
                (ShuffleMode::On, "Shuffle"),
                (ShuffleMode::Endless, "Endless"),
            ],
            self.shuffle,
            |s, mode| s.set_shuffle(mode),
            cx,
        );

        div()
            .flex()
            .flex_col()
            .gap_6()
            .child(self.settings_section_banner(
                Icon::Speaker(false),
                "Audio & Equalizer",
                "Shape your sound with a 6-band parametric EQ, loudness leveling, and playback defaults.",
                None,
            ))
            .child(self.render_equalizer_studio(cx))
            .child(Self::settings_group(
                "LOUDNESS NORMALIZATION",
                vec![
                    Self::group_row(
                        "Loudness normalization",
                        "Match perceived volume across songs using loudness metadata.",
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when(norm_custom, |el| {
                                el.child(pill_btn(
                                    "setting-loudness-reset",
                                    "Reset",
                                    false,
                                    cx.listener(|s, _, _, cx| {
                                        s.edit(|lib| {
                                            lib.playback.loudness_normalization = true;
                                            lib.playback.loudness_target_lufs = -14.0;
                                            lib.playback.loudness_boost = false;
                                            Ok(())
                                        });
                                        s.sync_loudness();
                                        cx.notify();
                                    }),
                                ))
                            })
                            .child(switch_pill(
                                "setting-loudness-norm",
                                norm_enabled,
                                cx.listener(|s, _, _, cx| {
                                    s.edit(|lib| {
                                        lib.playback.loudness_normalization =
                                            !lib.playback.loudness_normalization;
                                        Ok(())
                                    });
                                    s.sync_loudness();
                                    cx.notify();
                                }),
                            )),
                    )
                    .into_any_element(),
                    div()
                        .when(!norm_enabled, |el| el.opacity(0.42))
                        .child(self.inline_slider(
                            "Target loudness",
                            "Set the target level for normalized playback. The default is -14 LUFS.",
                            norm_target,
                            -20..=-8,
                            1,
                            format!("{norm_target} LUFS"),
                            |s, v| {
                                s.edit(|lib| {
                                    lib.playback.loudness_target_lufs = f64::from(v.clamp(-20, -8));
                                    Ok(())
                                });
                                s.sync_loudness();
                            },
                            cx,
                        ))
                        .into_any_element(),
                    Self::group_row(
                        "Boost quiet songs",
                        "Gently lift quieter tracks toward the target level (up to +6 dB).",
                        switch_pill(
                            "setting-loudness-boost",
                            norm_boost,
                            cx.listener(|s, _, _, cx| {
                                s.edit(|lib| {
                                    lib.playback.loudness_boost = !lib.playback.loudness_boost;
                                    Ok(())
                                });
                                s.sync_loudness();
                                cx.notify();
                            }),
                        ),
                    )
                    .when(!norm_enabled, |el| el.opacity(0.42))
                    .into_any_element(),
                ],
            ))
            .child(Self::settings_group(
                "PLAYBACK DEFAULTS",
                vec![
                    self.inline_slider(
                        "Song Blend",
                        "Overlap songs and hand off the bass during a quieter moment. Higher settings allow longer blends.",
                        i32::from(blend),
                        0..=i32::from(max_blend),
                        1,
                        if blend == 0 {
                            "Off".into()
                        } else {
                            format!("{blend} s")
                        },
                        |s, seconds| s.set_song_blend(seconds as u8),
                        cx,
                    )
                    .into_any_element(),
                    Self::group_row(
                        "Shuffle mode",
                        "Off, standard shuffle, or endless session-adaptive queue.",
                        shuffle_segment,
                    )
                    .into_any_element(),
                    Self::group_row(
                        "Repeat mode",
                        "Repeat the current collection or active song.",
                        repeat_segment,
                    )
                    .into_any_element(),
                ],
            ))
    }

    fn equalizer_curve(eq: EqualizerPreferences, activation: f32) -> impl IntoElement {
        gpui::canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                if bounds.size.width <= gpui::px(20.) || bounds.size.height <= gpui::px(20.) {
                    return;
                }
                let pad_x = gpui::px(14.);
                let pad_y = gpui::px(14.);
                let plot_w = (bounds.size.width - pad_x * 2.).max(gpui::px(10.));
                let plot_h = (bounds.size.height - pad_y * 2.).max(gpui::px(10.));
                let left = bounds.origin.x + pad_x;
                let top = bounds.origin.y + pad_y;
                let mid_y = top + plot_h * 0.5;

                // Horizontal reference gridlines at +12, +6, 0, -6, -12 dB
                for (i, frac) in [0.0_f32, 0.25, 0.5, 0.75, 1.0].into_iter().enumerate() {
                    let y = top + plot_h * frac;
                    let color = if i == 2 {
                        rgba(0xffffff24)
                    } else {
                        rgba(0xffffff0c)
                    };
                    window.paint_quad(gpui::fill(
                        Bounds::new(point(left, y), gpui::size(plot_w, gpui::px(1.))),
                        color,
                    ));
                }

                // Vertical frequency markers for the 6 bands
                let log_min = 20.0_f32.ln();
                let log_max = 20_000.0_f32.ln();
                let x_for_freq = |f: f32| -> Pixels {
                    let t = ((f.ln() - log_min) / (log_max - log_min)).clamp(0., 1.);
                    left + plot_w * t
                };
                for &freq in &EQ_FREQS {
                    let x = x_for_freq(freq);
                    window.paint_quad(gpui::fill(
                        Bounds::new(point(x, top), gpui::size(gpui::px(1.), plot_h)),
                        rgba(0xffffff0b),
                    ));
                }

                // Compute smooth frequency-response curve
                const SAMPLES: usize = 72;
                let mut pts = Vec::with_capacity(SAMPLES + 1);
                for i in 0..=SAMPLES {
                    let t = i as f32 / SAMPLES as f32;
                    let freq = (log_min + t * (log_max - log_min)).exp();
                    let db = eq_magnitude_db(&eq, freq, 48_000.0).clamp(-15.0, 15.0);
                    let norm_y = (0.5 - db / 26.0).clamp(0.02, 0.98);
                    pts.push(point(left + plot_w * t, top + plot_h * norm_y));
                }

                let mut fill_path = gpui::PathBuilder::fill();
                fill_path.move_to(point(pts[0].x, mid_y));
                for &pt in &pts {
                    fill_path.line_to(pt);
                }
                fill_path.line_to(point(pts[SAMPLES].x, mid_y));
                fill_path.close();
                if let Ok(path) = fill_path.build() {
                    window.paint_path(
                        path,
                        rgba(
                            (mix_color(0xffffff, palette().accent, activation) << 8)
                                | (9. + 19. * activation).round() as u32,
                        ),
                    );
                }

                let mut stroke_path = gpui::PathBuilder::stroke(gpui::px(2.2));
                for (i, &pt) in pts.iter().enumerate() {
                    if i == 0 {
                        stroke_path.move_to(pt);
                    } else {
                        stroke_path.line_to(pt);
                    }
                }
                if let Ok(path) = stroke_path.build() {
                    window.paint_path(
                        path,
                        rgb(mix_color(palette().outline, palette().accent, activation)),
                    );
                }

                // Band handle dots along the curve
                for (band, &freq) in EQ_FREQS.iter().enumerate() {
                    let x = x_for_freq(freq);
                    let db = (eq.bands[band] + eq.preamp_db).clamp(-15.0, 15.0);
                    let norm_y = (0.5 - db / 26.0).clamp(0.04, 0.96);
                    let y = top + plot_h * norm_y;
                    let dot = gpui::px(7.);
                    window.paint_quad(gpui::quad(
                        Bounds::new(point(x - dot * 0.5, y - dot * 0.5), gpui::size(dot, dot)),
                        gpui::Corners::all(dot * 0.5),
                        rgb(mix_color(palette().dim, palette().text, activation)),
                        gpui::Edges::all(gpui::px(1.5)),
                        rgb(mix_color(palette().border, palette().accent, activation)),
                        gpui::BorderStyle::default(),
                    ));
                }
            },
        )
        .w_full()
        .h(px(142.))
    }

    fn render_equalizer_studio(&self, cx: &mut Context<Self>) -> Div {
        let eq = self.library.data.playback.equalizer;
        let preamp_tenths = (eq.preamp_db * 2.0).round() as i32;
        let is_default = eq == EqualizerPreferences::default();

        let mut curve_target = [0.; EQ_FREQS.len() + 2];
        if eq.enabled {
            let (bands, controls) = curve_target.split_at_mut(EQ_FREQS.len());
            bands.copy_from_slice(&eq.bands);
            controls.copy_from_slice(&[eq.preamp_db, 1.]);
        }
        let curve = motion::animate_values(
            "equalizer-curve",
            curve_target,
            motion::VALUE_DURATION,
            self.settings_slider_drag.is_some(),
            move |[bands @ .., preamp_db, activation]| {
                Self::equalizer_curve(
                    EqualizerPreferences {
                        enabled: activation > 0.,
                        bands,
                        preamp_db,
                        ..eq
                    },
                    activation,
                )
                .into_any_element()
            },
        );

        let mut faders = div().flex().items_start().gap(px(8.));
        for (band, &label) in EQ_LABELS.iter().enumerate() {
            let gain = eq.bands[band].clamp(-12.0, 12.0);
            let ratio = ((12.0 - gain) / 24.0).clamp(0.0, 1.0); // 0 = top (+12), 1 = bottom (-12)
            let bounds = std::rc::Rc::new(std::cell::Cell::<Option<Bounds<Pixels>>>::new(None));
            let measured = bounds.clone();
            let bounds_down = bounds.clone();
            let bounds_move = bounds.clone();
            let dragging = self.settings_slider_drag == Some(label);
            let release = || {
                cx.listener(move |s, _, _, cx| {
                    if s.settings_slider_drag == Some(label) {
                        s.settings_slider_drag = None;
                        cx.notify();
                    }
                })
            };

            let set_gain = move |s: &mut Desk, half_db: i32| {
                s.edit(|lib| {
                    lib.playback.equalizer.enabled = true;
                    lib.playback.equalizer.preset = EqPreset::Custom;
                    lib.playback.equalizer.bands[band] = half_db as f32 * 0.5;
                    Ok(())
                });
                s.sync_equalizer();
            };
            let apply_y =
                move |s: &mut Desk, y: Pixels, bounds: &std::cell::Cell<Option<Bounds<Pixels>>>| {
                    if let Some(b) = bounds.get() {
                        let t = (f32::from(y - b.origin.y) / f32::from(b.size.height).max(1.))
                            .clamp(0., 1.);
                        let raw = 12.0 - t * 24.0;
                        set_gain(s, (raw * 2.0).round() as i32);
                    }
                };

            let gain_text = if gain.abs() < 0.05 {
                "0.0".to_owned()
            } else {
                format!("{:+.1}", gain)
            };

            faders = faders.child(
                div()
                    .flex_1()
                    .min_w(px(48.))
                    .py(px(8.))
                    .rounded(px(10.))
                    .bg(rgb(palette().panel))
                    .border_1()
                    .border_color(rgba(0xffffff09))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(text_px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(if eq.enabled && gain.abs() >= 0.05 {
                                palette().accent
                            } else {
                                palette().muted
                            }))
                            .child(format!("{gain_text} dB")),
                    )
                    .child(
                        settings_slider(
                            ("eq-band-slider", band),
                            (gain * 2.).round() as i32,
                            -24..=24,
                            1,
                            set_gain,
                            cx,
                        )
                        .relative()
                        .w(px(28.))
                        .h(px(136.))
                        .flex()
                        .justify_center()
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |s, e: &gpui::MouseDownEvent, _, cx| {
                                s.settings_slider_drag = Some(label);
                                apply_y(s, e.position.y, &bounds_down);
                                cx.notify();
                            }),
                        )
                        .on_mouse_move(cx.listener(move |s, e: &gpui::MouseMoveEvent, _, cx| {
                            if s.settings_slider_drag == Some(label) {
                                if e.dragging() {
                                    apply_y(s, e.position.y, &bounds_move);
                                    cx.notify();
                                } else {
                                    s.settings_slider_drag = None;
                                    cx.notify();
                                }
                            }
                        }))
                        .on_mouse_up(MouseButton::Left, release())
                        .on_mouse_up_out(MouseButton::Left, release())
                        .child(
                            gpui::canvas(move |b, _, _| measured.set(Some(b)), |_, _, _, _| {})
                                .absolute()
                                .inset_0(),
                        )
                        .child(motion::animate_value(
                            "fader-position",
                            ratio,
                            dragging,
                            move |ratio| {
                                gpui::canvas(
                                    |_, _, _| {},
                                    move |b, _, window, _| {
                                        let track_w = px(4.);
                                        let cx_pos = b.center().x;
                                        let mid_y = b.origin.y + b.size.height * 0.5;
                                        // Center 0 dB tick
                                        window.paint_quad(gpui::fill(
                                            Bounds::new(
                                                point(cx_pos - px(7.), mid_y - gpui::px(0.5)),
                                                gpui::size(px(14.), gpui::px(1.)),
                                            ),
                                            rgba(0xffffff28),
                                        ));
                                        // Track rail
                                        window.paint_quad(gpui::quad(
                                            Bounds::new(
                                                point(cx_pos - track_w * 0.5, b.origin.y),
                                                gpui::size(track_w, b.size.height),
                                            ),
                                            gpui::Corners::all(track_w * 0.5),
                                            rgb(palette().active),
                                            gpui::Edges::all(gpui::px(0.)),
                                            gpui::transparent_black(),
                                            gpui::BorderStyle::default(),
                                        ));
                                        // Bidirectional fill from 0 dB
                                        let thumb_y = b.origin.y + b.size.height * ratio;
                                        let fill_top = thumb_y.min(mid_y);
                                        let fill_h = (thumb_y - mid_y).abs();
                                        if fill_h > gpui::px(0.5) {
                                            window.paint_quad(gpui::quad(
                                                Bounds::new(
                                                    point(cx_pos - track_w * 0.5, fill_top),
                                                    gpui::size(track_w, fill_h),
                                                ),
                                                gpui::Corners::all(track_w * 0.5),
                                                rgb(if eq.enabled {
                                                    palette().accent
                                                } else {
                                                    palette().dim
                                                }),
                                                gpui::Edges::all(gpui::px(0.)),
                                                gpui::transparent_black(),
                                                gpui::BorderStyle::default(),
                                            ));
                                        }
                                        // Thumb knob
                                        let knob = px(13.);
                                        window.paint_quad(gpui::quad(
                                            Bounds::new(
                                                point(cx_pos - knob * 0.5, thumb_y - knob * 0.5),
                                                gpui::size(knob, knob),
                                            ),
                                            gpui::Corners::all(knob * 0.5),
                                            rgb(0xffffff),
                                            gpui::Edges::all(px(2.)),
                                            rgb(if eq.enabled {
                                                palette().accent
                                            } else {
                                                palette().outline
                                            }),
                                            gpui::BorderStyle::default(),
                                        ));
                                    },
                                )
                                .w_full()
                                .h_full()
                                .into_any_element()
                            },
                        )),
                    )
                    .child(
                        div()
                            .id(("eq-band-reset", band))
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(5.))
                            .text_size(text_px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(palette().muted))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgba(0xffffff0f)).text_color(rgb(palette().text)))
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.edit(|lib| {
                                    lib.playback.equalizer.bands[band] = 0.0;
                                    lib.playback.equalizer.preset = EqPreset::Custom;
                                    Ok(())
                                });
                                s.sync_equalizer();
                                cx.notify();
                            }))
                            .child(label),
                    ),
            );
        }

        let mut presets = div().flex().flex_wrap().gap(px(6.));
        for preset in EqPreset::ALL {
            let active = eq.preset == preset && (eq.enabled || preset == EqPreset::Flat);
            presets = presets.child(
                div()
                    .id(SharedString::from(format!("eq-preset-{}", preset.label())))
                    .px(px(10.))
                    .py(px(4.5))
                    .rounded_full()
                    .border_1()
                    .border_color(rgba(if active {
                        accent_rgba(0x55)
                    } else {
                        0xffffff14
                    }))
                    .bg(rgb(if active {
                        palette().active
                    } else {
                        palette().pill
                    }))
                    .text_size(text_px(11.5))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(rgb(if active {
                        palette().accent
                    } else {
                        palette().muted
                    }))
                    .cursor_pointer()
                    .hover(|s| {
                        if active {
                            s.bg(rgb(palette().outline))
                        } else {
                            s.bg(rgb(palette().hover)).text_color(rgb(palette().text))
                        }
                    })
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.edit(|lib| {
                            lib.playback.equalizer.preset = preset;
                            lib.playback.equalizer.bands = preset.bands();
                            lib.playback.equalizer.enabled = preset != EqPreset::Flat;
                            Ok(())
                        });
                        s.sync_equalizer();
                        cx.notify();
                    }))
                    .child(preset.label()),
            );
        }

        let status_label = if eq.enabled {
            format!("Active · {}", eq.preset.label())
        } else {
            "Bypassed".to_owned()
        };

        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .px(px(2.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(text_px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(palette().dim))
                            .child("EQUALIZER"),
                    )
                    .child(
                        div()
                            .text_size(text_px(11.))
                            .text_color(rgb(if eq.enabled { palette().accent } else { palette().dim }))
                            .child(status_label),
                    ),
            )
            .child(
                div()
                    .rounded(px(12.))
                    .bg(rgb(palette().elevated))
                    .border_1()
                    .border_color(rgba(0xffffff10))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(
                        Self::group_row(
                            "6-band parametric equalizer",
                            "Drag the sliders or choose a preset. Click a band label to reset it to 0 dB.",
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .when(!is_default, |el| {
                                    el.child(pill_btn(
                                        "eq-reset-all",
                                        "Reset",
                                        false,
                                        cx.listener(|s, _, _, cx| {
                                            s.edit(|lib| {
                                                lib.playback.equalizer =
                                                    EqualizerPreferences::default();
                                                Ok(())
                                            });
                                            s.sync_equalizer();
                                            cx.notify();
                                        }),
                                    ))
                                })
                                .child(switch_pill(
                                    "eq-master-toggle",
                                    eq.enabled,
                                    cx.listener(|s, _, _, cx| {
                                        s.edit(|lib| {
                                            lib.playback.equalizer.enabled =
                                                !lib.playback.equalizer.enabled;
                                            Ok(())
                                        });
                                        s.sync_equalizer();
                                        cx.notify();
                                    }),
                                )),
                        )
                        .border_b_1()
                        .border_color(rgba(0xffffff0a)),
                    )
                    .child(
                        div()
                            .p(px(16.))
                            .flex()
                            .flex_col()
                            .gap_4()
                            .when(!eq.enabled, |el| el.opacity(0.62))
                            .child(
                                div()
                                    .relative()
                                    .rounded(px(10.))
                                    .bg(rgb(palette().panel))
                                    .border_1()
                                    .border_color(rgba(0xffffff0e))
                                    .overflow_hidden()
                                    .child(curve)
                                    .child(
                                        div()
                                            .absolute()
                                            .top(px(8.))
                                            .left(px(10.))
                                            .text_size(text_px(10.))
                                            .text_color(rgb(palette().dim))
                                            .child("+12 dB"),
                                    )
                                    .child(
                                        div()
                                            .absolute()
                                            .bottom(px(8.))
                                            .left(px(10.))
                                            .text_size(text_px(10.))
                                            .text_color(rgb(palette().dim))
                                            .child("-12 dB"),
                                    ),
                            )
                            .child(faders)
                            .child(
                                div()
                                    .pt_1()
                                    .flex()
                                    .flex_col()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .text_size(text_px(11.))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(rgb(palette().dim))
                                                    .child("PRESETS"),
                                            )
                                            .when(eq.preset == EqPreset::Custom, |el| {
                                                el.child(
                                                    div()
                                                        .px(px(8.))
                                                        .py(px(2.))
                                                        .rounded_full()
                                                        .bg(rgba(accent_rgba(0x22)))
                                                        .text_size(text_px(10.5))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(rgb(palette().accent))
                                                        .child("Custom"),
                                                )
                                            }),
                                    )
                                    .child(presets),
                            ),
                    )
                    .child(
                        div()
                            .border_t_1()
                            .border_color(rgba(0xffffff0a))
                            .child(self.inline_slider(
                                "Preamp",
                                "Overall input gain applied before EQ bands.",
                                preamp_tenths,
                                -24..=12,
                                1,
                                format!("{:+.1} dB", f32::from(preamp_tenths as i16) * 0.5),
                                |s, v| {
                                    s.edit(|lib| {
                                        lib.playback.equalizer.preamp_db =
                                            (v.clamp(-24, 12) as f32) * 0.5;
                                        Ok(())
                                    });
                                    s.sync_equalizer();
                                },
                                cx,
                            )),
                    )
                    .child(
                        Self::group_row(
                            "Auto-headroom protection",
                            "Automatically trims gain and soft-limits peaks when boosting bands.",
                            switch_pill(
                                "eq-auto-headroom",
                                eq.auto_headroom,
                                cx.listener(|s, _, _, cx| {
                                    s.edit(|lib| {
                                        lib.playback.equalizer.auto_headroom =
                                            !lib.playback.equalizer.auto_headroom;
                                        Ok(())
                                    });
                                    s.sync_equalizer();
                                    cx.notify();
                                }),
                            ),
                        )
                        .border_t_1()
                        .border_color(rgba(0xffffff0a)),
                    ),
            )
    }

    fn inline_slider(
        &self,
        title: &'static str,
        description: &'static str,
        value: i32,
        range: std::ops::RangeInclusive<i32>,
        step: i32,
        display: String,
        set: impl Fn(&mut Desk, i32) + Clone + 'static,
        cx: &mut Context<Self>,
    ) -> Div {
        let (min, max) = range.into_inner();
        let fraction =
            ((value.clamp(min, max) - min) as f32 / (max - min).max(1) as f32).clamp(0., 1.);
        let bounds = std::rc::Rc::new(std::cell::Cell::<Option<Bounds<Pixels>>>::new(None));
        let measured = bounds.clone();
        let bounds_down = bounds.clone();
        let bounds_move = bounds.clone();
        let dragging = self.settings_slider_drag == Some(title);
        let release = || {
            cx.listener(move |s, _, _, cx| {
                if s.settings_slider_drag == Some(title) {
                    s.settings_slider_drag = None;
                    cx.notify();
                }
            })
        };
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
        let adjust = |direction: i32| {
            let set = set.clone();
            cx.listener(move |s, _, _, cx| {
                set(s, (value + direction * step).clamp(min, max));
                cx.notify();
            })
        };

        Self::group_row(
            title,
            description,
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    settings_slider(
                        SharedString::from(format!("inline-slider-{title}")),
                        value,
                        min..=max,
                        step,
                        set.clone(),
                        cx,
                    )
                    .relative()
                    .w(px(140.))
                    .h(px(26.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, event: &gpui::MouseDownEvent, _, cx| {
                            s.settings_slider_drag = Some(title);
                            apply_x(s, event.position.x, &bounds_down, &set_down);
                            cx.notify();
                        }),
                    )
                    .on_mouse_move(cx.listener(move |s, event: &gpui::MouseMoveEvent, _, cx| {
                        if s.settings_slider_drag == Some(title) {
                            if event.dragging() {
                                apply_x(s, event.position.x, &bounds_move, &set_move);
                                cx.notify();
                            } else {
                                s.settings_slider_drag = None;
                                cx.notify();
                            }
                        }
                    }))
                    .on_mouse_up(MouseButton::Left, release())
                    .on_mouse_up_out(MouseButton::Left, release())
                    .child(
                        gpui::canvas(move |b, _, _| measured.set(Some(b)), |_, _, _, _| {})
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
                                .h(px(4.))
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
                                        .top(px(-4.))
                                        .ml(px(-6.))
                                        .size(px(12.))
                                        .rounded_full()
                                        .bg(rgb(0xffffff))
                                        .border_2()
                                        .border_color(rgb(palette().accent))
                                        .shadow_xs(),
                                )
                                .into_any_element()
                        },
                    )),
                )
                .child(pill_btn(
                    SharedString::from(format!("inline-lower-{title}")),
                    "−",
                    false,
                    adjust(-1),
                ))
                .child(
                    div()
                        .w(px(64.))
                        .text_center()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(palette().text))
                        .child(display),
                )
                .child(pill_btn(
                    SharedString::from(format!("inline-higher-{title}")),
                    "+",
                    false,
                    adjust(1),
                )),
        )
    }

    fn segmented_control<T: Copy + PartialEq + 'static, const N: usize>(
        id_prefix: &'static str,
        options: [(T, &'static str); N],
        current: T,
        on_select: fn(&mut Desk, T),
        cx: &Context<Self>,
    ) -> Div {
        div()
            .p(px(3.))
            .rounded(px(8.))
            .bg(rgb(palette().panel))
            .border_1()
            .border_color(rgba(0xffffff12))
            .flex()
            .gap(px(3.))
            .children(options.into_iter().map(|(mode, label)| {
                let active = current == mode;
                div()
                    .id(SharedString::from(format!("{id_prefix}-{label}")))
                    .px_3()
                    .py(px(5.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .bg(rgb(if active {
                        palette().accent
                    } else {
                        palette().panel
                    }))
                    .text_color(rgb(if active {
                        palette().on_accent
                    } else {
                        palette().muted
                    }))
                    .hover(|el| {
                        if active {
                            el.bg(rgb(palette().accent_hover))
                        } else {
                            el.bg(rgb(palette().hover)).text_color(rgb(palette().text))
                        }
                    })
                    .on_click(cx.listener(move |s, _, _, cx| {
                        on_select(s, mode);
                        cx.notify();
                    }))
                    .child(label)
            }))
    }

    pub(crate) fn save_named_theme(&mut self, cx: &mut Context<Self>) {
        let (custom, dark_accent) = self.displayed_theme_colors();
        let theme = self.library.data.theme;
        let colors = if theme == Theme::Custom {
            ThemeColors::capture(theme, custom, dark_accent)
        } else {
            let swatch = theme.palette(custom, dark_accent);
            ThemeColors::Custom {
                accent: swatch.accent,
                background: swatch.panel,
            }
        };
        let preset = match ThemePreset::new(&self.theme_preset_name.value, colors) {
            Ok(preset) => preset,
            Err(error) => {
                self.feedback = error.to_string();
                return;
            }
        };
        let key = preset.key();
        if self
            .edit(|lib| {
                let index = lib.theme_presets.len();
                colors.apply(lib);
                lib.active_theme_preset = Some(index);
                lib.theme_presets.push(preset);
                Ok(())
            })
            .is_some()
        {
            self.theme_preset_arrival = Some((key, Tween::new(0.)));
            self.close_theme_picker();
            self.dialog = None;
            self.show_action_notice("Theme created", cx);
        }
    }

    pub(super) fn paste_theme_code(&mut self, cx: &mut Context<Self>) {
        let code = cx.read_from_clipboard().and_then(|item| item.text());
        let preset = match ThemePreset::from_share_code(code.as_deref().unwrap_or_default()) {
            Ok(preset) => preset,
            Err(error) => {
                self.feedback = error.to_string();
                return;
            }
        };
        let key = preset.key();
        if self
            .edit(|lib| {
                lib.theme_presets.push(preset);
                Ok(())
            })
            .is_some()
        {
            self.theme_preset_arrival = Some((key, Tween::new(0.)));
            self.dialog = None;
            self.show_action_notice("Theme imported", cx);
        }
    }

    fn theme_chip(selection: f32) -> Div {
        div()
            .h(px(34.))
            .max_w(px(246.))
            .min_w_0()
            .rounded(px(7.))
            .border_1()
            .border_color(rgb(mix_color(
                palette().border,
                palette().accent,
                selection,
            )))
            .bg(rgb(mix_color(palette().pill, palette().active, selection)))
            .flex()
            .items_center()
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
    }

    pub(super) fn theme_swatch(colors: ThemeColors, size: f32) -> impl IntoElement {
        let (accent, background) = match colors {
            ThemeColors::Custom { accent, background } => (accent, background),
            _ => {
                let (theme, custom, dark_accent) = colors.selection();
                let swatch = theme.palette(custom, dark_accent);
                (dark_accent.unwrap_or(swatch.accent), swatch.panel)
            }
        };
        super::theme::swatch(accent, background, px(size))
    }

    fn theme_chip_label(
        colors: ThemeColors,
        label: impl Into<SharedString>,
        selection: f32,
    ) -> Div {
        div()
            .min_w_0()
            .flex()
            .items_center()
            .child(Self::theme_swatch(colors, 14.))
            .child(div().min_w_0().ml_2().truncate().child(label.into()))
            .child(
                div()
                    .w(px(16.))
                    .flex_shrink_0()
                    .pl(px(4.))
                    .opacity(selection)
                    .child(draw_icon(Icon::Check, 12., rgb(palette().accent).into())),
            )
    }

    fn open_theme_menu(&mut self, key: u64, position: Point<Pixels>, cx: &mut Context<Self>) {
        if let Some(index) = self.library.data.theme_preset_index(key) {
            let preset = self.library.data.theme_presets[index].clone();
            self.dialog = Some(Dialog::ThemePresetMenu(preset, position));
            cx.notify();
        }
    }

    fn theme_options(&mut self, window: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let lib = &self.library.data;
        let reduced = lib.lyrics.reduce_motion;
        let arrival = self.theme_preset_arrival.as_mut().and_then(|(key, tween)| {
            let amount = tween.update(1., motion::REORDER_DURATION, reduced);
            if amount < 1. {
                window.request_animation_frame();
                Some((*key, amount))
            } else {
                None
            }
        });
        if arrival.is_none() {
            self.theme_preset_arrival = None;
        }
        let layout = self
            .theme_reorder
            .layout(lib.theme_order(), &self.scroll, reduced, window);
        let presets: HashMap<_, _> = lib
            .theme_presets
            .iter()
            .map(|preset| (preset.key(), preset))
            .collect();
        let (custom, dark_accent) = self.displayed_theme_colors();
        let active = lib
            .selected_theme_preset()
            .map(|index| lib.theme_presets[index].key());
        let start_drag = |choice| {
            cx.listener(move |s, event: &gpui::MouseDownEvent, window, _| {
                s.theme_reorder.start(
                    choice,
                    event.position,
                    &s.scroll,
                    motion::ReorderAnchor::Horizontal,
                    window,
                );
            })
        };
        let built_in = |choice, theme: Theme| {
            let selected = active.is_none() && lib.theme == theme;
            let colors = ThemeColors::capture(theme, custom, dark_accent);
            let start = start_drag(choice);
            let lifted = layout.is_lifted(choice);
            let select = cx.listener(move |s, event: &ClickEvent, _, cx| {
                if matches!(event, ClickEvent::Mouse(_)) && s.theme_reorder.suppress_click() {
                    return;
                }
                if !selected
                    && s.edit(|lib| {
                        lib.theme = theme;
                        lib.active_theme_preset = None;
                        Ok(())
                    })
                    .is_some()
                {
                    s.theme_edit = None;
                    s.theme_picker_motion = Default::default();
                    cx.notify();
                }
            });
            layout.item(
                theme.label(),
                choice,
                motion::animate_value(
                    "selection",
                    f32::from(selected),
                    reduced,
                    move |selection| {
                        keyboard_control(
                            Self::theme_chip(selection)
                                .id("chip")
                                .px_3()
                                .cursor_move()
                                .hover(|style| style.bg(rgb(palette().hover)))
                                .when(lifted, |chip| {
                                    chip.bg(rgb(palette().active))
                                        .border_color(rgb(palette().accent))
                                })
                                .child(Self::theme_chip_label(colors, theme.label(), selection))
                                .on_mouse_down(MouseButton::Left, start)
                                .on_click(select),
                        )
                        .into_any_element()
                    },
                ),
            )
        };
        let add_theme = keyboard_control(
            Self::theme_chip(0.)
                .id("add-theme")
                .w(px(34.))
                .justify_center()
                .cursor_pointer()
                .hover(|style| style.bg(rgb(palette().hover)))
                .child(draw_icon(Icon::Plus, 15., rgb(palette().accent).into()))
                .on_click(cx.listener(|s, event: &ClickEvent, _, cx| {
                    s.theme_preset_name = Input::default();
                    s.feedback.clear();
                    s.dialog = Some(Dialog::ThemePresetEditor(event.position()));
                    cx.notify();
                })),
        )
        .tooltip(control_tooltip("Add theme"));

        div()
            .id("theme-options")
            .w_full()
            .flex()
            .flex_wrap()
            .gap_2()
            .children(layout.order.iter().map(|&choice| match choice {
                ThemeChoice::Sona => built_in(choice, Theme::Sona),
                ThemeChoice::Dark => built_in(choice, Theme::Dark),
                ThemeChoice::Preset(key) => {
                    let preset = presets[&key];
                    let colors = preset.colors;
                    let name = preset.name.clone();
                    let selected = active == Some(key);
                    let entrance = arrival
                        .filter(|&(arriving, _)| arriving == key)
                        .map(|(_, amount)| amount);
                    let lifted = layout.is_lifted(choice);
                    let start = start_drag(choice);
                    let select = cx.listener(move |s, event: &ClickEvent, _, cx| {
                        if matches!(event, ClickEvent::Mouse(_)) && s.theme_reorder.suppress_click()
                        {
                            return;
                        }
                        let applied = s
                            .edit(|lib| {
                                let index = lib
                                    .theme_preset_index(key)
                                    .context("Theme preset changed")?;
                                lib.theme_presets[index].colors.apply(lib);
                                lib.active_theme_preset = Some(index);
                                Ok(())
                            })
                            .is_some();
                        if applied {
                            s.close_theme_picker();
                            cx.notify();
                        } else {
                            s.show_action_notice("Could not apply theme", cx);
                        }
                    });
                    let options = cx.listener(move |s, event: &ClickEvent, _, cx| {
                        s.open_theme_menu(key, event.position(), cx);
                    });
                    let right_click = cx.listener(move |s, event: &gpui::MouseDownEvent, _, cx| {
                        s.open_theme_menu(key, event.position, cx);
                        cx.stop_propagation();
                    });
                    let chip = motion::animate_value(
                        "selection",
                        f32::from(selected),
                        reduced,
                        move |selection| {
                            let chip = Self::theme_chip(selection)
                                .id("chip")
                                .when(lifted, |chip| {
                                    chip.bg(rgb(palette().active))
                                        .border_color(rgb(palette().accent))
                                })
                                .on_mouse_down(MouseButton::Right, right_click)
                                .child(keyboard_control(
                                    div()
                                        .id("select")
                                        .min_w_0()
                                        .h_full()
                                        .px_2()
                                        .rounded(px(6.))
                                        .flex()
                                        .items_center()
                                        .cursor_move()
                                        .hover(|style| style.bg(rgb(palette().hover)))
                                        .child(Self::theme_chip_label(colors, name, selection))
                                        .on_mouse_down(MouseButton::Left, start)
                                        .on_click(select),
                                ))
                                .child(
                                    keyboard_control(icon_btn(
                                        "options",
                                        Icon::Dots,
                                        14.,
                                        palette().muted,
                                        options,
                                    ))
                                    .flex_shrink_0()
                                    .tooltip(control_tooltip("Theme options")),
                                );
                            let slot = div()
                                .flex()
                                .min_w_0()
                                .max_w(px(246.))
                                .when(entrance.is_some(), |slot| slot.overflow_hidden())
                                .child(chip.when_some(entrance, |chip, amount| {
                                    chip.relative().left(-px(16.) * (1. - amount))
                                }));
                            motion::panel_fade(slot, entrance.unwrap_or(1.))
                        },
                    );
                    layout.item(("theme-preset", key), choice, chip)
                }
            }))
            .child(layout.fixed_item("theme-add-position", add_theme))
    }

    fn render_appearance_settings(&mut self, window: &Window, cx: &mut Context<Self>) -> Div {
        let current_theme = self.library.data.theme;
        let (custom, dark_accent) = self.displayed_theme_colors();
        let theme_options = self.theme_options(window, cx);
        let current_font = self.library.data.ui_font;
        let font_options = div().w_full().flex().flex_wrap().gap_2().children(
            UiFont::OPTIONS
                .into_iter()
                .enumerate()
                .map(|(index, font)| {
                    pill_btn(
                        ("settings-ui-font", index),
                        font.label(),
                        current_font == font,
                        cx.listener(move |s, _, _, cx| {
                            if s.library.data.ui_font != font {
                                s.edit(|lib| {
                                    lib.ui_font = font;
                                    Ok(())
                                });
                                cx.notify();
                            }
                        }),
                    )
                    .px_3()
                    .font_family(font.family())
                }),
        );
        let collapsed = self.library.data.sidebar.collapsed;
        let items = self.library.data.sidebar_items();
        let total = items.len();
        let hidden_count = self
            .library
            .data
            .sidebar
            .hidden_items
            .iter()
            .filter(|item| items.contains(item))
            .count();
        let visible_count = total.saturating_sub(hidden_count);

        let layout_segment = div()
            .p(px(3.))
            .rounded(px(8.))
            .bg(rgb(palette().panel))
            .border_1()
            .border_color(rgba(0xffffff12))
            .flex()
            .gap(px(3.))
            .child(
                div()
                    .id("sidebar-mode-expanded")
                    .px_3()
                    .py(px(5.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .bg(rgb(if !collapsed {
                        palette().accent
                    } else {
                        palette().panel
                    }))
                    .text_color(rgb(if !collapsed {
                        palette().on_accent
                    } else {
                        palette().muted
                    }))
                    .on_click(cx.listener(|s, _, window, cx| {
                        if s.library.data.sidebar.collapsed {
                            s.toggle_sidebar(window);
                            cx.notify();
                        }
                    }))
                    .child("Expanded"),
            )
            .child(
                div()
                    .id("sidebar-mode-rail")
                    .px_3()
                    .py(px(5.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .bg(rgb(if collapsed {
                        palette().accent
                    } else {
                        palette().panel
                    }))
                    .text_color(rgb(if collapsed {
                        palette().on_accent
                    } else {
                        palette().muted
                    }))
                    .on_click(cx.listener(|s, _, window, cx| {
                        if !s.library.data.sidebar.collapsed {
                            s.toggle_sidebar(window);
                            cx.notify();
                        }
                    }))
                    .child("Compact rail"),
            );

        let mut order = div().flex().flex_col();
        let layout = self.sidebar_settings_reorder.layout(
            items,
            &self.scroll,
            self.library.data.lyrics.reduce_motion,
            window,
        );
        let len = layout.order.len();
        let row_stride = even_px(22.) + px(20.) + gpui::px(1.);
        for (index, &item) in layout.order.iter().enumerate() {
            let name = self.page_title(item.page());
            let shown = !self.library.data.sidebar.hidden_items.contains(&item);
            let has_separator = index + 1 < len;
            let row = div()
                .id("settings-sidebar-row")
                .h(row_stride - gpui::px(if has_separator { 0. } else { 1. }))
                .flex_shrink_0()
                .px(px(16.))
                .when(has_separator, |el| {
                    el.border_b_1().border_color(rgba(0xffffff0a))
                })
                .bg(rgb(if shown {
                    palette().elevated
                } else {
                    palette().panel
                }))
                .when(layout.is_lifted(item), |el| {
                    el.bg(rgb(palette().active)).shadow_md()
                })
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .id("settings-sidebar-drag")
                        .flex_1()
                        .min_w_0()
                        .cursor_move()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |s, event: &gpui::MouseDownEvent, window, _| {
                                s.sidebar_settings_reorder.start(
                                    item,
                                    event.position,
                                    &s.scroll,
                                    motion::ReorderAnchor::Row,
                                    window,
                                );
                            }),
                        )
                        .child(div().text_xs().text_color(rgb(palette().dim)).child("⋮⋮"))
                        .child(draw_icon(
                            item.icon(),
                            15.,
                            rgb(if shown {
                                palette().accent
                            } else {
                                palette().dim
                            })
                            .into(),
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(if shown { palette().text } else { palette().dim }))
                                .truncate()
                                .child(name),
                        )
                        .when(!shown, |el| {
                            el.child(
                                div()
                                    .px_2()
                                    .py(px(2.))
                                    .rounded_full()
                                    .bg(rgb(palette().hover))
                                    .text_size(text_px(10.5))
                                    .text_color(rgb(palette().dim))
                                    .child("Hidden"),
                            )
                        }),
                )
                .child(switch_pill(
                    "settings-sidebar-toggle",
                    shown,
                    cx.listener(move |s, _, _, cx| {
                        s.toggle_sidebar_item(item);
                        cx.notify();
                    }),
                ));
            order = order.child(layout.item(
                ("settings-sidebar-row-position", sidebar_item_key(item)),
                item,
                row,
            ));
        }

        let mut workspace = vec![
            Self::group_row(
                "Theme",
                "Colors for the player and Home background.",
                theme_options,
            )
            .into_any_element(),
        ];
        let reduced = self.library.data.lyrics.reduce_motion;
        let accent_open = current_theme != Theme::Sona;
        if let Some(amount) = self.theme_row_motion[0].update(accent_open, reduced, window) {
            let accent_theme = if accent_open {
                current_theme
            } else {
                self.theme_motion.previous_theme()
            };
            let (field, accent) = if accent_theme == Theme::Dark {
                (
                    ThemeColor::DarkAccent,
                    dark_accent.unwrap_or_else(|| Theme::Dark.palette(custom, None).accent),
                )
            } else {
                (ThemeColor::Accent, custom.accent)
            };
            workspace.push(self.theme_row_motion[0].render(
                "theme-accent-row",
                Self::group_row(
                    "Accent",
                    "Controls, highlights, and the Home wave.",
                    self.theme_color_control(field, accent, cx),
                ),
                amount,
                accent_open,
                reduced,
            ));
            if accent_open {
                workspace.extend(self.theme_color_picker(field, window, cx));
            }
        }
        let tint_open = current_theme == Theme::Custom;
        if let Some(amount) = self.theme_row_motion[1].update(tint_open, reduced, window) {
            workspace.push(self.theme_row_motion[1].render(
                "theme-tint-row",
                Self::group_row(
                    "Background tint",
                    "Sets the tint of dark surfaces.",
                    self.theme_color_control(ThemeColor::Background, custom.background, cx),
                ),
                amount,
                tint_open,
                reduced,
            ));
            if tint_open {
                workspace.extend(self.theme_color_picker(ThemeColor::Background, window, cx));
            }
        }
        let reset_open = (current_theme == Theme::Custom
            && self.library.data.custom_theme != CustomTheme::default())
            || (current_theme == Theme::Dark && self.library.data.dark_accent.is_some());
        if let Some(amount) = self.theme_row_motion[2].update(reset_open, reduced, window) {
            workspace.push(self.theme_row_motion[2].render(
                "theme-reset-row",
                Self::group_row(
                    "Theme colors",
                    "Restore this theme’s default colors.",
                    pill_btn(
                        "theme-colors-reset",
                        "Reset",
                        false,
                        cx.listener(move |s, _, _, cx| {
                            s.close_theme_picker();
                            s.edit(|lib| {
                                lib.edit_theme_colors(|custom, dark_accent| {
                                    if current_theme == Theme::Dark {
                                        *dark_accent = None;
                                    } else {
                                        *custom = CustomTheme::default();
                                    }
                                });
                                Ok(())
                            });
                            cx.notify();
                        }),
                    ),
                ),
                amount,
                reset_open,
                reduced,
            ));
        }
        workspace.extend([
            Self::group_row("Interface font", "Applies across the player.", font_options)
                .into_any_element(),
            Self::group_row(
                "Sidebar layout",
                "Switch between full labels and compact icon rail.",
                layout_segment,
            )
            .into_any_element(),
        ]);

        div()
            .flex()
            .flex_col()
            .gap_6()
            .child(self.settings_section_banner(
                Icon::Sidebar,
                "Appearance & Sidebar",
                "Choose a theme and font, adjust the layout, and organize your sidebar.",
                None,
            ))
            .child(Self::settings_group("WORKSPACE", workspace))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .px(px(2.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(text_px(11.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(palette().dim))
                                    .child(format!(
                                        "SIDEBAR ITEMS · {visible_count}/{total} SHOWN"
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .when(hidden_count > 0, |el| {
                                        el.child(pill_btn(
                                            "settings-sidebar-show-all",
                                            "Show all",
                                            false,
                                            cx.listener(|s, _, _, cx| {
                                                s.edit(|lib| {
                                                    lib.sidebar.hidden_items.clear();
                                                    Ok(())
                                                });
                                                cx.notify();
                                            }),
                                        ))
                                    })
                                    .child(pill_btn(
                                        "settings-sidebar-reset",
                                        "Reset",
                                        false,
                                        cx.listener(|s, _, _, cx| {
                                            s.edit(|lib| {
                                                lib.sidebar = SidebarPreferences::default();
                                                Ok(())
                                            });
                                            cx.notify();
                                        }),
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .rounded(px(12.))
                            .bg(rgb(palette().elevated))
                            .border_1()
                            .border_color(rgba(0xffffff10))
                            .overflow_hidden()
                            .child(order),
                    ),
            )
    }

    fn render_lyrics_settings_modern(&self, wide: bool, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(self.settings_section_banner(
                Icon::Lyrics,
                "Lyrics Theater",
                "Choose a visual preset or fine-tune backdrop shaders, blur, and lyric typography.",
                Some(
                    keyboard_control(pill_btn(
                        "theater-open-top",
                        "Open theater",
                        true,
                        cx.listener(|s, _, _, cx| {
                            s.navigate(Page::Lyrics);
                            cx.notify();
                        }),
                    ))
                    .into_any_element(),
                ),
            ))
            .child(self.lyrics_settings_controls(wide, None, cx))
    }

    fn render_integrations_settings(&self, cx: &mut Context<Self>) -> Div {
        let preferences = self.library.data.discord;
        div()
            .flex()
            .flex_col()
            .gap_6()
            .child(self.settings_section_banner(
                Icon::Bell,
                "Integrations",
                "Manage Friends and connected services.",
                None,
            ))
            .child(Self::settings_group(
                "FRIENDS",
                vec![Self::group_row(
                    "Friends and Listen Together",
                    self.social.error.unwrap_or(
                        "Share your profile, recent listens, current track and collection summaries with approved friends through encrypted public relays.",
                    ),
                    switch_pill(
                        "setting-friends",
                        self.library.data.social.enabled,
                        cx.listener(|s, _, _, cx| {
                            s.set_social_enabled(!s.library.data.social.enabled, cx);
                        }),
                    ),
                ).into_any_element()],
            ))
            .child(Self::settings_group(
                "DEVICE SYNC",
                vec![Self::group_row(
                    if cfg!(target_os = "macos") {
                        "Sync phone and Mac"
                    } else {
                        "Sync phone and PC"
                    },
                    self.device_status(),
                    action_button(
                        "link-phone",
                        if self.library.data.social.device_confirmed() {
                            "Link again"
                        } else {
                            "Link phone"
                        },
                        Some(Icon::QrCode),
                        if self.library.data.social.device_confirmed() {
                            ButtonTone::Secondary
                        } else {
                            ButtonTone::Primary
                        },
                        cx.listener(|desk, _, _, cx| desk.open_device_sync(cx)),
                    ),
                ).into_any_element()],
            ))
            .child(Self::settings_group(
                "DISCORD RICH PRESENCE",
                vec![
                    Self::group_row(
                        "Discord Rich Presence",
                        self.discord_status_text(),
                        switch_pill(
                            "setting-discord-presence",
                            preferences.enabled,
                            cx.listener(|s, _, _, cx| {
                                s.edit(|library| {
                                    library.discord.enabled = !library.discord.enabled;
                                    Ok(())
                                });
                                s.sync_discord(cx);
                                cx.notify();
                            }),
                        ),
                    )
                    .into_any_element(),
                    Self::group_row(
                        "Synced lyrics in status",
                        "Show the active synced lyric line in your Discord activity.",
                        switch_pill(
                            "setting-discord-lyrics",
                            preferences.lyrics,
                            cx.listener(|s, _, _, cx| {
                                s.edit(|library| {
                                    library.discord.lyrics = !library.discord.lyrics;
                                    Ok(())
                                });
                                s.sync_discord(cx);
                                cx.notify();
                            }),
                        ),
                    )
                    .when(!preferences.enabled, |el| el.opacity(0.45))
                    .into_any_element(),
                ],
            ))
    }

    fn render_shortcuts_settings(&self) -> Div {
        let playback_keys: &[(&str, &[&str])] = &[
            ("Play or pause", &["Space"]),
            ("Seek 10 seconds", &["←", "→"]),
            ("Previous or next track", &[SHORTCUT_KEY, "←", "→"]),
            ("Adjust volume", &[SHORTCUT_KEY, "↑", "↓"]),
            (
                "Mute or unmute",
                if cfg!(target_os = "macos") {
                    &[SHORTCUT_KEY, "Shift", "M"]
                } else {
                    &[SHORTCUT_KEY, "M"]
                },
            ),
            ("Fine adjustment on a focused slider", &["Arrow keys"]),
            ("Larger step on a focused slider", &["PgUp / PgDn"]),
            ("Minimum or maximum on a focused slider", &["Home / End"]),
        ];
        let nav_keys: &[(&str, &[&str])] = &[
            ("Quick search", &[SHORTCUT_KEY, "K"]),
            ("Open settings", &[SHORTCUT_KEY, ","]),
            ("Show keyboard shortcuts", &[SHORTCUT_KEY, "/"]),
            ("Create new playlist", &[SHORTCUT_KEY, "N"]),
            (
                "Navigate back / forward",
                &[
                    if cfg!(target_os = "macos") {
                        "Option"
                    } else {
                        "Alt"
                    },
                    "←",
                    "→",
                ],
            ),
            ("Lyrics theater", &[SHORTCUT_KEY, "Shift", "L"]),
            (
                "Open or close Queue",
                &[SHORTCUT_KEY, "Shift", QUEUE_SHORTCUT],
            ),
            (
                "Toggle fullscreen",
                if cfg!(target_os = "macos") {
                    &["Control", SHORTCUT_KEY, "F"]
                } else {
                    &["F11"]
                },
            ),
        ];
        let rows = |list: &[(&'static str, &[&'static str])]| -> Vec<AnyElement> {
            list.iter()
                .map(|&(label, keys)| {
                    div()
                        .px(px(16.))
                        .py(px(12.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(div().text_sm().text_color(rgb(palette().text)).child(label))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .children(keys.iter().copied().map(keycap)),
                        )
                        .into_any_element()
                })
                .collect()
        };

        div()
            .flex()
            .flex_col()
            .gap_6()
            .child(self.settings_section_banner(
                Icon::Forward,
                "Keyboard Shortcuts",
                "Use Tab to move focus and Enter to activate a focused control.",
                None,
            ))
            .child(Self::settings_group(
                "PLAYBACK CONTROLS",
                rows(playback_keys),
            ))
            .child(Self::settings_group("NAVIGATION & WINDOW", rows(nav_keys)))
    }
}

pub(super) struct SidebarTooltip(pub(super) String);

impl Render for SidebarTooltip {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let tooltip = div()
            .rounded_md()
            .px_2()
            .py_1()
            .bg(rgb(palette().modal))
            .text_color(rgb(palette().text))
            .text_sm()
            .child(self.0.clone());
        motion::reveal(
            "sidebar-tooltip",
            tooltip,
            !window.interactive_style_animations_enabled(),
        )
    }
}
