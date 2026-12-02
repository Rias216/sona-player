use super::*;
use crate::{
    engine::Waveform,
    library::ProfileImageBytes,
    social::{
        NOTE_LIMIT, ReceivedShare, SharedTrack, SongHighlight, SongNote, read_share_attachment,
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
    highlight_drag: Option<usize>,
    media: ProfileImageBytes,
    picking: bool,
    error: Option<String>,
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

fn highlight_time(value: &str) -> Option<u32> {
    let value = value.trim();
    let (minutes, seconds) = match value.split_once(':') {
        Some((minutes, seconds)) => (Some(minutes.parse::<u32>().ok()?), seconds),
        None => (None, value),
    };
    let (whole, fraction) = seconds.split_once('.').unwrap_or((seconds, ""));
    let whole = whole.parse::<u32>().ok()?;
    if fraction.len() > 3 || !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let fraction_ms = fraction.parse::<u32>().unwrap_or(0) * 10_u32.pow(3 - fraction.len() as u32);
    if minutes.is_some() && whole >= 60 {
        return None;
    }
    minutes
        .unwrap_or(0)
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

fn timeline_selection(fields: &[Input; 2], duration: u32) -> SongHighlight {
    let start_ms = highlight_time(&fields[0].value)
        .unwrap_or(0)
        .min(duration - 1);
    let end_ms = highlight_time(&fields[1].value)
        .unwrap_or(duration)
        .clamp(start_ms + 1, duration);
    SongHighlight { start_ms, end_ms }
}

fn highlight_timeline(
    range: Option<SongHighlight>,
    duration_ms: u32,
    waveform: Option<Arc<Waveform>>,
    axis: Option<Rc<Cell<Option<Bounds<Pixels>>>>>,
) -> Stateful<Div> {
    let editable = axis.is_some();
    let scale = duration_ms.max(1) as f32;
    let selected = range.map(|range| range.start_ms as f32 / scale..range.end_ms as f32 / scale);
    div()
        .id("share-highlight-timeline")
        .h(px(if editable { 72. } else { 42. }))
        .flex_shrink_0()
        .child(
            canvas(
                move |bounds, _, _| {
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
                    inner
                },
                move |_, bounds, window, _| {
                    let paint = |window: &mut Window, x, y, width, height, radius, color| {
                        window.paint_quad(
                            gpui::fill(Bounds::new(point(x, y), Size::new(width, height)), color)
                                .corner_radii(radius),
                        );
                    };
                    let x = |ratio| bounds.origin.x + bounds.size.width * ratio;
                    let height = bounds.size.height;
                    let baseline = bounds.bottom() - px(if editable { 8. } else { 3. });
                    let muted = palette().muted;
                    let accent = palette().accent;
                    let wash = |color: u32, top, bottom| {
                        linear_gradient(
                            180.,
                            linear_color_stop(rgba((color << 8) | top), 0.),
                            linear_color_stop(rgba((color << 8) | bottom), 1.),
                        )
                    };
                    if let Some(range) = &selected {
                        let selection = Bounds::new(
                            point(x(range.start), bounds.top()),
                            Size::new(x(range.end) - x(range.start), height),
                        );
                        window.paint_quad(gpui::fill(selection, wash(accent, 0x18, 0x03)));
                    }
                    paint(
                        window,
                        x(0.),
                        baseline,
                        bounds.size.width,
                        px(1.),
                        px(0.),
                        rgba((muted << 8) | 0x42),
                    );
                    if let Some(waveform) = &waveform {
                        let step = bounds.size.width / waveform.peaks.len().max(1) as f32;
                        let width = step * 0.67;
                        let headroom = baseline - bounds.top() - px(4.);
                        let selected_x = selected.as_ref().map(|r| x(r.start)..x(r.end));
                        for (i, &peak) in waveform.peaks.iter().enumerate() {
                            if peak == 0 {
                                continue;
                            }
                            let left = bounds.left() + step * (i as f32 + 0.165);
                            let amplitude = headroom * (f32::from(peak) / 255.);
                            let bar = Bounds::new(
                                point(left, baseline - amplitude),
                                Size::new(width, amplitude),
                            );
                            let radius = (width * 0.5).min(amplitude);
                            let shape = |color| {
                                gpui::fill(bar, color).corner_radii(gpui::Corners {
                                    top_left: radius,
                                    top_right: radius,
                                    bottom_left: gpui::px(0.),
                                    bottom_right: gpui::px(0.),
                                })
                            };
                            window.paint_quad(shape(wash(muted, 0xbc, 0x68)));
                            if let Some(range) = &selected_x {
                                let left = bar.left().max(range.start);
                                let right = bar.right().min(range.end);
                                if right > left {
                                    let mask = Bounds::new(
                                        point(left, bounds.top()),
                                        Size::new(right - left, height),
                                    );
                                    window.with_content_mask(
                                        Some(gpui::ContentMask { bounds: mask }),
                                        |window| {
                                            window.paint_quad(shape(wash(accent, 0xff, 0xc8)));
                                        },
                                    );
                                }
                            }
                        }
                    }
                    if editable {
                        for i in 0..=8 {
                            let tick = px(if i % 4 == 0 { 4. } else { 2. });
                            paint(
                                window,
                                x(i as f32 / 8.) - px(0.5),
                                bounds.bottom() - tick,
                                px(1.),
                                tick,
                                px(0.5),
                                rgba((muted << 8) | 0x71),
                            );
                        }
                    }
                    if let Some(range) = &selected {
                        for (ratio, start) in [(range.start, true), (range.end, false)] {
                            let top = bounds.top() + px(3.);
                            let bottom = bounds.bottom() - px(5.);
                            paint(
                                window,
                                x(ratio) - px(0.75),
                                top,
                                px(1.5),
                                bottom - top,
                                px(0.75),
                                rgba(accent_rgba(0xc0)),
                            );
                            if editable {
                                let y = if start { top } else { bottom - px(12.) };
                                paint(
                                    window,
                                    x(ratio) - px(4.),
                                    y,
                                    px(8.),
                                    px(12.),
                                    px(4.),
                                    rgb(accent),
                                );
                                paint(
                                    window,
                                    x(ratio) - px(0.75),
                                    y + px(3.),
                                    px(1.5),
                                    px(6.),
                                    px(0.75),
                                    rgb(palette().on_accent),
                                );
                            }
                        }
                    }
                },
            )
            .size_full(),
        )
}

pub(crate) struct ShareMedia {
    bytes: Arc<[u8]>,
    source: listener::BannerSource,
}

fn share_title(title: &'static str) -> Div {
    div()
        .min_w_0()
        .flex_1()
        .text_size(text_px(22.))
        .font_weight(FontWeight::BOLD)
        .text_color(rgb(palette().heading))
        .child(title)
}

fn share_track(track: &Track, cover: Option<art::CoverArt>) -> Div {
    context_menu_header()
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
    context_menu_surface()
        .id(id)
        .w(px(490.))
        .max_w(window.viewport_size().width - px(24.))
        .max_h(window.viewport_size().height - px(28.))
        .occlude()
        .p_4()
        .flex()
        .flex_col()
        .gap_3()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

fn share_button(
    id: &'static str,
    icon: Icon,
    label: &'static str,
    primary: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let text = if primary {
        palette().on_accent
    } else {
        palette().text
    };
    div()
        .id(id)
        .px_3()
        .h(px(36.))
        .rounded(px(8.))
        .flex()
        .items_center()
        .justify_center()
        .gap_2()
        .cursor_pointer()
        .bg(rgb(if primary {
            palette().accent
        } else {
            palette().pill
        }))
        .hover(|style| {
            style.bg(rgb(if primary {
                palette().accent_hover
            } else {
                palette().hover
            }))
        })
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(text))
        .child(draw_icon(icon, 15., rgb(text).into()))
        .child(label)
        .on_click(on_click)
}

impl Desk {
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
                Either::Left((Ok(Ok(waveform)), _)) => WaveformState::Ready(Arc::new(waveform)),
                _ => WaveformState::Unavailable,
            };
            if let Some(draft) = draft.upgrade() {
                let mut draft = draft.borrow_mut();
                if matches!(&draft.waveform, WaveformState::Loading(load) if Arc::ptr_eq(&load.0, &cancel)) {
                    draft.waveform = waveform;
                    let _ = desk.update(cx, |_, cx| cx.notify());
                }
            }
        }).detach();
    }

    fn begin_highlight_drag(&mut self, x: Pixels, window: &mut Window) {
        let Some(Dialog::SendSong(track, draft)) = &self.dialog else {
            return;
        };
        let mut draft = draft.borrow_mut();
        let duration = self.share_duration_ms(track, &draft);
        let Some(axis) = draft.highlight_axis.get().filter(|_| duration > 0) else {
            return;
        };
        let Some(fields) = &draft.highlight else {
            return;
        };
        let time = (ratio_for_x(axis, x) * f64::from(duration)).round() as u32;
        let SongHighlight {
            start_ms: start,
            end_ms: end,
        } = timeline_selection(fields, duration);
        let index = usize::from(time.abs_diff(end) < time.abs_diff(start));
        draft.highlight_drag = Some(index);
        if let Some(input) = self
            .dialog_keys
            .items
            .iter()
            .find(|item| item.id == ElementId::from(HIGHLIGHT_FIELDS[index]))
        {
            input.focus.focus(window);
        }
        drop(draft);
        self.update_highlight_drag(x, false);
    }

    pub(super) fn update_highlight_drag(&mut self, x: Pixels, finish: bool) -> bool {
        let Some(Dialog::SendSong(track, draft)) = &self.dialog else {
            return false;
        };
        let mut draft = draft.borrow_mut();
        let Some(index) = draft.highlight_drag else {
            return false;
        };
        if finish {
            draft.highlight_drag = None;
        }
        let duration = self.share_duration_ms(track, &draft);
        let Some(axis) = draft.highlight_axis.get().filter(|_| duration > 0) else {
            return true;
        };
        let Some(fields) = &mut draft.highlight else {
            return true;
        };
        let time = (ratio_for_x(axis, x) * f64::from(duration)).round() as u32;
        let SongHighlight {
            start_ms: start,
            end_ms: end,
        } = timeline_selection(fields, duration);
        let (start, end) = if index == 0 {
            (time.min(end - 1), end)
        } else {
            (start, time.max(start + 1))
        };
        fields[0].set(highlight_label(start), false);
        fields[1].set(highlight_label(end), false);
        draft.error = None;
        true
    }

    pub(crate) fn handle_song_share_key(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(Dialog::SendSong(_, draft)) = self.dialog.clone() else {
            return false;
        };
        if matches!(key.key.as_str(), "escape" | "tab" | "f11") {
            return false;
        }
        if key.key == "enter" && key.modifiers.control {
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
                && key.modifiers.control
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

    pub(super) fn sync_share_media(&mut self, window: &mut Window, cx: &mut App) {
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
            let source = listener::BannerSource::saved(bytes.clone())?;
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

    pub(super) fn render_song_composer(
        &self,
        track: &Track,
        cover: Option<art::CoverArt>,
        draft: &ShareDraft,
        focused: impl Fn(&'static str) -> bool,
        window: &Window,
        cx: &Context<Self>,
        register: &impl Fn(ElementId, Stateful<Div>, Option<(ScrollHandle, usize)>) -> Stateful<Div>,
    ) -> Stateful<Div> {
        let prefs = &self.library.data.social;
        let shareable = SharedTrack::new(track).video.is_some();
        let mut friends: Vec<_> = prefs.contacts.iter().filter(|(_, c)| c.mutual()).collect();
        friends.sort_by_cached_key(|(_, contact)| contact.name().to_lowercase());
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
        let surface = share_surface("send-song", window)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(share_title("Send to a friend"))
                    .child(close),
            )
            .child(share_track(track, cover));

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

        let recipients = div()
            .id("share-friend-list")
            .track_scroll(&draft.recipients)
            .overflow_y_scroll()
            .max_h(px(136.))
            .flex()
            .flex_col()
            .gap_1()
            .children(
                friends
                    .into_iter()
                    .enumerate()
                    .map(|(index, (&peer, contact))| {
                        let id = ElementId::Name(format!("share-friend-{}", peer.to_hex()).into());
                        let selected = draft.recipient == Some(peer);
                        let choice = div()
                            .id(id.clone())
                            .h(px(39.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_2()
                            .rounded(px(7.))
                            .cursor_pointer()
                            .bg(rgb(if selected {
                                mix_color(palette().active, palette().accent, 0.19)
                            } else {
                                palette().card[0]
                            }))
                            .hover(|style| style.bg(rgb(palette().hover)))
                            .child(friends::avatar(
                                contact.profile.as_ref().map(|(_, p)| p.as_ref()),
                                26.,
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
                                row.child(draw_icon(Icon::Check, 16., rgb(palette().accent).into()))
                            })
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if let Some(Dialog::SendSong(_, draft)) = &s.dialog {
                                    let mut draft = draft.borrow_mut();
                                    draft.recipient = Some(peer);
                                    draft.error = None;
                                    cx.notify();
                                }
                            }));
                        register(id, choice, Some((draft.recipients.clone(), index)))
                    }),
            );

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
                "Remove highlight"
            } else {
                "Highlight a part"
            },
            false,
            cx.listener(|s, _, _, cx| {
                if let Some(Dialog::SendSong(track, active)) = s.dialog.clone() {
                    let mut draft = active.borrow_mut();
                    if draft.highlight.is_some() {
                        draft.highlight = None;
                        draft.highlight_drag = None;
                    } else {
                        let start = if s.is_current_track(&track.id) {
                            (s.elapsed() * 1_000.).round() as u32
                        } else {
                            0
                        };
                        let duration = s.share_duration_ms(&track, &draft);
                        let end = if duration == 0 {
                            start.saturating_add(10_000)
                        } else {
                            start.saturating_add(10_000).min(duration)
                        };
                        let start = start.min(end.saturating_sub(1_000));
                        let mut fields = [Input::default(), Input::default()];
                        fields[0].set(highlight_label(start), false);
                        fields[1].set(highlight_label(end), false);
                        draft.highlight = Some(fields);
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
            let range = (duration > 0).then(|| timeline_selection(fields, duration));
            let status = match draft.waveform {
                WaveformState::Loading(_) => Some("Preparing waveform…"),
                WaveformState::Unavailable if duration > 0 => {
                    Some("Waveform unavailable. You can still drag the handles.")
                }
                WaveformState::Unavailable => {
                    Some("Waveform unavailable. Enter the start and end times below.")
                }
                _ => None,
            };
            div()
                .flex()
                .flex_col()
                .gap_2()
                .when(duration > 0, |section| {
                    section
                        .child(
                            highlight_timeline(
                                range,
                                duration,
                                draft.waveform.data().cloned(),
                                Some(draft.highlight_axis.clone()),
                            )
                            .cursor(gpui::CursorStyle::ResizeLeftRight)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|s, event: &gpui::MouseDownEvent, window, cx| {
                                    s.begin_highlight_drag(event.position.x, window);
                                    cx.stop_propagation();
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(
                            div()
                                .px(px(9.))
                                .flex()
                                .justify_between()
                                .text_xs()
                                .text_color(rgb(palette().muted))
                                .child("0:00")
                                .child(timestamp(f64::from(duration) / 2_000.))
                                .child(timestamp(f64::from(duration) / 1_000.)),
                        )
                })
                .children(status.map(|status| {
                    div()
                        .text_xs()
                        .text_color(rgb(palette().muted))
                        .child(status)
                }))
                .child(div().flex().gap_2().children(
                    times.into_iter().zip(fields).enumerate().map(
                        |(index, ((id, pick_id, label), input))| {
                            let field = div()
                                .id(id)
                                .cursor(gpui::CursorStyle::IBeam)
                                .rounded(px(7.))
                                .bg(rgb(palette().card[0]))
                                .px_2()
                                .py_1()
                                .child(input_display(input, focused(id), "0:00"));
                            let pick = share_button(
                                pick_id,
                                Icon::Clock,
                                "Use current time",
                                false,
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
                            );
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(palette().muted))
                                        .child(label),
                                )
                                .child(register(id.into(), field, None))
                                .when(use_playhead, |el| {
                                    el.child(register(pick_id.into(), pick, None))
                                })
                        },
                    ),
                ))
        });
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
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("To"),
                    )
                    .child(recipients.flex_shrink_0())
                    .child(div().flex().child(toggle_highlight))
                    .children(highlight_controls)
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
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap_2()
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
            .rounded(px(8.))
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

    pub(super) fn song_notification_row(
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
                if s.dismiss_song_notification(peer, id, cx) {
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

    pub(super) fn render_received_song(
        &self,
        share: &ReceivedShare,
        track: Track,
        cover: Option<art::CoverArt>,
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
        let track_card = share_track(&track, cover);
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
                    .child(share_title("A song for you"))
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
                        .child(highlight_timeline(Some(range), duration, waveform, None)),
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
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .flex_shrink_0()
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
        for ms in [0, 3, 560, 62_025, 86_400_000] {
            assert_eq!(highlight_time(&highlight_label(ms)), Some(ms));
        }
        assert_eq!(highlight_time("62.025"), Some(62_025));
        for invalid in ["", "-1", "1:60", "1:12.1234", "1:12.5.0", "99999999"] {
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
