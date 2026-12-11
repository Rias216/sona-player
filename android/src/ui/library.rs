use super::{Page, Playlist, Sona, caption, cover, icon, palette, pill, title};
use crate::{
    catalog::{ArtistProfile, Track},
    library::index::{self, FollowedArtist},
};
use gpui::{prelude::*, *};
use std::{ops::Range, rc::Rc};

#[derive(Default)]
pub(super) struct LibraryIndex {
    albums: Option<Rc<[Track]>>,
    artists: Option<Rc<[index::ArtistEntry]>>,
}

// Keep the full content height in the existing scroll container while constructing
// and laying out only the rows intersecting its clip.
pub(super) fn visible_rows(
    count: usize,
    height: Pixels,
    gap: Pixels,
    render: impl Fn(Range<usize>, &mut App) -> Vec<AnyElement> + 'static,
) -> impl IntoElement {
    VisibleItems {
        axis: Axis::Vertical,
        count,
        extent: height,
        gap,
        render,
    }
}

pub(super) fn visible_cards(
    count: usize,
    width: Pixels,
    gap: Pixels,
    render: impl Fn(Range<usize>, &mut App) -> Vec<AnyElement> + 'static,
) -> impl IntoElement {
    VisibleItems {
        axis: Axis::Horizontal,
        count,
        extent: width,
        gap,
        render,
    }
}

struct VisibleItems<F> {
    axis: Axis,
    count: usize,
    extent: Pixels,
    gap: Pixels,
    render: F,
}

impl<F: Fn(Range<usize>, &mut App) -> Vec<AnyElement> + 'static> IntoElement for VisibleItems<F> {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl<F: Fn(Range<usize>, &mut App) -> Vec<AnyElement> + 'static> Element for VisibleItems<F> {
    type RequestLayoutState = ();
    type PrepaintState = Vec<AnyElement>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let extent = self.extent * self.count + self.gap * self.count.saturating_sub(1);
        let (size, measure_child) = match self.axis {
            Axis::Vertical => (size(relative(1.).into(), extent.into()), None),
            Axis::Horizontal => {
                // One card gives the rail its natural cross-axis height for the current font.
                let measure = (self.render)(0..self.count.min(1), cx)
                    .into_iter()
                    .next()
                    .map(|mut card| card.request_layout(window, cx));
                (size(extent.into(), auto()), measure)
            }
        };
        let style = Style {
            size,
            flex_shrink: 0.,
            ..Default::default()
        };
        (window.request_layout(style, measure_child, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let clip = bounds.intersect(&window.content_mask().bounds);
        if clip.size.height <= px(0.) || clip.size.width <= px(0.) {
            return Vec::new();
        }
        let (start, end, size, direction) = match self.axis {
            Axis::Vertical => (
                clip.top() - bounds.top(),
                clip.bottom() - bounds.top(),
                size(bounds.size.width, self.extent),
                point(0., 1.),
            ),
            Axis::Horizontal => (
                clip.left() - bounds.left(),
                clip.right() - bounds.left(),
                size(self.extent, bounds.size.height),
                point(1., 0.),
            ),
        };
        let stride = self.extent + self.gap;
        let first = (start / stride).floor() as usize;
        let end = ((end / stride).ceil() as usize).min(self.count);
        let mut items = (self.render)(first..end, cx);
        let space = size.map(AvailableSpace::Definite);
        for (index, item) in (first..end).zip(&mut items) {
            let distance = stride * index;
            item.prepaint_as_root(
                bounds.origin + point(distance * direction.x, distance * direction.y),
                space,
                window,
                cx,
            );
        }
        items
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        rows: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        for row in rows {
            row.paint(window, cx);
        }
    }
}

impl Sona {
    fn saved_tracks(&self) -> impl Iterator<Item = &Track> {
        self.saved.liked.iter().chain(
            self.saved
                .playlists
                .iter()
                .flat_map(|playlist| &playlist.tracks),
        )
    }

    pub(super) fn followed(&self, artist: &ArtistProfile) -> bool {
        self.saved.followed_artists.iter().any(|entry| {
            entry.browse_id == artist.browse_id || entry.name.eq_ignore_ascii_case(&artist.name)
        })
    }

