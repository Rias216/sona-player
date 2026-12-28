use super::{Desk, Drag, NotificationKind, Page, PreloadJob, SettingsSection, UI_SCALE};
use crate::{
    core::{compatibility, network},
    library::{
        self, Collection, ShuffleMode,
        catalog::{Catalog, SearchRequest, Track},
        downloads,
    },
    mixes,
    playback::{
        lyrics,
        player::{self, Event, Message, State},
        stream,
    },
    social,
    ui::{self, artwork, fonts, input::Input},
};
use anyhow::Result;
use gpui::{prelude::*, *};
use std::{
    cell::Cell,
    collections::{HashMap, VecDeque},
    sync::atomic::Ordering,
    thread,
    time::Instant,
};

#[cfg(target_os = "windows")]
use std::path::PathBuf;

#[cfg(target_os = "macos")]
actions!(sona, [CloseWindow, MinimizeWindow, Quit, ToggleFullScreen]);

#[cfg(target_os = "windows")]
fn set_window_icon(window: &Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::{
        Win32::{
            Foundation::{HWND, LPARAM, WPARAM},
            System::LibraryLoader::GetModuleHandleW,
            UI::WindowsAndMessaging::{
                GetSystemMetrics, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_SHARED, LoadImageW,
                SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON, SendMessageW, WM_SETICON,
            },
        },
        core::PCWSTR,
    };

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let hwnd = HWND(handle.hwnd.get() as *mut std::ffi::c_void);
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            return;
        };
        let resource = PCWSTR(1usize as *const u16);
        let load = |cx_metric, cy_metric| {
            LoadImageW(
                Some(module.into()),
                resource,
                IMAGE_ICON,
                GetSystemMetrics(cx_metric),
                GetSystemMetrics(cy_metric),
                LR_SHARED,
            )
        };
        if let Ok(big) = load(SM_CXICON, SM_CYICON) {
            SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(ICON_BIG as usize)),
                Some(LPARAM(big.0 as isize)),
            );
        }
        if let Ok(small) = load(SM_CXSMICON, SM_CYSMICON) {
            SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(ICON_SMALL as usize)),
                Some(LPARAM(small.0 as isize)),
            );
        }
    }
}

