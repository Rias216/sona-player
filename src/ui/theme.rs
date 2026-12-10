pub(super) use super::palette::mix_color;
use super::palette::{Palette, SONA};
use crate::library::{CustomTheme, Theme};
use gpui::{Bounds, IntoElement, Pixels, RenderImage, Styled, Window, canvas, px, size};
#[cfg(target_os = "windows")]
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    sync::Arc,
    time::Instant,
};
#[cfg(target_os = "windows")]
use windows::Win32::{
    Foundation::{COLORREF, HWND},
    Graphics::Dwm::{DWMWA_BORDER_COLOR, DwmSetWindowAttribute},
};

thread_local! {
    // The player and its popovers share one UI window and one theme preference.
    static PALETTE: Cell<Palette> = const { Cell::new(SONA) };
}

pub(crate) struct ThemeMotion {
    selection: Option<(Theme, CustomTheme, Option<u32>)>,
    shown: Palette,
    target: Palette,
    previous_theme: Theme,
    transition: Option<(Palette, Instant)>,
}

impl Default for ThemeMotion {
    fn default() -> Self {
        Self {
            selection: None,
            shown: SONA,
            target: SONA,
            previous_theme: Theme::Sona,
            transition: None,
        }
    }
}

impl ThemeMotion {
    pub(super) fn display(
        &mut self,
        theme: Theme,
        custom: CustomTheme,
        dark_accent: Option<u32>,
        immediate: bool,
        window: &Window,
    ) -> bool {
        let selection = Some((theme, custom, dark_accent));
        let now = Instant::now();
        if self.selection != selection {
            if let Some((former, _, _)) = self.selection
                && former != theme
            {
                self.previous_theme = former;
            }
            self.target = theme.palette(custom, dark_accent);
            self.transition = (self.selection.is_some() && self.shown != self.target)
                .then_some((self.shown, now));
            self.selection = selection;
        }
        let sync_colors = immediate || self.transition.is_some();
        if immediate {
            self.transition = None;
        }
        self.shown = self.target;
        if let Some((from, started)) = self.transition {
            let t = now.duration_since(started).as_secs_f32() / 0.18;
            if t < 1. {
                self.shown = from.blend(self.target, super::motion::ease_out(t));
                window.request_animation_frame();
            } else {
                self.transition = None;
            }
        }
        PALETTE.set(self.shown);
        sync_colors
    }

    pub(super) fn previous_theme(&self) -> Theme {
        self.previous_theme
    }
}

pub(super) fn palette() -> Palette {
    PALETTE.get()
}

#[cfg(target_os = "windows")]
pub(super) fn sync_window_border(window: &Window, last_color: &mut Option<u32>) {
    let palette = palette();
    let tint = if window.is_window_active() {
        0.24
    } else {
        0.12
    };
    let color = mix_color(palette.chrome, palette.accent, tint);
    if *last_color == Some(color) {
        return;
    }
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    *last_color = Some(color);

    // COLORREF stores red in the lowest byte.
    let color = COLORREF(color.swap_bytes() >> 8);
    let hwnd = HWND(handle.hwnd.get() as *mut std::ffi::c_void);
    // Windows versions without custom border colors keep their system frame.
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            std::ptr::from_ref(&color).cast(),
            std::mem::size_of_val(&color) as u32,
        )
    };
}

pub(super) fn accent_rgba(alpha: u8) -> u32 {
    (palette().accent << 8) | u32::from(alpha)
}

struct SwatchSprite {
    colors: [u32; 2],
    diameter: u32,
    image: Arc<RenderImage>,
}

thread_local! {
    static SWATCH_SPRITES: RefCell<VecDeque<SwatchSprite>> = const { RefCell::new(VecDeque::new()) };
}

pub(super) fn swatch(accent: u32, background: u32, diameter: Pixels) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            if !bounds.intersects(&window.content_mask().bounds) {
                return;
            }
            let scale = window.scale_factor();
            let diameter = (f32::from(bounds.size.width) * scale).round().max(1.) as u32;
            let image = swatch_sprite([accent, background], diameter, window);
            let side = px(image.size(0).width.0 as f32 / scale);
            let bounds = Bounds::centered_at(bounds.center(), size(side, side));
            let _ = window.paint_image(bounds, Default::default(), image, 0, false);
        },
    )
    .size(diameter)
    .flex_shrink_0()
}

fn swatch_sprite(colors: [u32; 2], diameter: u32, window: &mut Window) -> Arc<RenderImage> {
    const CACHE_LIMIT: usize = 128;
    SWATCH_SPRITES.with_borrow_mut(|cache| {
        let cached = cache
            .iter()
            .position(|sprite| sprite.colors == colors && sprite.diameter == diameter)
            .and_then(|index| cache.remove(index));
        let sprite = cached.unwrap_or_else(|| {
            let radius = diameter as f32 * 0.5;
            let side = diameter + 2;
            let center = side as f32 * 0.5;
            let pixels = image::RgbaImage::from_fn(side, side, |x, y| {
                image::Rgba(swatch_pixel(
                    colors,
                    radius,
                    x as f32 + 0.5 - center,
                    y as f32 + 0.5 - center,
                ))
            });
            SwatchSprite {
                colors,
                diameter,
                image: Arc::new(RenderImage::new([image::Frame::new(pixels)])),
            }
        });
        let image = sprite.image.clone();
        cache.push_back(sprite);
        if cache.len() > CACHE_LIMIT
            && let Some(expired) = cache.pop_front()
        {
            let _ = window.drop_image(expired.image);
        }
        image
    })
}

fn swatch_pixel([accent, background]: [u32; 2], radius: f32, x: f32, y: f32) -> [u8; 4] {
    let smooth = |t: f32| {
        let t = t.clamp(0., 1.);
        t * t * (3. - 2. * t)
    };
    let distance = x.hypot(y);
    // Only pixels within half a pixel diagonal of the rim need subpixel samples.
    let coverage = if distance <= radius - 0.71 {
        1.
    } else if distance >= radius + 0.71 {
        0.
    } else {
        let offsets = [-0.375, -0.125, 0.125, 0.375];
        let mut covered = 0;
        for dx in offsets {
            for dy in offsets {
                covered += u8::from((x + dx).powi(2) + (y + dy).powi(2) <= radius * radius);
            }
        }
        f32::from(covered) / 16.
    };

    let x = x / radius;
    let y = y / radius;
    let depth = (1. - x * x - y * y).max(0.).sqrt();
    let light = (-0.43 * x - 0.50 * y + 0.75 * depth).clamp(0., 1.);
    let blend = smooth(0.5 + 0.68 * (0.78 * x + 0.62 * y));
    let color = mix_color(accent, background, blend);
    let shade = mix_color(0, color, 0.53 + 0.47 * light);
    let shade = mix_color(shade, 0xffffff, 0.34 * light.powi(5));

    // GPUI's image atlas uses straight-alpha BGRA.
    [
        shade as u8,
        (shade >> 8) as u8,
        (shade >> 16) as u8,
        (255. * coverage).round() as u8,
    ]
}
