use super::*;
use crate::library::{SidebarItem, SidebarPreferences};

const RAIL_WIDTH: f32 = 61.;
const COLLAPSE_AT: f32 = 138.;
const SIDEBAR_DURATION: Duration = Duration::from_millis(260);

#[derive(Clone)]
struct SidebarDrag {
    item: SidebarItem,
    name: String,
}

impl Render for SidebarDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_3()
            .py_2()
            .rounded_md()
            .bg(rgb(BG_ACTIVE))
            .text_color(rgb(TEXT))
            .shadow_md()
            .child(self.name.clone())
    }
}

impl SidebarItem {
    pub(super) fn page(self) -> Page {
        match self {
            Self::Home => Page::Home,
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
            Self::NightDrive => Page::Featured,
            Self::Playlist(id) => Page::Playlist(id),
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::Home => Icon::Home(false),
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
            Self::NightDrive | Self::Playlist(_) => Icon::Note,
        }
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn keycap(label: &'static str) -> Div {
    div()
        .px_2()
        .py(px(2.))
        .rounded(px(5.))
        .bg(rgb(0x1e1d2b))
        .border_1()
        .border_color(rgba(0xffffff22))
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(TEXT_HEADING))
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
        .bg(rgb(0x13131c))
        .border_1()
        .border_color(rgb(BORDER_PANEL))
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
                                .text_color(rgb(TEXT))
                                .child(title),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(TEXT_MUTED))
                                .child(subtitle),
                        ),
                )
                .when_some(header_right, |el, right| {
                    el.child(div().flex_shrink_0().child(right))
                }),
        )
        .child(body)
}