    pub(super) fn toggle_artist(&mut self, artist: &ArtistProfile, cx: &mut Context<Self>) {
        if self.followed(artist) {
            self.saved.followed_artists.retain(|entry| {
                entry.browse_id != artist.browse_id
                    && !entry.name.eq_ignore_ascii_case(&artist.name)
            });
        } else {
            self.saved.followed_artists.insert(
                0,
                FollowedArtist {
                    name: artist.name.clone(),
                    browse_id: artist.browse_id.clone(),
                    thumbnail: artist.avatar.clone(),
                },
            );
        }
        crate::media::haptic(0);
        self.save(cx);
        cx.notify();
    }

    pub(super) fn library_albums(&self, cx: &Context<Self>) -> Div {
        let albums = self
            .library_index
            .borrow_mut()
            .albums
            .get_or_insert_with(|| index::index_albums(self.saved_tracks()).into())
            .clone();
        let entity = cx.entity();
        div().flex().flex_col().when_else(
            albums.is_empty(),
            |column| {
                column.child(self.empty_collection(
                    "No albums yet",
                    "Like a song or add it to a playlist to save its album here.",
                    "icons/library.svg",
                    cx,
                ))
            },
            |column| {
                column.child(visible_rows(
                    albums.len(),
                    px(62.),
                    px(8.),
                    move |range, cx| {
                        entity.update(cx, |_, cx| {
                            range
                                .map(|index| Self::library_album_row(index, &albums[index], cx))
                                .collect()
                        })
                    },
                ))
            },
        )
    }

