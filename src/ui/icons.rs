pub(super) fn device_icon(platform: crate::device_sync::DevicePlatform) -> &'static str {
    use crate::device_sync::DevicePlatform;
    match platform {
        DevicePlatform::Android | DevicePlatform::Ios => "icons/phone.svg",
        DevicePlatform::Windows | DevicePlatform::Computer => "icons/monitor.svg",
        DevicePlatform::Mac => "icons/laptop.svg",
    }
}

pub fn svg_bytes(path: &str) -> Option<&'static [u8]> {
    let svg: &[u8] = match path {
        "icons/home-outline.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M3 10.2a2 2 0 0 1 .76-1.57l7-5.5a2 2 0 0 1 2.48 0l7 5.5A2 2 0 0 1 21 10.2V19a2 2 0 0 1-2 2h-4a1 1 0 0 1-1-1v-4.5a2 2 0 0 0-4 0V20a1 1 0 0 1-1 1H5a2 2 0 0 1-2-2v-8.8Z"/></svg>"##,
        "icons/home-filled.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#fff"><path d="M10.76 3.13a2 2 0 0 1 2.48 0l7 5.5A2 2 0 0 1 21 10.2V19a2 2 0 0 1-2 2h-4a1 1 0 0 1-1-1v-4.5a2 2 0 0 0-4 0V20a1 1 0 0 1-1 1H5a2 2 0 0 1-2-2v-8.8a2 2 0 0 1 .76-1.57l7-5.5Z"/></svg>"##,
        "icons/search.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.95" stroke-linecap="round" stroke-linejoin="round"><circle cx="10.8" cy="10.8" r="6.8"/><path d="m20.5 20.5-4.7-4.7"/></svg>"##,
        "icons/library.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><circle cx="12" cy="12" r="2.6"/><path d="M12 6.5a5.5 5.5 0 0 1 5.5 5.5"/></svg>"##,
        "icons/queue.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 6.5h17"/><path d="M3.5 12h17"/><path d="M3.5 17.5H12"/><path d="m16.2 15 4.6 2.5-4.6 2.5v-5Z" fill="#fff"/></svg>"##,
        "icons/grip.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#fff"><circle cx="9" cy="6" r="1.5"/><circle cx="15" cy="6" r="1.5"/><circle cx="9" cy="12" r="1.5"/><circle cx="15" cy="12" r="1.5"/><circle cx="9" cy="18" r="1.5"/><circle cx="15" cy="18" r="1.5"/></svg>"##,
        "icons/play.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#fff"><path d="M7.6 5.14v13.72a1.1 1.1 0 0 0 1.68.93l10.6-6.86a1.1 1.1 0 0 0 0-1.86L9.28 4.21a1.1 1.1 0 0 0-1.68.93Z"/></svg>"##,
        "icons/pause.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#fff"><rect x="6.5" y="4.5" width="3.8" height="15" rx="1.4"/><rect x="13.7" y="4.5" width="3.8" height="15" rx="1.4"/></svg>"##,
        "icons/prev.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#fff"><rect x="4.8" y="5.2" width="2.4" height="13.6" rx="1.2"/><path d="M18.6 5.65a1 1 0 0 0-1.57-.82l-8.4 5.95a1.5 1.5 0 0 0 0 2.44l8.4 5.95a1 1 0 0 0 1.57-.82V5.65Z"/></svg>"##,
        "icons/next.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#fff"><path d="M5.4 5.65a1 1 0 0 1 1.57-.82l8.4 5.95a1.5 1.5 0 0 1 0 2.44l-8.4 5.95a1 1 0 0 1-1.57-.82V5.65Z"/><rect x="16.8" y="5.2" width="2.4" height="13.6" rx="1.2"/></svg>"##,
        "icons/shuffle.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M2.5 17.8h1.8c1.3 0 2.5-.6 3.3-1.7l5.8-8.2c.8-1.1 2-1.7 3.3-1.7H21"/><path d="m18 3.2 3 3-3 3"/><path d="M2.5 6.2h1.8c1.3 0 2.5.6 3.3 1.7l1.3 1.8"/><path d="m18 14.8 3 3-3 3"/><path d="M11.6 13.7l1.8 2.4c.8 1.1 2 1.7 3.3 1.7H21"/></svg>"##,
        "icons/infinity.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.9" stroke-linecap="round"><path d="M12 12c-2.6-3.4-4.1-4.5-5.8-4.5A4.2 4.2 0 0 0 2 12c0 2.5 1.8 4.5 4.2 4.5 1.7 0 3.2-1.1 5.8-4.5s4.1-4.5 5.8-4.5A4.2 4.2 0 0 1 22 12c0 2.5-1.8 4.5-4.2 4.5-1.7 0-3.2-1.1-5.8-4.5Z"/></svg>"##,
        "icons/repeat.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="m17 2.5 3.5 3.5L17 9.5"/><path d="M3.5 11.2V10A4 4 0 0 1 7.5 6h13"/><path d="m7 21.5-3.5-3.5L7 14.5"/><path d="M20.5 12.8V14a4 4 0 0 1-4 4h-13"/></svg>"##,
        "icons/heart-outline.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M19.5 12.57 12 20l-7.5-7.43A5 5 0 1 1 12 6.01a5 5 0 1 1 7.5 6.56Z"/></svg>"##,
        "icons/heart-filled.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#fff"><path d="M19.9 12.97 12.7 20.1a1 1 0 0 1-1.4 0l-7.2-7.13A5.45 5.45 0 0 1 12 5.42a5.45 5.45 0 0 1 7.9 7.55Z"/></svg>"##,
        "icons/plus.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.95" stroke-linecap="round"><path d="M12 5v14"/><path d="M5 12h14"/></svg>"##,
        "icons/check.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><path d="m4.8 12.6 4.7 4.7L19.5 7"/></svg>"##,
        "icons/help.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="2" stroke-linecap="round"><circle cx="12" cy="12" r="10.6" opacity=".68"/><path d="M8.6 8.6a3.4 3.4 0 1 1 5.2 2.9c-1.2.7-1.8 1.3-1.8 2.8"/><circle cx="12" cy="17.7" r="1.1" fill="#fff" stroke="none"/></svg>"##,
        "icons/dots.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#fff"><circle cx="5.5" cy="12" r="1.8"/><circle cx="12" cy="12" r="1.8"/><circle cx="18.5" cy="12" r="1.8"/></svg>"##,
        "icons/copy.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><rect x="8" y="8" width="12" height="12" rx="2"/><path d="M16 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h2"/></svg>"##,
        "icons/clipboard.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><rect x="8" y="3" width="8" height="4" rx="1.3"/><path d="M16 5h2a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2h2m0 7h8m-8 4h6"/></svg>"##,
        "icons/link.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="m10 13.9 4-3.8m-6.1 1.8-2.7 2.7a3.1 3.1 0 0 0 4.4 4.4l2.7-2.7m-.6-8.6 2.7-2.7a3.1 3.1 0 0 1 4.4 4.4l-2.7 2.7"/></svg>"##,
        "icons/qr-code.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><rect x="3.5" y="3.5" width="6.5" height="6.5" rx="1.2"/><rect x="14" y="3.5" width="6.5" height="6.5" rx="1.2"/><rect x="3.5" y="14" width="6.5" height="6.5" rx="1.2"/><path d="M14 14h2.5v2.5H14z"/><path d="M18 14h2.5"/><path d="M14 20.5h3"/><path d="M20.5 17v3.5h-2"/></svg>"##,
        "icons/back.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m15 5.5-6.5 6.5L15 18.5"/></svg>"##,
        "icons/forward.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m9 5.5 6.5 6.5L9 18.5"/></svg>"##,
        "icons/chevron-up.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m5.5 15 6.5-6.5 6.5 6.5"/></svg>"##,
        "icons/chevron-down.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m5.5 9 6.5 6.5L18.5 9"/></svg>"##,
        "icons/speaker-on.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M11 5.4a.75.75 0 0 0-1.24-.57L5.8 8.3H3.5A1.5 1.5 0 0 0 2 9.8v4.4a1.5 1.5 0 0 0 1.5 1.5h2.3l3.96 3.47A.75.75 0 0 0 11 18.6V5.4Z"/><path d="M15.2 8.7a4.7 4.7 0 0 1 0 6.6"/><path d="M18.2 5.9a8.6 8.6 0 0 1 0 12.2"/></svg>"##,
        "icons/speaker-muted.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M11 5.4a.75.75 0 0 0-1.24-.57L5.8 8.3H3.5A1.5 1.5 0 0 0 2 9.8v4.4a1.5 1.5 0 0 0 1.5 1.5h2.3l3.96 3.47A.75.75 0 0 0 11 18.6V5.4Z"/><path d="m21.2 9.4-5.2 5.2"/><path d="m16 9.4 5.2 5.2"/></svg>"##,
        "icons/clock.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M12 7v5l3.3 2"/></svg>"##,
        "icons/note.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M9 17.5V6.2a1 1 0 0 1 .76-.97l8-1.9A1 1 0 0 1 19 4.3V15.5"/><circle cx="6.8" cy="17.5" r="2.4"/><circle cx="16.6" cy="15.5" r="2.4"/></svg>"##,
        "icons/close.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="2" stroke-linecap="round"><path d="M6.5 6.5 17.5 17.5"/><path d="M17.5 6.5 6.5 17.5"/></svg>"##,
        "icons/trash.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M4.5 7h15"/><path d="M9.5 7V4.8a1 1 0 0 1 1-1h3a1 1 0 0 1 1 1V7"/><path d="M6.8 7 7.8 18.6a1.5 1.5 0 0 0 1.5 1.4h5.4a1.5 1.5 0 0 0 1.5-1.4L17.2 7"/></svg>"##,
        "icons/edit.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M16.8 4.6a2 2 0 0 1 2.8 2.8L8.4 18.6 4 19.8l1.2-4.4L16.8 4.6Z"/></svg>"##,
        "icons/grid.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><rect x="3.5" y="3.5" width="7" height="7" rx="1.6"/><rect x="13.5" y="3.5" width="7" height="7" rx="1.6"/><rect x="3.5" y="13.5" width="7" height="7" rx="1.6"/><rect x="13.5" y="13.5" width="7" height="7" rx="1.6"/></svg>"##,
        "icons/radio.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="2" fill="#fff"/><path d="M8.5 8.5a5 5 0 0 0 0 7"/><path d="M15.5 8.5a5 5 0 0 1 0 7"/><path d="M5.6 5.6a9 9 0 0 0 0 12.8"/><path d="M18.4 5.6a9 9 0 0 1 0 12.8"/></svg>"##,
        "icons/person.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="7.5" r="4"/><path d="M4.5 20.5a7.5 7.5 0 0 1 15 0"/></svg>"##,
        "icons/download.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3.5v11.5"/><path d="m7.2 10.5 4.8 4.8 4.8-4.8"/><path d="M4 17v2a1.5 1.5 0 0 0 1.5 1.5h13A1.5 1.5 0 0 0 20 19v-2"/></svg>"##,
        "icons/bell.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M6.2 9.5a5.8 5.8 0 0 1 11.6 0c0 5.3 2 6.8 2 6.8H4.2s2-1.5 2-6.8Z"/><path d="M10.2 19.5a2 2 0 0 0 3.6 0"/></svg>"##,
        "icons/settings.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2Z"/><circle cx="12" cy="12" r="3"/></svg>"##,
        "icons/lyrics.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="2" stroke-linecap="round"><path d="M4 9.5v5"/><path d="M8 6.5v11"/><path d="M12 4v16"/><path d="M16 7v10"/><path d="M20 9.5v5"/></svg>"##,
        "icons/sidebar.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4.5" width="18" height="15" rx="2.5"/><path d="M9 4.5v15"/></svg>"##,
        "icons/phone.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.9" stroke-linecap="round"><rect x="6.5" y="2.5" width="11" height="19" rx="2.5"/><path d="M11 18.5h2"/></svg>"##,
        "icons/monitor.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.9" stroke-linecap="round"><rect x="2.5" y="3.5" width="19" height="13" rx="2"/><path d="M12 16.5v4m-4 0h8"/></svg>"##,
        "icons/laptop.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M4.5 16V6.5a2 2 0 0 1 2-2h11a2 2 0 0 1 2 2V16M2.5 16h19v1.5a2 2 0 0 1-2 2h-15a2 2 0 0 1-2-2Z"/></svg>"##,
        "icons/minimize.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.9" stroke-linecap="round"><path d="M5 12h14"/></svg>"##,
        "icons/maximize.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><rect x="5.5" y="5.5" width="13" height="13" rx="1.8"/></svg>"##,
        "icons/restore.svg" => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><rect x="4.5" y="8" width="11.5" height="11.5" rx="1.5"/><path d="M8 8V6a1.5 1.5 0 0 1 1.5-1.5h8.5A1.5 1.5 0 0 1 19.5 6v8.5A1.5 1.5 0 0 1 18 16h-2"/></svg>"##,
        _ => return None,
    };
    Some(svg)
}