fn setting_tile(title: &'static str, description: &'static str, control: impl IntoElement) -> Div {
    div()
        .px(px(14.))
        .py(px(11.))
        .rounded(px(9.))
        .bg(rgb(0x181823))
        .border_1()
        .border_color(rgba(0xffffff0e))
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .flex_1()
                .min_w(px(160.))
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(TEXT))
                        .child(title),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(TEXT_MUTED))
                        .child(description),
                ),
        )
        .child(control)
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
            from + (target - from) * (1. - (1. - time).powi(3))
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
            if started.elapsed() >= SIDEBAR_DURATION {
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
        self.sidebar_drag_width =
            (delta.abs() >= 1.).then(|| Self::clamp_sidebar_width(width + delta, window));
    }

    pub(super) fn sidebar_toggle(&self, cx: &Context<Self>) -> Stateful<Div> {
        let collapsed = self.library.data.sidebar.collapsed;
        icon_btn(
            "toggle-sidebar",
            Icon::Sidebar,
            17.,
            if collapsed { TEXT_DIM } else { TEXT },
            cx.listener(|s, _, window, cx| {
                s.toggle_sidebar(window);
                cx.notify();
            }),
        )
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

    fn reorder_sidebar(&mut self, from: SidebarItem, to: SidebarItem, after: bool) {
        if from == to {
            return;
        }
        self.edit(|lib| {
            let mut order = lib.sidebar_items();
            if order.contains(&from) {
                order.retain(|item| *item != from);
                if let Some(target) = order.iter().position(|item| *item == to) {
                    order.insert(target + usize::from(after), from);
                    lib.sidebar.order = order;
                }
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

    fn sidebar_drag_target(
        &self,
        row: Stateful<Div>,
        item: SidebarItem,
        cx: &mut Context<Self>,
    ) -> Div {
        let midpoint = std::rc::Rc::new(std::cell::Cell::new(None));
        let measured = midpoint.clone();
        div()
            .on_children_prepainted(move |children, _, _| {
                measured.set(children.first().map(|bounds| bounds.center().y));
            })
            .child(
                row.drag_over(|style, _: &SidebarDrag, _, _| {
                    style
                        .bg(rgb(BG_ACTIVE))
                        .border_color(rgba(0xd8d0ff88))
                })
                .on_drop(cx.listener(move |s, drag: &SidebarDrag, window, cx| {
                    let after = midpoint
                        .get()
                        .is_some_and(|y| window.mouse_position().y >= y);
                    s.reorder_sidebar(drag.item, item, after);
                    cx.notify();
                })),
            )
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

        let mut list = div().flex().flex_col().gap_1();
        for (index, item) in items_to_show.into_iter().enumerate() {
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
                NightDrive => self.sidebar_playlist(
                    "lib-night-drive",
                    "Night Drive".into(),
                    song_count(self.featured.len()),
                    div().child(
                        img(art::NIGHT_DRIVE.clone())
                            .size(px(36.))
                            .rounded(px(5.))
                            .object_fit(ObjectFit::Cover),
                    ),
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
                    let covers = playlist
                        .tracks
                        .iter()
                        .take(4)
                        .map(|track| self.covers.get(track, window, cx))
                        .collect();
                    self.sidebar_playlist(
                        ("lib-playlist", id),
                        playlist.name.clone(),
                        song_count(playlist.tracks.len()),
                        playlist_mosaic(covers, 36., 5.),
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
                        _ => unreachable!(),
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
                            ("sidebar-inline-toggle", index),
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

            let name = self.page_title(page);
            let tooltip = name.clone();
            let drag = SidebarDrag { item, name };
            list = list.child(
                self.sidebar_drag_target(
                    row.on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |s, event: &gpui::MouseDownEvent, _, cx| {
                            s.close_search();
                            s.dialog = Some(Dialog::Sidebar(item, event.position));
                            cx.notify();
                        }),
                    )
                    .on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone()))
                    .when(rail, |row| {
                        row.tooltip(move |_, cx| {
                            cx.new(|_| SidebarTooltip(tooltip.clone())).into()
                        })
                    }),
                    item,
                    cx,
                ),
            );
        }

        let full_px = if expanded_w < 210. { 8. } else { 13. };
        let scroll_px = lerp(6., full_px, open_t);
        div()
            .id("sidebar")
            .relative()
            .w(px(width))
            .overflow_hidden()
            .min_h_0()
            .flex_shrink_0()
            .bg(rgb(0x11111a))
            .border_r_1()
            .border_color(rgb(BORDER_PANEL))
            .child(
                div()
                    .id("sidebar-scroll")
                    .h_full()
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
                                            ACCENT
                                        } else {
                                            TEXT_MUTED
                                        },
                                        cx.listener(|s, _, _, cx| {
                                            s.sidebar_customizing = !s.sidebar_customizing;
                                            cx.notify();
                                        }),
                                    )
                                    .opacity(label_alpha)
                                    .tooltip(|_, cx| {
                                        cx.new(|_| {
                                            SidebarTooltip("Customize sidebar items".into())
                                        })
                                        .into()
                                    }),
                                )
                            })
                            .child(icon_btn(
                                "new-playlist",
                                Icon::Plus,
                                17.,
                                TEXT,
                                cx.listener(|s, _, _, cx| {
                                    s.name_dialog(None, None);
                                    cx.notify();
                                }),
                            )),
                    )
                    .when(customizing, |el| {
                        el.child(
                            div()
                                .mb_2()
                                .px_2()
                                .py(px(7.))
                                .rounded(px(8.))
                                .bg(rgb(0x181725))
                                .border_1()
                                .border_color(rgba(0xd8d0ff28))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(TEXT_MUTED))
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
                    .hover(|s| s.bg(rgba(0xd8d0ff35)))
                    .when(matches!(self.drag, Some(Drag::Sidebar { .. })), |el| {
                        el.bg(rgba(0xd8d0ff35))
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, e: &gpui::MouseDownEvent, _, cx| {
                            s.drag = Some(Drag::Sidebar {
                                start: e.position.x,
                                width,
                            });
                            s.sidebar_motion = None;
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn render_settings(&mut self, window: &Window, cx: &mut Context<Self>) -> Div {
        let tabs = div()
            .mx_6()
            .flex()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap_3()
            .child(
                div()
                    .p(px(4.))
                    .rounded(px(10.))
                    .bg(rgb(0x13131c))
                    .border_1()
                    .border_color(rgb(BORDER_PANEL))
                    .flex()
                    .gap_1()
                    .child(
                        div()
                            .id("settings-library-tab")
                            .px(px(14.))
                            .py(px(7.))
                            .rounded(px(7.))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .bg(rgb(if !self.settings_lyrics { 0x262436 } else { 0x13131c }))
                            .text_color(rgb(if !self.settings_lyrics { TEXT } else { TEXT_MUTED }))
                            .hover(|el| el.text_color(rgb(TEXT)))
                            .on_click(cx.listener(|s, _, _, cx| {
                                if s.settings_lyrics {
                                    s.settings_lyrics = false;
                                    s.settings_tab_changed =
                                        Some((std::time::Instant::now(), -1));
                                    s.scroll.set_offset(point(px(0.), px(0.)));
                                    cx.notify();
                                }
                            }))
                            .child(draw_icon(
                                Icon::Settings,
                                15.,
                                rgb(if !self.settings_lyrics { ACCENT } else { TEXT_MUTED }).into(),
                            ))
                            .child("General & sidebar"),
                    )
                    .child(
                        div()
                            .id("settings-lyrics-tab")
                            .px(px(14.))
                            .py(px(7.))
                            .rounded(px(7.))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .bg(rgb(if self.settings_lyrics { 0x262436 } else { 0x13131c }))
                            .text_color(rgb(if self.settings_lyrics { TEXT } else { TEXT_MUTED }))
                            .hover(|el| el.text_color(rgb(TEXT)))
                            .on_click(cx.listener(|s, _, _, cx| {
                                if !s.settings_lyrics {
                                    s.settings_lyrics = true;
                                    s.settings_tab_changed =
                                        Some((std::time::Instant::now(), 1));
                                    s.scroll.set_offset(point(px(0.), px(0.)));
                                    cx.notify();
                                }
                            }))
                            .child(draw_icon(
                                Icon::Lyrics,
                                15.,
                                rgb(if self.settings_lyrics { ACCENT } else { TEXT_MUTED }).into(),
                            ))
                            .child("Lyrics theater"),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(TEXT_MUTED))
                    .child("Changes save automatically"),
            );
        let wide = f32::from(window.viewport_size().width) / UI_SCALE - self.sidebar_width(window)
            >= 860.;
        let mut panel = div().relative().child(if self.settings_lyrics {
            self.render_lyrics_settings(wide, cx)
        } else {
            self.render_sidebar_settings(wide, cx)
        });
        if let Some((started, dir)) = self.settings_tab_changed {
            let elapsed = started.elapsed().as_secs_f32();
            const TAB_ANIM_SECS: f32 = 0.20;
            if elapsed < TAB_ANIM_SECS && !self.library.data.lyrics.reduce_motion {
                window.request_animation_frame();
                let t = (elapsed / TAB_ANIM_SECS).clamp(0., 1.);
                let ease = 1. - (1. - t).powi(3);
                panel = panel
                    .opacity(0.25 + 0.75 * ease)
                    .left(px((1. - ease) * (dir as f32) * 14.));
            } else {
                self.settings_tab_changed = None;
            }
        }
        div()
            .pb_6()
            .child(self.page_heading("Settings"))
            .child(tabs)
            .child(panel)
    }

    fn render_sidebar_settings(&mut self, wide: bool, cx: &mut Context<Self>) -> Div {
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

        let mut order = div().flex().flex_col().gap(px(5.));
        for (index, &item) in items.iter().enumerate() {
            let name = self.page_title(item.page());
            let drag = SidebarDrag {
                item,
                name: name.clone(),
            };
            let shown = !self.library.data.sidebar.hidden_items.contains(&item);
            let row = div()
                .id(("settings-sidebar-row", index))
                .px_3()
                .py(px(6.5))
                .rounded(px(8.))
                .bg(rgb(if shown { 0x191924 } else { 0x12121a }))
                .border_1()
                .border_color(rgba(if shown { 0xffffff10 } else { 0xffffff06 }))
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .id(("settings-sidebar-drag", index))
                        .flex_1()
                        .min_w_0()
                        .cursor_move()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone()))
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(TEXT_DIM))
                                .child("⋮⋮"),
                        )
                        .child(draw_icon(
                            item.icon(),
                            16.,
                            rgb(if shown { ACCENT } else { TEXT_DIM }).into(),
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(if shown { TEXT } else { TEXT_DIM }))
                                .truncate()
                                .child(name),
                        )
                        .when(!shown, |el| {
                            el.child(
                                div()
                                    .px_2()
                                    .py(px(2.))
                                    .rounded(px(4.))
                                    .bg(rgb(0x211e2d))
                                    .text_size(px(11.))
                                    .text_color(rgb(TEXT_DIM))
                                    .child("Hidden"),
                            )
                        }),
                )
                .child(switch_pill(
                    ("settings-sidebar-toggle", index),
                    shown,
                    cx.listener(move |s, _, _, cx| {
                        s.toggle_sidebar_item(item);
                        cx.notify();
                    }),
                ));
            order = order.child(self.sidebar_drag_target(row, item, cx));
        }

        let sidebar_card = settings_card(
            "Sidebar navigation",
            "Drag rows to reorder items or toggle switches to show and hide them.",
            Some(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        div()
                            .px_2p5()
                            .py_1()
                            .rounded_full()
                            .bg(rgb(0x1b1a28))
                            .text_xs()
                            .text_color(rgb(TEXT_MUTED))
                            .child(format!("{visible_count}/{total} shown")),
                    )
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
                    ))
                    .into_any_element(),
            ),
            order,
        );

        let repeat_segment = div()
            .p(px(3.))
            .rounded(px(8.))
            .bg(rgb(0x111119))
            .border_1()
            .border_color(rgba(0xffffff12))
            .flex()
            .gap(px(3.))
            .children(
                [
                    (crate::library::Repeat::Off, "Off"),
                    (crate::library::Repeat::All, "Collection"),
                    (crate::library::Repeat::One, "Song"),
                ]
                .into_iter()
                .map(|(mode, label)| {
                    let active = self.repeat == mode;
                    div()
                        .id(SharedString::from(format!("repeat-seg-{label}")))
                        .px_3()
                        .py(px(5.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .bg(rgb(if active { ACCENT } else { 0x111119 }))
                        .text_color(rgb(if active { 0x14121d } else { TEXT_MUTED }))
                        .hover(|el| {
                            if active {
                                el.bg(rgb(ACCENT_HOVER))
                            } else {
                                el.bg(rgb(BG_HOVER)).text_color(rgb(TEXT))
                            }
                        })
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.set_repeat(mode);
                            cx.notify();
                        }))
                        .child(label)
                }),
            );

        let layout_segment = div()
            .p(px(3.))
            .rounded(px(8.))
            .bg(rgb(0x111119))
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
                    .bg(rgb(if !collapsed { ACCENT } else { 0x111119 }))
                    .text_color(rgb(if !collapsed { 0x14121d } else { TEXT_MUTED }))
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
                    .bg(rgb(if collapsed { ACCENT } else { 0x111119 }))
                    .text_color(rgb(if collapsed { 0x14121d } else { TEXT_MUTED }))
                    .on_click(cx.listener(|s, _, window, cx| {
                        if !s.library.data.sidebar.collapsed {
                            s.toggle_sidebar(window);
                            cx.notify();
                        }
                    }))
                    .child("Compact rail"),
            );

        let shuffle_segment = div()
            .p(px(3.))
            .rounded(px(8.))
            .bg(rgb(0x111119))
            .border_1()
            .border_color(rgba(0xffffff12))
            .flex()
            .gap(px(3.))
            .children(
                [
                    (ShuffleMode::Off, "Off"),
                    (ShuffleMode::On, "Shuffle"),
                    (ShuffleMode::Endless, "Endless"),
                ]
                .into_iter()
                .map(|(mode, label)| {
                    let active = self.shuffle == mode;
                    div()
                        .id(SharedString::from(format!("shuffle-seg-{label}")))
                        .px_3()
                        .py(px(5.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .bg(rgb(if active { ACCENT } else { 0x111119 }))
                        .text_color(rgb(if active { 0x14121d } else { TEXT_MUTED }))
                        .hover(|el| {
                            if active {
                                el.bg(rgb(ACCENT_HOVER))
                            } else {
                                el.bg(rgb(BG_HOVER)).text_color(rgb(TEXT))
                            }
                        })
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.set_shuffle(mode);
                            cx.notify();
                        }))
                        .child(label)
                }),
            );

        let playback_card = settings_card(
            "Playback & workspace",
            "Configure queue ordering, repeat mode, and sidebar layout.",
            None,
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(setting_tile(
                    "Shuffle mode",
                    "Off, standard shuffle, or endless session-adaptive queue.",
                    shuffle_segment,
                ))
                .child(setting_tile(
                    "Repeat",
                    "Repeat current collection or active song.",
                    repeat_segment,
                ))
                .child(setting_tile(
                    "Sidebar layout",
                    "Switch between full labels and compact icon rail.",
                    layout_segment,
                )),
        );

        let shortcuts = [
            ("Play or pause", vec!["Space"]),
            ("Seek 10 seconds", vec!["←", "→"]),
            ("Previous or next track", vec!["Ctrl", "←", "→"]),
            ("Adjust volume", vec!["Ctrl", "↑", "↓"]),
            ("Mute or unmute", vec!["Ctrl", "M"]),
            ("Quick search", vec!["Ctrl", "K"]),
            ("Lyrics theater", vec!["Ctrl", "Shift", "L"]),
            ("Toggle fullscreen", vec!["F11"]),
        ];
        let shortcuts_card = settings_card(
            "Keyboard shortcuts",
            "Global controls available anywhere in Sona.",
            None,
            div().flex().flex_col().gap(px(6.)).children(
                shortcuts.into_iter().map(|(label, keys)| {
                    div()
                        .px_3()
                        .py(px(8.))
                        .rounded(px(8.))
                        .bg(rgb(0x181823))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(div().text_sm().text_color(rgb(TEXT)).child(label))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .children(keys.into_iter().map(keycap)),
                        )
                }),
            ),
        );

        let right_column = div()
            .flex_1()
            .min_w(px(300.))
            .flex()
            .flex_col()
            .gap_4()
            .child(playback_card)
            .child(self.discord_settings(cx))
            .child(shortcuts_card);

        let container = div()
            .mx_6()
            .mt_5()
            .max_w(px(1100.));
        if wide {
            container
                .flex()
                .items_start()
                .gap_5()
                .child(div().flex_1().min_w(px(340.)).child(sidebar_card))
                .child(right_column)
        } else {
            container
                .flex()
                .flex_col()
                .gap_4()
                .child(sidebar_card)
                .child(right_column)
        }
    }

    fn discord_settings(&self, cx: &mut Context<Self>) -> Div {
        let preferences = self.library.data.discord;
        settings_card(
            "Discord",
            "Share what you're listening to with friends on Discord desktop.",
            None,
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(setting_tile(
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
                ))
                .child(setting_tile(
                    "Synced lyrics",
                    "Show the current synced line in your Discord activity.",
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
                )),
        )
    }
}

pub(super) struct SidebarTooltip(pub(super) String);

impl Render for SidebarTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .rounded_md()
            .px_2()
            .py_1()
            .bg(rgb(BG_MODAL))
            .text_color(rgb(TEXT))
            .text_sm()
            .child(self.0.clone())
    }
}