    fn library_album_row(index: usize, track: &Track, cx: &Context<Self>) -> AnyElement {
        let track = track.clone();
        div()
            .id(("library-album", index))
            .w_full()
            .h(px(62.))
            .rounded_lg()
            .px_2()
            .bg(rgb(palette().panel))
            .flex()
            .items_center()
            .gap_3()
            .child(
                div()
                    .size(px(44.))
                    .rounded_md()
                    .flex_none()
                    .overflow_hidden()
                    .child(cover(&track, 144)),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .child(title(track.album.clone(), 15.).truncate())
                    .child(caption(track.artist.clone()).truncate()),
            )
            .child(icon("icons/forward.svg", palette().muted, 17.))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_track_album(&track, window, cx);
            }))
            .into_any_element()
    }

    pub(super) fn open_track_album(
        &mut self,
        track: &Track,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(release) = track.album_release() {
            self.album(
                release.browse_id,
                release.title,
                track.artist.clone(),
                release.thumbnail,
                cx,
            );
        } else {
            self.focus_search(window, cx);
            self.search.update(cx, |input, cx| {
                input.set_value(format!("{} {}", track.artist, track.album), cx)
            });
            self.search(cx);
        }
    }

    pub(super) fn library_artists(&self, cx: &Context<Self>) -> Div {
        let artists = self
            .library_index
            .borrow_mut()
            .artists
            .get_or_insert_with(|| {
                index::index_artists(
                    &self.saved.followed_artists,
                    self.saved_tracks().chain(&self.saved.recent),
                )
                .into()
            })
            .clone();
        let entity = cx.entity();
        div().flex().flex_col().when_else(
            artists.is_empty(),
            |column| {
                column.child(self.empty_collection(
                    "No artists yet",
                    "Follow an artist or start listening to see artists here.",
                    "icons/person.svg",
                    cx,
                ))
            },
            |column| {
                column.child(visible_rows(
                    artists.len(),
                    px(62.),
                    px(8.),
                    move |range, cx| {
                        entity.update(cx, |_, cx| {
                            range
                                .map(|index| Self::library_artist_row(index, &artists[index], cx))
                                .collect()
                        })
                    },
                ))
            },
        )
    }

    fn library_artist_row(
        index: usize,
        artist: &index::ArtistEntry,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = artist.browse_id.clone().unwrap_or_default();
        let name = artist.name.clone();
        let image = if artist.avatar_url.is_empty() {
            artist
                .cover_track
                .as_ref()
                .map(super::cover_source)
                .unwrap_or_default()
        } else {
            artist.avatar_url.clone().into()
        };
        div()
            .id(("library-artist", index))
            .w_full()
            .h(px(62.))
            .rounded_lg()
            .px_2()
            .bg(rgb(palette().panel))
            .flex()
            .items_center()
            .gap_3()
            .child(
                div()
                    .size(px(44.))
                    .rounded_full()
                    .flex_none()
                    .overflow_hidden()
                    .child(super::artist_portrait(image, 44)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(title(name.clone(), 15.).truncate())
                    .child(caption(if artist.followed {
                        "Following"
                    } else {
                        "Artist"
                    })),
            )
            .child(icon("icons/forward.svg", palette().muted, 17.))
            .on_click(cx.listener(move |this, _, _, cx| this.artist(id.clone(), name.clone(), cx)))
            .into_any_element()
    }

    pub(super) fn submit_library_import(&mut self, cx: &mut Context<Self>) {
        if self.current_page() != Some(Page::ImportLink) || self.import_cancel.is_some() {
            return;
        }
        let link =
            crate::playlist_import::PlaylistLink::parse(self.import_link.read(cx).value().trim());
        match link {
            Ok(link) => self.start_import(link, cx),
            Err(_) => {
                self.import_status =
                    Some("Enter a public Spotify or YouTube Music playlist link.".into());
                cx.notify();
            }
        }
    }

    pub(super) fn library_import(&self, cx: &Context<Self>) -> Div {
        let loading = self.import_cancel.is_some();
        let ready = self.import_review.is_some();
        super::surface()
            .relative()
            .overflow_hidden()
            .child(super::wave_surface())
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(super::emblem("icons/link.svg", 44., false))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(title("Public playlist link", 19.))
                                    .child(caption("Spotify or YouTube Music")),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .items_center()
                            .child(div().flex_1().min_w_0().when_else(
                                loading || ready,
                                |field| {
                                    field.child(
                                        div()
                                            .h(px(49.))
                                            .px_3()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .rounded_lg()
                                            .bg(rgb(palette().surface_end))
                                            .border_1()
                                            .border_color(rgb(palette().border))
                                            .child(icon("icons/link.svg", palette().accent, 16.))
                                            .child(
                                                caption(
                                                    self.import_link
                                                        .read(cx)
                                                        .value()
                                                        .trim()
                                                        .to_owned(),
                                                )
                                                .min_w_0()
                                                .truncate(),
                                            ),
                                    )
                                },
                                |field| field.child(self.import_link.clone()),
                            ))
                            .when(!loading && !ready, |row| {
                                row.child(
                                    super::control(
                                        "paste-import-link",
                                        "icons/clipboard.svg",
                                        palette().accent,
                                    )
                                    .rounded_lg()
                                    .bg(rgb(palette().surface))
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            let link = cx
                                                .read_from_clipboard()
                                                .and_then(|item| item.text());
                                            if let Some(link) =
                                                link.filter(|link| !link.trim().is_empty())
                                            {
                                                this.import_link.update(cx, |input, cx| {
                                                    input.set_value(link.trim().to_owned(), cx)
                                                });
                                                this.import_status = None;
                                            } else {
                                                this.import_status = Some(
                                                    "Copy a playlist link to paste it here.".into(),
                                                );
                                            }
                                            cx.notify();
                                        },
                                    )),
                                )
                            }),
                    )
                    .when_some(self.import_status.clone(), |card, status| {
                        card.child(caption(status).text_color(rgb(if loading {
                            palette().text
                        } else {
                            palette().muted
                        })))
                    })
                    .when_else(
                        loading,
                        |card| {
                            card.child(
                                pill(
                                    "cancel-library-import",
                                    "Cancel import",
                                    "icons/close.svg",
                                    false,
                                )
                                .self_start()
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.cancel_import();
                                        cx.notify();
                                    },
                                )),
                            )
                        },
                        |card| {
                            card.child(
                                pill(
                                    "start-library-import",
                                    if ready {
                                        "Review playlist"
                                    } else {
                                        "Find songs"
                                    },
                                    "icons/forward.svg",
                                    true,
                                )
                                .self_start()
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        if ready {
                                            this.open(Page::ImportReview);
                                            cx.notify();
                                        } else {
                                            this.submit_library_import(cx);
                                        }
                                    },
                                )),
                            )
                        },
                    ),
            )
    }

    pub(super) fn import_review(&self, cx: &Context<Self>) -> Div {
        let Some(playlist) = &self.import_review else {
            return div();
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                super::surface()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .size(px(58.))
                                    .flex_none()
                                    .rounded(px(7.))
                                    .overflow_hidden()
                                    .child(super::collection_art(&playlist.tracks)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(title("Playlist name", 15.))
                                    .child(caption(format!(
                                        "{} matched · {} unmatched",
                                        playlist.tracks.len(),
                                        playlist.skipped
                                    )))
                                    .when(playlist.spotify_preview_limit_reached, |label| {
                                        label.child(caption("Public Spotify preview"))
                                    }),
                            ),
                    )
                    .child(self.playlist_name.clone())
                    .child(
                        pill("commit-import", "Save playlist", "icons/check.svg", true)
                            .self_start()
                            .on_click(cx.listener(|this, _, _, cx| this.save_import(cx))),
                    ),
            )
            .child(self.rows(&playlist.tracks, false, cx))
    }

    pub(super) fn save_import(&mut self, cx: &mut Context<Self>) {
        if self.current_page() != Some(Page::ImportReview) {
            return;
        }
        let name: String = self
            .playlist_name
            .read(cx)
            .value()
            .trim()
            .chars()
            .take(120)
            .collect();
        if name.is_empty() {
            self.message = Some("Enter a playlist name".into());
            cx.notify();
            return;
        }
        if let Some(imported) = self.import_review.take() {
            let id = crate::device_sync::playlist_id();
            self.saved.playlists.push(Playlist {
                id,
                name,
                tracks: imported.tracks.into(),
                favorite: false,
                cover: Default::default(),
            });
            self.import_status = None;
            self.back();
            if self.current_page() == Some(Page::ImportLink) {
                self.back();
            }
            self.open(Page::Playlist(id));
            self.save_collection(cx);
            cx.notify();
        }
    }

    fn playlist_mut(&mut self, id: u64) -> Option<&mut Playlist> {
        self.saved
            .playlists
            .iter_mut()
            .find(|playlist| playlist.id == id)
    }

    pub(super) fn edit_playlist(&mut self, id: Option<u64>, cx: &mut Context<Self>) {
        let name = id
            .and_then(|id| {
                self.saved
                    .playlists
                    .iter()
                    .find(|playlist| playlist.id == id)
            })
            .map_or_else(String::new, |playlist| playlist.name.clone());
        self.playlist_name
            .update(cx, |input, cx| input.set_value(name, cx));
        self.open(Page::PlaylistEdit(id));
        cx.notify();
    }

    pub(super) fn save_playlist(&mut self, cx: &mut Context<Self>) {
        let Some(Page::PlaylistEdit(id)) = self.current_page() else {
            return;
        };
        let name: String = self
            .playlist_name
            .read(cx)
            .value()
            .trim()
            .chars()
            .take(120)
            .collect();
        if name.is_empty() {
            self.message = Some("Enter a playlist name".into());
            cx.notify();
            return;
        }
        let id = if let Some(id) = id {
            let Some(playlist) = self.playlist_mut(id) else {
                return;
            };
            playlist.name = name;
            id
        } else {
            let id = crate::device_sync::playlist_id();
            let tracks = self.playlist_seed.take().into_iter().collect::<Vec<_>>();
            self.saved.playlists.push(Playlist {
                id,
                name,
                tracks: tracks.into(),
                favorite: false,
                cover: Default::default(),
            });
            id
        };
        self.pages.pop();
        if self.current_page() == Some(Page::PlaylistPick) {
            self.pages.pop();
            self.message = Some("Song added to playlist".into());
        }
        self.open(Page::Playlist(id));
        self.save_collection(cx);
        cx.notify();
    }

    fn add_playlist_track(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(track) = self.playlist_seed.take()
            && let Some(playlist) = self.playlist_mut(id)
        {
            self.message = if playlist.tracks.iter().any(|entry| entry.id == track.id) {
                Some("This song is already in the playlist".into())
            } else {
                playlist.tracks.push(track);
                self.save_collection(cx);
                Some("Song added to playlist".into())
            };
        }
        self.back();
        cx.notify();
    }

    pub(super) fn remove_playlist_track(
        &mut self,
        id: u64,
        track_id: &str,
        cx: &mut Context<Self>,
    ) {
        if let Some(playlist) = self.playlist_mut(id) {
            playlist.tracks.retain(|entry| entry.id != track_id);
            self.save_collection(cx);
        }
    }

    pub(super) fn playlist_picker(&self, cx: &Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                pill("new-playlist", "New playlist", "icons/plus.svg", true)
                    .self_start()
                    .on_click(cx.listener(|this, _, _, cx| this.edit_playlist(None, cx))),
            )
            .children(self.saved.playlists.iter().map(|playlist| {
                let id = playlist.id;
                div()
                    .id(("choose-playlist", id))
                    .flex()
                    .items_center()
                    .justify_between()
                    .min_h(px(48.))
                    .gap_2()
                    .px_3()
                    .bg(rgb(palette().panel))
                    .rounded_lg()
                    .child(title(playlist.name.clone(), 16.).truncate())
                    .child(caption(format!("{} songs", playlist.tracks.len())))
                    .on_click(cx.listener(move |this, _, _, cx| this.add_playlist_track(id, cx)))
            }))
            .into_any_element()
    }

    pub(super) fn playlist_page(&self, id: u64, cx: &Context<Self>) -> AnyElement {
        let Some(playlist) = self
            .saved
            .playlists
            .iter()
            .find(|playlist| playlist.id == id)
        else {
            return div().into_any_element();
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_3()
            .child(
                super::surface()
                    .relative()
                    .overflow_hidden()
                    .flex_none()
                    .child(super::wave_surface())
                    .child(
                        div()
                            .relative()
                            .flex()
                            .items_center()
                            .gap_3()
                            .p_3()
                            .child(
                                div()
                                    .size(px(72.))
                                    .flex_none()
                                    .rounded(px(8.))
                                    .overflow_hidden()
                                    .child(super::collection_art(&playlist.tracks)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        title(playlist.name.clone(), 24.)
                                            .line_height(px(28.))
                                            .line_clamp(2),
                                    )
                                    .child(
                                        caption(super::song_count(playlist.tracks.len())).mt_1(),
                                    ),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .when(!playlist.tracks.is_empty(), |row| {
                        row.child(
                            pill("play-list", "Play", "icons/play.svg", true)
                                .px(px(9.))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    crate::media::haptic(1);
                                    this.play_page(Page::Playlist(id), 0);
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        pill(
                            "pin-list",
                            if playlist.favorite {
                                "Pinned"
                            } else {
                                "Pin to Home"
                            },
                            if playlist.favorite {
                                "icons/heart-filled.svg"
                            } else {
                                "icons/heart-outline.svg"
                            },
                            playlist.favorite,
                        )
                        .px(px(9.))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(playlist) = this.playlist_mut(id) {
                                playlist.favorite = !playlist.favorite;
                                crate::media::haptic(0);
                                this.save_collection(cx);
                                cx.notify();
                            }
                        })),
                    )
                    .child(div().flex_1())
                    .child(
                        super::control("rename-list", "icons/edit.svg", palette().muted)
                            .rounded_lg()
                            .bg(rgb(palette().surface))
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.edit_playlist(Some(id), cx)),
                            ),
                    )
                    .child(
                        super::control("delete-list", "icons/trash.svg", palette().muted)
                            .rounded_lg()
                            .bg(rgb(palette().surface))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open(Page::PlaylistDelete(id));
                                cx.notify();
                            })),
                    ),
            )
            .child(self.track_page(Page::Playlist(id), cx))
            .into_any_element()
    }

    pub(super) fn playlist_editor(&self, cx: &Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                super::surface()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_3()
                    .child(title("Playlist name", 15.))
                    .child(self.playlist_name.clone())
                    .child(
                        pill("save-playlist", "Save", "icons/check.svg", true)
                            .self_start()
                            .on_click(cx.listener(|this, _, _, cx| this.save_playlist(cx))),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn playlist_delete(&self, id: u64, cx: &Context<Self>) -> AnyElement {
        let Some(playlist) = self
            .saved
            .playlists
            .iter()
            .find(|playlist| playlist.id == id)
        else {
            return div().into_any_element();
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(title(playlist.name.clone(), 22.))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        pill("cancel-playlist-delete", "Cancel", "icons/back.svg", false)
                            .text_color(rgb(palette().muted))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.back();
                                cx.notify();
                            })),
                    )
                    .child(
                        pill("confirm-delete", "Delete playlist", "icons/trash.svg", true)
                            .bg(rgb(palette().accent))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.saved.playlists.retain(|playlist| playlist.id != id);
                                this.save_collection(cx);
                                this.pages.clear();
                                this.update_back();
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }
}