#[cfg(test)]
mod tests {
    use super::svg_bytes;

    #[test]
    fn all_icons_are_valid_svg_markup() {
        let paths = [
            "icons/home-outline.svg",
            "icons/home-filled.svg",
            "icons/search.svg",
            "icons/library.svg",
            "icons/queue.svg",
            "icons/play.svg",
            "icons/pause.svg",
            "icons/prev.svg",
            "icons/next.svg",
            "icons/shuffle.svg",
            "icons/repeat.svg",
            "icons/heart-outline.svg",
            "icons/heart-filled.svg",
            "icons/plus.svg",
            "icons/check.svg",
            "icons/help.svg",
            "icons/dots.svg",
            "icons/copy.svg",
            "icons/clipboard.svg",
            "icons/link.svg",
            "icons/qr-code.svg",
            "icons/back.svg",
            "icons/forward.svg",
            "icons/chevron-up.svg",
            "icons/chevron-down.svg",
            "icons/speaker-on.svg",
            "icons/speaker-muted.svg",
            "icons/clock.svg",
            "icons/note.svg",
            "icons/close.svg",
            "icons/trash.svg",
            "icons/edit.svg",
            "icons/grid.svg",
            "icons/radio.svg",
            "icons/person.svg",
            "icons/download.svg",
            "icons/bell.svg",
            "icons/settings.svg",
            "icons/lyrics.svg",
            "icons/sidebar.svg",
            "icons/phone.svg",
            "icons/monitor.svg",
            "icons/laptop.svg",
            "icons/minimize.svg",
            "icons/maximize.svg",
            "icons/restore.svg",
        ];
        for path in paths {
            let bytes = svg_bytes(path).expect(path);
            let text = std::str::from_utf8(bytes).expect(path);
            assert!(text.starts_with("<svg "), "{path}");
            assert!(text.ends_with("</svg>"), "{path}");
            assert!(text.contains(r##"viewBox="0 0 24 24""##), "{path}");
        }
    }
}