pub(crate) fn launch() {
    install_panic_hook();

    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    let has = |flag: &str| {
        args.iter()
            .any(|arg| arg.as_os_str() == std::ffi::OsStr::new(flag))
    };

    #[cfg(target_os = "windows")]
    if let Some(index) = args.iter().position(|arg| arg == "--install-check") {
        let Some(path) = args.get(index + 1) else {
            compatibility::emit_console("--install-check requires a report path");
            std::process::exit(2);
        };
        std::process::exit(compatibility::run_installer(PathBuf::from(path)));
    }
    if has("--compat-check") {
        std::process::exit(compatibility::run());
    }
    if has("--version") || has("-V") {
        compatibility::emit_console(&format!(
            "Sona {} ({} build, {} {})\n",
            option_env!("SONA_RELEASE_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")),
            if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            },
            std::env::consts::OS,
            std::env::consts::ARCH,
        ));
        std::process::exit(0);
    }
    if has("--help") || has("-h") {
        let command = if cfg!(target_os = "macos") {
            "sona"
        } else {
            "sona.exe"
        };
        let location = if cfg!(target_os = "macos") {
            "~/Library/Application Support/Sona"
        } else {
            "%LOCALAPPDATA%\\Sona"
        };
        compatibility::emit_console(&format!(
            "Sona music player\n\n\
             Usage: {command} [options] [Listen Together magnet link]\n\n\
             Options:\n\
               --compat-check   Run environment diagnostics and write compat-report.json\n\
               --version, -V    Print the version and exit\n\
               --help, -h       Print this help and exit\n\n\
             Application data is stored in {location}.\n\
             Set SONA_DATA_DIR to override the data directory.\n",
        ));
        std::process::exit(0);
    }

    if let Err(error) = run() {
        report_fatal(&error);
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let launch_room = std::env::args_os()
        .skip(1)
        .find_map(|arg| social::Magnet::parse(arg.to_str()?));
    let data = compatibility::data_dir()?;
    #[cfg(target_os = "windows")]
    let legacy = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .map(|local| local.join("MusicDesk"));
    #[cfg(target_os = "windows")]
    if let Some(legacy) = legacy
        && !data.join("library.json").exists()
        && legacy.join("library.json").exists()
    {
        let _ = std::fs::create_dir_all(&data);
        let _ = std::fs::copy(legacy.join("library.json"), data.join("library.json"));
    }
    std::fs::create_dir_all(&data)?;
    let mut library = Collection::open(data.join("library.json"))?;
    let playback = library.data.playback;
    let featured: Vec<Track> = mixes::featured_tracks()?;
    let starters: Vec<Track> = mixes::starter_tracks()?;
    let mix_discovery = mixes::MixDiscovery::default();
    let today = mixes::current_day();
    let daily_valid = library.data.daily.day == today
        && library
            .data
            .daily
            .mixes
            .iter()
            .all(|mix| !mix.tracks.is_empty())
        && library
            .data
            .daily
            .stations
            .iter()
            .all(|station| !station.is_empty());
    let (mixes, stations) = if daily_valid {
        (
            library.data.daily.mixes.clone(),
            library.data.daily.stations.clone(),
        )
    } else {
        let mixes = mixes::recommend(&library.data, &starters, &featured, &mix_discovery);
        let stations =
            mixes::build_stations(&library.data, &starters, &featured, &mix_discovery, today);
        let stored_mixes = mixes.clone();
        let stored_stations = stations.clone();
        let _ = library.edit(move |lib| {
            lib.daily = library::DailySnapshot {
                day: today,
                mixes: stored_mixes,
                stations: stored_stations,
            }
            .into();
            Ok(())
        });
        (mixes, stations)
    };
    let downloads = downloads::Downloads::new(&data);
    let offline_tracks = downloads.tracks();
    let (ui, events) = async_channel::unbounded();
    let net = network::NetClient::new(stream::USER_AGENT)?;
    network::NetClient::init_shared(&net);
    let playback_log = player::PlaybackLog::default();
    let (player, worker) = player::start(
        ui.clone(),
        #[cfg(test)]
        None,
        net.clone(),
        Some(data.clone()),
        playback_log.clone(),
    );
    if playback.volume != 1. {
        let _ = player.send(Message::Volume(playback.volume.clamp(0., 1.)));
    }
    if !playback.loudness_normalization
        || playback.loudness_target_lufs != -14.0
        || playback.loudness_boost
    {
        let _ = player.send(Message::Loudness {
            enabled: playback.loudness_normalization,
            target_lufs: playback.loudness_target_lufs,
            boost_quiet: playback.loudness_boost,
        });
    }
    let _ = player.send(Message::SongBlend(playback.song_blend_seconds));
    if playback.equalizer.enabled {
        let _ = player.send(Message::Equalizer(playback.equalizer));
    }
    let finish = player.clone();
    let (search, requests) = async_channel::bounded::<Option<(u64, SearchRequest)>>(1);
    let catalog = Catalog::new(net);
    let warm_catalog = catalog.clone();
    thread::spawn(move || warm_catalog.warm_up());
    for _ in 0..2 {
        let catalog = catalog.clone();
        let requests = requests.clone();
        let updates = ui.clone();
        thread::spawn(move || {
            while let Ok(job) = requests.recv_blocking() {
                if let Some((id, query)) = job
                    && updates
                        .send_blocking(Event::Search(id, catalog.search(query)))
                        .is_err()
                {
                    break;
                }
            }
        });
    }
    let ui_events_tx = ui.clone();
    let app_catalog = catalog.clone();
    let (preload_tx, preload_rx) = async_channel::bounded::<PreloadJob>(64);
    for _ in 0..2 {
        let catalog = catalog.clone();
        let preload_rx = preload_rx.clone();
        let updates = ui.clone();
        thread::spawn(move || {
            while let Ok(job) = preload_rx.recv_blocking() {
                match job {
                    PreloadJob::Artist {
                        key,
                        name,
                        browse_id,
                    } => {
                        let result = catalog.fetch_artist(&name, browse_id.as_deref());
                        if updates.send_blocking(Event::Artist(key, result)).is_err() {
                            break;
                        }
                    }
                    PreloadJob::Album {
                        key,
                        claimed,
                        browse_id,
                        artist,
                        title,
                        cover,
                    } => {
                        if claimed.swap(true, Ordering::Relaxed) {
                            continue;
                        }
                        let result = catalog.fetch_album(&browse_id, &artist, &title, &cover);
                        if updates.send_blocking(Event::Album(key, result)).is_err() {
                            break;
                        }
                    }
                }
            }
        });
    }
    let profile_playback = playback_log.clone();
    Application::new()
        .with_assets(artwork::EmbeddedAssets)
        .run(move |cx: &mut App| {
            #[cfg(target_os = "macos")]
            {
                cx.on_action(|_: &Quit, cx| cx.quit());
                cx.on_action(|_: &CloseWindow, cx| cx.quit());
                cx.on_action(|_: &MinimizeWindow, cx| {
                    if let Some(window) = cx.active_window() {
                        let _ = window.update(cx, |_, window, _| window.minimize_window());
                    }
                });
                cx.on_action(|_: &ToggleFullScreen, cx| {
                    if let Some(window) = cx.active_window() {
                        let _ = window.update(cx, |_, window, _| window.toggle_fullscreen());
                    }
                });
                cx.bind_keys([
                    KeyBinding::new("cmd-q", Quit, None),
                    KeyBinding::new("cmd-w", CloseWindow, None),
                    KeyBinding::new("cmd-m", MinimizeWindow, None),
                    KeyBinding::new("ctrl-cmd-f", ToggleFullScreen, None),
                ]);
                cx.set_menus(vec![
                    Menu {
                        name: "Sona".into(),
                        items: vec![MenuItem::action("Quit Sona", Quit)],
                    },
                    Menu {
                        name: "File".into(),
                        items: vec![MenuItem::action("Close Window", CloseWindow)],
                    },
                    Menu {
                        name: "Window".into(),
                        items: vec![
                            MenuItem::action("Minimize", MinimizeWindow),
                            MenuItem::action("Toggle Full Screen", ToggleFullScreen),
                        ],
                    },
                ]);
            }
            let ui_font = library.data.ui_font;
            if let Err(error) = fonts::load(cx.text_system(), ui_font) {
                eprintln!("Failed to load bundled fonts: {error}");
            }
            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let screen = cx.primary_display().map(|display| display.bounds().size);
            let window_size = screen.map_or(size(px(1405.), px(690.)), |screen| {
                size(
                    px(1672. * UI_SCALE).min(screen.width - px(40.)),
                    px(822. * UI_SCALE).min(screen.height - px(90.)),
                )
            });
            let bounds = Bounds::centered(None, window_size, cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(720.), px(490.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Sona".into()),
                    appears_transparent: true,
                    #[cfg(target_os = "macos")]
                    traffic_light_position: Some(point(px(13.), px(19.))),
                    ..Default::default()
                }),
                ..Default::default()
            };
            cx.open_window(options, move |window, app| {
                #[cfg(target_os = "windows")]
                set_window_icon(window);
                let desk = app.new(|cx| {
                    window.set_rem_size(px(15.));
                    let focus = cx.focus_handle();
                    focus.focus(window);
                    cx.on_focus_lost(window, |desk: &mut Desk, window, _| {
                        desk.focus.focus(window);
                    })
                    .detach();
                    cx.spawn_in(window, async move |view, cx| {
                        while let Ok(event) = events.recv().await {
                            if view
                                .update_in(cx, |desk: &mut Desk, window, cx| {
                                    match event {
                                        Event::Player(state) => {
                                            let paused =
                                                desk.state.playing && state.status == "Paused";
                                            if desk.state.track.as_ref().map(|t| &t.id)
                                                != state.track.as_ref().map(|t| &t.id)
                                            {
                                                if matches!(desk.drag, Some(Drag::Seek)) {
                                                    desk.drag = None;
                                                    desk.drag_seek = None;
                                                }
                                                desk.seek_preview = None;
                                            }
                                            if let Some(track) = state.track.clone() {
                                                if state.playing {
                                                    desk.record_recent(track.clone());
                                                }
                                                if !track.artist.is_empty() {
                                                    let bid = (!track.artist_id.is_empty())
                                                        .then(|| track.artist_id.clone());
                                                    desk.preload_artist(
                                                        track.artist.clone(),
                                                        bid,
                                                        None,
                                                    );
                                                }
                                            }
                                            desk.state = state;
                                            desk.updated = desk.state.sampled_at;
                                            desk.update_dj_song();
                                            if paused {
                                                desk.remember_position();
                                            }
                                            desk.sync_discord(cx);
                                            desk.publish_social();
                                        }
                                        Event::Ended => desk.next(true),
                                        Event::Listen(track) => desk.record_listen(track),
                                        Event::ListeningTime => {
                                            match profile_playback.save(&mut desk.library) {
                                                Ok(true) => desk.listener_view.invalidate(),
                                                Ok(false) => return,
                                                Err(error) => {
                                                    eprintln!(
                                                        "Could not save listening time: {error:#}"
                                                    );
                                                    return;
                                                }
                                            }
                                        }
                                        Event::Blended(old, next) => {
                                            desk.on_song_blended(old, next)
                                        }
                                        Event::Search(id, result) if id == desk.request => {
                                            desk.apply_search_results(result)
                                        }
                                        Event::Artist(key, result) => {
                                            desk.apply_artist_profile(key, result);
                                            gpui::App::notify(cx, desk.panes.transport_id());
                                        }
                                        Event::Album(key, result) => {
                                            desk.apply_album_details(key, result, window, cx)
                                        }
                                        Event::Lyrics(request, source, result) => {
                                            desk.lyrics.receive(request, source, result);
                                            desk.sync_discord(cx);
                                        }
                                        Event::Discord(status) => desk.discord_status = status,
                                        Event::Social(generation, event) => {
                                            desk.receive_social(generation, event, cx);
                                        }
                                        Event::Tempo(id, bpm) => {
                                            if !desk.library.data.taste.tempos.contains_key(&id) {
                                                let saved_id = id.clone();
                                                desk.edit(move |library| {
                                                    library
                                                        .taste
                                                        .tempos
                                                        .entry(saved_id)
                                                        .or_insert(bpm);
                                                    Ok(())
                                                });
                                            }
                                            if desk.shuffle == ShuffleMode::Endless {
                                                desk.refresh_endless_queue(None);
                                                desk.sync_preload();
                                            }
                                        }
                                        Event::MixRadio(seed, Ok(tracks)) => {
                                            let cached: Vec<Track> =
                                                tracks.iter().take(24).cloned().collect();
                                            desk.mix_discovery.radio.insert(seed.clone(), tracks);
                                            desk.edit(move |library| {
                                                library.taste.radio_cache.insert(seed, cached);
                                                while library.taste.radio_cache.len() > 18 {
                                                    if let Some(oldest) = library
                                                        .taste
                                                        .radio_cache
                                                        .keys()
                                                        .next()
                                                        .cloned()
                                                    {
                                                        library.taste.radio_cache.remove(&oldest);
                                                    } else {
                                                        break;
                                                    }
                                                }
                                                Ok(())
                                            });
                                            if desk.shuffle == ShuffleMode::Endless {
                                                desk.refresh_endless_queue(None);
                                                desk.sync_preload();
                                            }
                                        }
                                        Event::Audience(seed, result) => {
                                            desk.mix_discovery.audience_requests.remove(&seed);
                                            if let Ok(matches) = result {
                                                desk.listener_view.invalidate();
                                                desk.edit(move |lib| {
                                                    matches.save(seed, &mut lib.taste);
                                                    Ok(())
                                                });
                                                if desk.shuffle == ShuffleMode::Endless {
                                                    desk.refresh_endless_queue(None);
                                                    desk.sync_preload();
                                                }
                                            }
                                        }
                                        Event::MixRadio(seed, Err(_)) => {
                                            desk.mix_discovery.requested.remove(&seed);
                                        }
                                        Event::MixGenres(artist, result) => {
                                            desk.mix_discovery.genre_requests.remove(&artist);
                                            if let Ok(genres) = result {
                                                let needs_recording_lookup = genres.is_empty();
                                                desk.listener_view.invalidate();
                                                desk.edit(|library| {
                                                    library
                                                        .taste
                                                        .genres
                                                        .entry(artist)
                                                        .or_insert(genres);
                                                    Ok(())
                                                });
                                                if needs_recording_lookup
                                                    && desk.page == Page::Profile
                                                {
                                                    desk.backfill_listener_genres();
                                                }
                                                if desk.shuffle == ShuffleMode::Endless {
                                                    desk.refresh_endless_queue(None);
                                                    desk.sync_preload();
                                                }
                                            }
                                        }
                                        Event::ListenerGenre(id, result) => {
                                            desk.receive_listener_genre(id, result)
                                        }
                                        Event::Download(track, result) => {
                                            desk.download_finished(track, result, cx)
                                        }
                                        Event::AppUpdate(event) => desk.receive_update(event, cx),
                                        Event::PlaybackFailed(message) => {
                                            desk.show_action_notice(message.clone(), cx);
                                            desk.add_notification_as(
                                                NotificationKind::Playback,
                                                message,
                                            );
                                            desk.social_playback_failed();
                                        }
                                        _ => {}
                                    }
                                    cx.notify();
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                    })
                    .detach();
                    let daily_day = library.data.daily.day;
                    let liked_ids = library.data.liked.iter().map(|t| t.id.clone()).collect();
                    let panes = ui::DeskPanes::new(cx);
                    let playback_clock = cx.new(|_| ());
                    let mut desk = Desk {
                        focus,
                        search_focus: cx.focus_handle().tab_index(0).tab_stop(true),
                        page: Page::Home,
                        history: vec![],
                        forward: vec![],
                        search_input: Input::default(),
                        playlist_input: Input::default(),
                        listener_name: None,
                        listener_view: ui::ListenerView::default(),
                        theme_preset_name: Input::default(),
                        theme_preset_arrival: None,
                        theme_reorder: Default::default(),
                        theme_edit: None,
                        theme_picker_motion: Default::default(),
                        theme_row_motion: Default::default(),
                        theme_motion: Default::default(),
                        #[cfg(target_os = "windows")]
                        window_border_color: None,
                        editing_search: false,
                        dialog: None,
                        dialog_keys: ui::DialogKeys::new(cx),
                        featured,
                        starters,
                        mixes,
                        transition_mix: Vec::new(),
                        daily_day,
                        mix_discovery,
                        audience_jobs: mixes::audience::worker(
                            app_catalog.clone(),
                            ui_events_tx.clone(),
                            Event::Audience,
                        ),
                        mix_jobs: mixes::workers(app_catalog.clone(), ui_events_tx.clone()),
                        stations,
                        downloads,
                        offline_tracks,
                        pending_downloads: vec![],
                        download_motion: Default::default(),
                        notifications: VecDeque::new(),
                        next_notification_id: 0,
                        notifications_unread: false,
                        notification_motion: Default::default(),
                        app_update: Default::default(),
                        share_media: None,
                        last_listened: None,
                        search_results: Default::default(),
                        library,
                        library_index: Default::default(),
                        liked_ids,
                        artists: HashMap::new(),
                        album_lookup: HashMap::new(),
                        albums: HashMap::new(),
                        catalog: app_catalog.clone(),
                        events_tx: ui_events_tx.clone(),
                        preload_tx: preload_tx.clone(),
                        queue: Default::default(),
                        upcoming: Default::default(),
                        queue_motion: Default::default(),
                        playback_cycle: vec![],
                        played: vec![],
                        context: Page::Home,
                        shuffle: playback.shuffle,
                        repeat: playback.repeat,
                        session_taste: mixes::SessionTaste::default(),
                        volume: playback.volume.clamp(0., 1.),
                        audible_volume: playback.audible_volume.clamp(0.01, 1.),
                        search,
                        search_query: String::new(),
                        search_debounce: None,
                        search_pending: false,
                        search_failed: false,
                        search_selection: None,
                        search_scroll: ScrollHandle::new(),
                        search_bounds: Cell::new(None),
                        search_motion: Default::default(),
                        search_results_at: None,
                        search_pending_since: None,
                        progress_display: None,
                        mini_lyrics_motion: Default::default(),
                        volume_motion: None,
                        seek_hover_motion: Default::default(),
                        dialog_motion: None,
                        theater_settings_motion: Default::default(),
                        theater_versions_motion: Default::default(),
                        request: 0,
                        notice: String::new(),
                        feedback: String::new(),
                        action_notice: None,
                        player,
                        state: State::default(),
                        updated: Instant::now(),
                        panes,
                        loaded_ui_fonts: vec![ui_font],
                        loaded_font_previews: false,
                        playback_clock,
                        lyric_tick: None,
                        transport_tick: None,
                        covers: Default::default(),
                        scroll: ScrollHandle::new(),
                        main_wheel: None,
                        track_rows_top: [None; 2],
                        seek_bar: Cell::new(None),
                        vol_bar: Cell::new(None),
                        seek_focus: cx.focus_handle().tab_index(0).tab_stop(true),
                        volume_focus: cx.focus_handle().tab_index(0).tab_stop(true),
                        drag: None,
                        settings_slider_drag: None,
                        drag_seek: None,
                        seek_preview: None,
                        sidebar_drag_width: None,
                        sidebar_motion: None,
                        sidebar_customizing: false,
                        sidebar_scroll: Default::default(),
                        sidebar_reorder: Default::default(),
                        sidebar_settings_reorder: Default::default(),
                        home_motion: ui::HomeMotion::default(),
                        navigation_motion: Default::default(),
                        settings_tab_changed: None,
                        lyrics: lyrics::Loader::new(
                            app_catalog.clone(),
                            ui_events_tx.clone(),
                            Event::Lyrics,
                        ),
                        discord: None,
                        discord_status: Default::default(),
                        discord_lyric_tick: None,
                        social: Default::default(),
                        listening_invite_motion: Default::default(),
                        session_panel_motion: Default::default(),
                        theater: Default::default(),
                        settings_section: SettingsSection::Audio,
                        last_preload: None,
                        last_warm: None,
                        hover_warm: None,
                    };
                    desk.warm_recent_albums();
                    desk.warm_mix_seeds();
                    desk.start_update_checks(cx);
                    desk.start_social(cx);
                    if let Some(magnet) = launch_room {
                        desk.preview_magnet(magnet);
                    }
                    desk
                });
                let weak = desk.downgrade();
                window.on_window_should_close(app, move |_, cx| {
                    let _ = weak.update(cx, |desk, _| desk.remember_position());
                    true
                });
                #[cfg(target_os = "macos")]
                {
                    // AppKit terminates the process after this callback. Flush the
                    // final listening span while the library writer is still alive.
                    let weak = desk.downgrade();
                    let mut worker = Some(worker);
                    app.on_app_quit(move |cx| {
                        let _ = finish.send(Message::Quit);
                        if let Some(worker) = worker.take() {
                            let _ = worker.join();
                        }
                        let result = weak
                            .update(cx, |desk, _| {
                                desk.remember_position();
                                playback_log.save(&mut desk.library)
                            })
                            .unwrap_or_else(|_| {
                                if playback_log.has_pending() {
                                    playback_log
                                        .save(&mut Collection::open(data.join("library.json"))?)
                                } else {
                                    Ok(false)
                                }
                            });
                        if let Err(error) = result {
                            compatibility::append_log(&format!(
                                "Saving playback during quit: {error:#}"
                            ));
                        }
                        std::future::ready(())
                    })
                    .detach();
                }
                desk
            })
            .expect("open Sona");
            cx.activate(true);
        });
    #[cfg(target_os = "windows")]
    {
        let _ = finish.send(Message::Quit);
        let _ = worker.join();
        if playback_log.has_pending() {
            let mut library = Collection::open(data.join("library.json"))?;
            playback_log.save(&mut library)?;
        }
    }
    Ok(())
}

fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let thread = thread.name().unwrap_or("unnamed");
        let message = format!("panic on thread {thread}: {info}");
        compatibility::append_log(&message);
        if std::env::var_os("SONA_NO_DIALOG").is_none() {
            let log = compatibility::log_path()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "the application data directory".into());
            show_error_dialog(&format!(
                "Sona encountered an unexpected error.\n\n{info}\n\nA log was written to:\n{log}"
            ));
        }
        default_hook(info);
    }));
}

fn report_fatal(error: &anyhow::Error) {
    let message = format!("fatal: {error:#}");
    compatibility::append_log(&message);
    if std::env::var_os("SONA_NO_DIALOG").is_none() {
        let log = compatibility::log_path()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "the application data directory".into());
        show_error_dialog(&format!(
            "Sona could not start.\n\n{error:#}\n\nA log was written to:\n{log}"
        ));
    }
}

#[cfg(target_os = "windows")]
fn show_error_dialog(message: &str) {
    use windows::{
        Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW},
        core::{HSTRING, w},
    };
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(message),
            w!("Sona"),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(target_os = "macos")]
fn show_error_dialog(message: &str) {
    unsafe extern "C" {
        fn sona_show_error(text: *const std::ffi::c_char);
    }
    if let Ok(text) = std::ffi::CString::new(message) {
        unsafe { sona_show_error(text.as_ptr()) };
    }
}
