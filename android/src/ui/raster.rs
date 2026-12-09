use crate::{dsp::eq_magnitude_db, library::EqualizerPreferences};
use gpui::{App, Bounds, Corners, Pixels, RenderImage, Window, px, size};
use std::cell::RefCell;
use std::sync::Arc;

#[inline]
fn linear_to_srgb_f(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

// GPUI interpolates the stops in sRGB and then converts the result back to linear RGB.
fn gradient_lut(start_rgb: u32, end_rgb: u32) -> [[u8; 3]; 256] {
    let encode = |channel: u8| linear_to_srgb_f(f32::from(channel) / 255.0);
    let start = rgb_bytes(start_rgb).map(encode);
    let end = rgb_bytes(end_rgb).map(encode);
    std::array::from_fn(|i| {
        let t = i as f32 / 255.0;
        std::array::from_fn(|channel| {
            let srgb = start[channel] + (end[channel] - start[channel]) * t;
            let linear = if srgb <= 0.04045 {
                srgb / 12.92
            } else {
                ((srgb + 0.055) / 1.055).powf(2.4)
            };
            (linear * 255.0).round() as u8
        })
    })
}

#[inline]
fn rgb_bytes(rgb: u32) -> [u8; 3] {
    [
        ((rgb >> 16) & 0xff) as u8,
        ((rgb >> 8) & 0xff) as u8,
        (rgb & 0xff) as u8,
    ]
}

fn make_bgra_image(width: u32, height: u32, buf: Vec<u8>) -> Arc<RenderImage> {
    let img = image::RgbaImage::from_raw(width, height, buf)
        .expect("raster buffer dimensions must match");
    Arc::new(RenderImage::new(vec![image::Frame::new(img)]))
}

fn lru_get<K: PartialEq + Copy, V: Clone>(cache: &mut Vec<(K, V)>, key: K) -> Option<V> {
    if let Some(idx) = cache.iter().position(|(k, _)| *k == key) {
        let entry = cache.remove(idx);
        let val = entry.1.clone();
        cache.push(entry);
        Some(val)
    } else {
        None
    }
}

fn lru_put<K, V: Clone>(
    cache: &mut Vec<(K, V)>,
    key: K,
    value: V,
    cap: usize,
    image: impl FnOnce(V) -> Arc<RenderImage>,
    cx: &mut App,
) -> V {
    if cache.len() >= cap {
        let (_, evicted) = cache.remove(0);
        let image = image(evicted);
        // The frame being painted can still reference this atlas tile.
        cx.defer(move |cx| cx.drop_image(image, None));
    }
    cache.push((key, value.clone()));
    value
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct WaveKey {
    w: u32,
    h: u32,
    stroke: u32,
    panel: u32,
    glow: u32,
    wave: u32,
}

#[derive(Clone, Copy, PartialEq)]
struct EqKey {
    w: u32,
    h: u32,
    scale_milli: u32,
    outline: u32,
    accent: u32,
    eq: EqualizerPreferences,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct GlyphKey {
    side: u32,
    morph_q: u8,
    color: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ShadowKey {
    radius_tenth: u32,
    scale_milli: u32,
}

#[derive(Clone)]
struct CachedShadowPatch {
    image: Arc<RenderImage>,
    pad_left_px: f32,
    pad_top_px: f32,
    pad_right_px: f32,
    pad_bottom_px: f32,
    total_w_px: f32,
    total_h_px: f32,
    patch_card_px: f32,
}

thread_local! {
    static WAVE_CACHE: RefCell<Vec<(WaveKey, Arc<RenderImage>)>> = const { RefCell::new(Vec::new()) };
    static EQ_CACHE: RefCell<Vec<(EqKey, Arc<RenderImage>)>> = const { RefCell::new(Vec::new()) };
    static GLYPH_CACHE: RefCell<Vec<(GlyphKey, Arc<RenderImage>)>> = const { RefCell::new(Vec::new()) };
    static SHADOW_CACHE: RefCell<Vec<(ShadowKey, CachedShadowPatch)>> = const { RefCell::new(Vec::new()) };
}

#[inline]
fn dist_sq_to_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let dx = bx - ax;
    let dy = by - ay;
    let len_sq = dx * dx + dy * dy;
    if len_sq <= 1e-8 {
        let ex = px - ax;
        let ey = py - ay;
        return ex * ex + ey * ey;
    }
    let t = (((px - ax) * dx + (py - ay) * dy) / len_sq).clamp(0.0, 1.0);
    let cx = ax + dx * t - px;
    let cy = ay + dy * t - py;
    cx * cx + cy * cy
}

fn draw_aa_segment_over_bgra(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    ax: f32,
    ay: f32,
    bx: f32,
    by: f32,
    half_width: f32,
    rgb: [u8; 3],
    max_alpha: f32,
) {
    let reach = half_width + 0.75;
    let min_x = (ax.min(bx) - reach).floor().max(0.0) as i32;
    let max_x = (ax.max(bx) + reach).ceil().min((bw - 1) as f32) as i32;
    let min_y = (ay.min(by) - reach).floor().max(0.0) as i32;
    let max_y = (ay.max(by) + reach).ceil().min((bh - 1) as f32) as i32;
    if min_x > max_x || min_y > max_y {
        return;
    }
    let r_outer = half_width + 0.5;
    let r_outer_sq = r_outer * r_outer;
    for y in min_y..=max_y {
        let py = y as f32 + 0.5;
        let row = (y * bw) as usize * 4;
        for x in min_x..=max_x {
            let px = x as f32 + 0.5;
            let d2 = dist_sq_to_segment(px, py, ax, ay, bx, by);
            if d2 >= r_outer_sq {
                continue;
            }
            let d = d2.sqrt();
            let cov = (r_outer - d).clamp(0.0, 1.0);
            let a = cov * max_alpha;
            if a <= 0.002 {
                continue;
            }
            let idx = row + (x as usize) * 4;
            let inv = 1.0 - a;
            buf[idx] = (f32::from(rgb[2]) * a + f32::from(buf[idx]) * inv + 0.5) as u8;
            buf[idx + 1] = (f32::from(rgb[1]) * a + f32::from(buf[idx + 1]) * inv + 0.5) as u8;
            buf[idx + 2] = (f32::from(rgb[0]) * a + f32::from(buf[idx + 2]) * inv + 0.5) as u8;
            buf[idx + 3] = 255;
        }
    }
}

/// Caches the home ribbon and its fading backdrop as a single image.
pub(super) fn wave_surface_image(
    w_px: u32,
    h_px: u32,
    scale: f32,
    panel_rgb: u32,
    glow_rgb: u32,
    wave_rgb: u32,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    if w_px == 0 || h_px == 0 {
        return None;
    }
    let max_dim = w_px.max(h_px);
    let down = (512.0 / max_dim as f32).min(1.0);
    let rw = ((w_px as f32 * down).round() as u32).max(16);
    let rh = ((h_px as f32 * down).round() as u32).max(16);
    let stroke_half = (0.72 * scale * down * 0.5).max(0.40);
    let key = WaveKey {
        w: rw,
        h: rh,
        stroke: stroke_half.to_bits(),
        panel: panel_rgb,
        glow: glow_rgb,
        wave: wave_rgb,
    };
    if let Some(hit) = WAVE_CACHE.with(|c| lru_get(&mut c.borrow_mut(), key)) {
        return Some(hit);
    }

    let fw = rw as f32;
    let fh = rh as f32;
    let grad_lut = gradient_lut(glow_rgb, panel_rgb);

    let mut buf = vec![0u8; (rw * rh * 4) as usize];
    for y in 0..rh {
        let v = (y as f32 + 0.5) / fh;
        let row = (y * rw) as usize * 4;
        for x in 0..rw {
            let u = (x as f32 + 0.5) / fw;
            let distance = (v + u * (1.0 - v) * 0.46).clamp(0.0, 1.0);
            let t = distance * distance * (3.0 - 2.0 * distance);
            let rgb = grad_lut[(t * 255.0 + 0.5) as usize];
            let idx = row + (x as usize) * 4;
            buf[idx] = rgb[2];
            buf[idx + 1] = rgb[1];
            buf[idx + 2] = rgb[0];
            buf[idx + 3] = 255;
        }
    }

    let wave = rgb_bytes(wave_rgb);
    for strand in 0..15 {
        let t = strand as f32 / 14.0;
        let p0x = fw * -0.07;
        let p0y = fh * (0.73 + t * 0.19);
        let c1x = fw * 0.35;
        let c1y = fh * (0.98 + t * 0.06);
        let c2x = fw * 0.69;
        let c2y = fh * (0.12 + t * 0.24);
        let p3x = fw * 1.08;
        let p3y = fh * (0.47 + t * 0.15);

        let steps = 36;
        let mut prev_x = p0x;
        let mut prev_y = p0y;
        for step in 1..=steps {
            let u = step as f32 / steps as f32;
            let inv = 1.0 - u;
            let inv2 = inv * inv;
            let u2 = u * u;
            let b0 = inv2 * inv;
            let b1 = 3.0 * inv2 * u;
            let b2 = 3.0 * inv * u2;
            let b3 = u2 * u;
            let nx = b0 * p0x + b1 * c1x + b2 * c2x + b3 * p3x;
            let ny = b0 * p0y + b1 * c1y + b2 * c2y + b3 * p3y;
            draw_aa_segment_over_bgra(
                &mut buf,
                rw as i32,
                rh as i32,
                prev_x,
                prev_y,
                nx,
                ny,
                stroke_half,
                wave,
                0.10 + 0.06 * (1.0 - t),
            );
            prev_x = nx;
            prev_y = ny;
        }
    }

    let image = make_bgra_image(rw, rh, buf);
    let image = WAVE_CACHE.with(|c| {
        lru_put(
            &mut c.borrow_mut(),
            key,
            image,
            16,
            std::convert::identity,
            cx,
        )
    });
    Some(image)
}

fn erf_approx(x: f32) -> f32 {
    let s = x.signum();
    let a = x.abs();
    let r1 = 1.0 + (0.278393 + (0.230389 + (0.000972 + 0.078108 * a) * a) * a) * a;
    let r2 = r1 * r1;
    s - s / (r2 * r2)
}

#[inline]
fn box_blur_1d(p: f32, half: f32, sigma: f32) -> f32 {
    if sigma <= 0.05 {
        return if p.abs() <= half { 1.0 } else { 0.0 };
    }
    let scale = std::f32::consts::FRAC_1_SQRT_2 / sigma;
    0.5 * (erf_approx((p + half) * scale) - erf_approx((p - half) * scale))
}

fn shadow_lg_patch(radius_px: f32, scale: f32, cx: &mut App) -> Option<CachedShadowPatch> {
    if scale <= 0.0 {
        return None;
    }
    let key = ShadowKey {
        radius_tenth: (radius_px * 10.0).round() as u32,
        scale_milli: (scale * 1000.0).round() as u32,
    };
    if let Some(hit) = SHADOW_CACHE.with(|c| lru_get(&mut c.borrow_mut(), key)) {
        return Some(hit);
    }

    // Matches gpui `shadow_lg`:
    // 1) offset (0, 10dp), blur 15dp, spread -3dp, alpha 0.1
    // 2) offset (0,  4dp), blur  6dp, spread -4dp, alpha 0.1
    let pad_side = (15.0 * scale * 2.0).ceil();
    let pad_top = (15.0 * scale * 2.0 - 10.0 * scale).max(6.0 * scale);
    let pad_bottom = (15.0 * scale * 2.0 + 10.0 * scale).ceil();
    // Small canonical square wide enough that opposite edges do not overlap blurs (~170px total).
    let patch_card_px = (radius_px * 2.0 + 28.0 * scale).ceil();
    let total_w = patch_card_px + pad_side * 2.0;
    let total_h = patch_card_px + pad_top + pad_bottom;

    let ds = 0.5_f32;
    let rw = ((total_w * ds).ceil() as u32).max(16);
    let rh = ((total_h * ds).ceil() as u32).max(16);
    let inv_ds = 1.0 / ds;

    let card_cx = pad_side + patch_card_px * 0.5;
    let card_cy = pad_top + patch_card_px * 0.5;
    let hw1 = (patch_card_px * 0.5 - 3.0 * scale).max(1.0);
    let hh1 = hw1;
    let sig1 = 15.0 * scale * 0.5;
    let oy1 = 10.0 * scale;

    let hw2 = (patch_card_px * 0.5 - 4.0 * scale).max(1.0);
    let hh2 = hw2;
    let sig2 = 6.0 * scale * 0.5;
    let oy2 = 4.0 * scale;

    let inner_hw = patch_card_px * 0.5;
    let inner_hh = inner_hw;
    let inner_r = radius_px;

    let mut xs1 = vec![0.0_f32; rw as usize];
    let mut xs2 = vec![0.0_f32; rw as usize];
    for x in 0..rw {
        let px_local = (x as f32 + 0.5) * inv_ds - card_cx;
        xs1[x as usize] = box_blur_1d(px_local, hw1, sig1);
        xs2[x as usize] = box_blur_1d(px_local, hw2, sig2);
    }

    let mut buf = vec![0u8; (rw * rh * 4) as usize];
    for y in 0..rh {
        let py_local = (y as f32 + 0.5) * inv_ds - card_cy;
        let y1 = box_blur_1d(py_local - oy1, hh1, sig1);
        let y2 = box_blur_1d(py_local - oy2, hh2, sig2);
        let row = (y * rw) as usize * 4;
        for x in 0..rw {
            let px_local = (x as f32 + 0.5) * inv_ds - card_cx;
            let qx = px_local.abs() - (inner_hw - inner_r);
            let qy = py_local.abs() - (inner_hh - inner_r);
            let sdf = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - inner_r;
            if sdf <= -1.5 {
                continue;
            }
            let a1 = xs1[x as usize] * y1 * 0.1;
            let a2 = xs2[x as usize] * y2 * 0.1;
            let combined = 1.0 - (1.0 - a1) * (1.0 - a2);
            let idx = row + (x as usize) * 4;
            buf[idx + 3] = (combined.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        }
    }

    let result = CachedShadowPatch {
        image: make_bgra_image(rw, rh, buf),
        pad_left_px: pad_side,
        pad_top_px: pad_top,
        pad_right_px: pad_side,
        pad_bottom_px: pad_bottom,
        total_w_px: total_w,
        total_h_px: total_h,
        patch_card_px,
    };
    let patch = SHADOW_CACHE
        .with(|c| lru_put(&mut c.borrow_mut(), key, result, 4, |patch| patch.image, cx));
    Some(patch)
}

/// Paints only the 8 outer 9-slice margin strips of `shadow_lg` around an opaque rounded rectangle.
pub(super) fn paint_card_shadow_lg(
    card_bounds: Bounds<Pixels>,
    radius: Pixels,
    window: &mut Window,
    cx: &mut App,
) {
    let scale = window.scale_factor();
    let r_px = f32::from(radius) * scale;
    let Some(patch) = shadow_lg_patch(r_px, scale, cx) else {
        return;
    };
    let inv = 1.0 / scale;
    let pad_l = px(patch.pad_left_px * inv);
    let pad_t = px(patch.pad_top_px * inv);
    let pad_r = px(patch.pad_right_px * inv);
    let pad_b = px(patch.pad_bottom_px * inv);
    let pw = px(patch.total_w_px * inv);
    let ph = px(patch.total_h_px * inv);
    let p_card = px(patch.patch_card_px * inv);

    let full_left = card_bounds.left() - pad_l;
    let full_top = card_bounds.top() - pad_t;
    let full_right = card_bounds.right() + pad_r;
    let full_bottom = card_bounds.bottom() + pad_b;

    let inset = (radius + px(1.0))
        .min(card_bounds.size.width * 0.45)
        .min(px(patch.patch_card_px * inv * 0.45));
    let top_cut = card_bounds.top() + inset;
    let bot_cut = card_bounds.bottom() - inset;
    let left_cut = card_bounds.left() + inset;
    let right_cut = card_bounds.right() - inset;

    // Normalized patch coordinates matching the 9-slice boundaries.
    let cl = pad_l + inset;
    let ct = pad_t + inset;
    let mid_patch_w = p_card - inset * 2.0;
    let mid_patch_h = p_card - inset * 2.0;
    let card_mid_w = right_cut - left_cut;
    let card_mid_h = bot_cut - top_cut;
    let sx = if mid_patch_w > px(0.5) {
        f32::from(card_mid_w) / f32::from(mid_patch_w)
    } else {
        1.0
    };
    let sy = if mid_patch_h > px(0.5) {
        f32::from(card_mid_h) / f32::from(mid_patch_h)
    } else {
        1.0
    };
    let mid_img_x = left_cut - cl * sx;
    let mid_img_y = top_cut - ct * sy;
    let right_img_x = full_right - pw;
    let bot_img_y = full_bottom - ph;

    let no_round = Corners::default();
    let img = patch.image;
    let slices = [
        // Top-left corner
        (
            Bounds::from_corners(
                gpui::point(full_left, full_top),
                gpui::point(left_cut, top_cut),
            ),
            Bounds::new(gpui::point(full_left, full_top), size(pw, ph)),
        ),
        // Top middle edge
        (
            Bounds::from_corners(
                gpui::point(left_cut, full_top),
                gpui::point(right_cut, top_cut),
            ),
            Bounds::new(gpui::point(mid_img_x, full_top), size(pw * sx, ph)),
        ),
        // Top-right corner
        (
            Bounds::from_corners(
                gpui::point(right_cut, full_top),
                gpui::point(full_right, top_cut),
            ),
            Bounds::new(gpui::point(right_img_x, full_top), size(pw, ph)),
        ),
        // Bottom-left corner
        (
            Bounds::from_corners(
                gpui::point(full_left, bot_cut),
                gpui::point(left_cut, full_bottom),
            ),
            Bounds::new(gpui::point(full_left, bot_img_y), size(pw, ph)),
        ),
        // Bottom middle edge
        (
            Bounds::from_corners(
                gpui::point(left_cut, bot_cut),
                gpui::point(right_cut, full_bottom),
            ),
            Bounds::new(gpui::point(mid_img_x, bot_img_y), size(pw * sx, ph)),
        ),
        // Bottom-right corner
        (
            Bounds::from_corners(
                gpui::point(right_cut, bot_cut),
                gpui::point(full_right, full_bottom),
            ),
            Bounds::new(gpui::point(right_img_x, bot_img_y), size(pw, ph)),
        ),
        // Left edge
        (
            Bounds::from_corners(
                gpui::point(full_left, top_cut),
                gpui::point(left_cut, bot_cut),
            ),
            Bounds::new(gpui::point(full_left, mid_img_y), size(pw, ph * sy)),
        ),
        // Right edge
        (
            Bounds::from_corners(
                gpui::point(right_cut, top_cut),
                gpui::point(full_right, bot_cut),
            ),
            Bounds::new(gpui::point(right_img_x, mid_img_y), size(pw, ph * sy)),
        ),
    ];
    for (strip, mapped_full) in slices {
        let _ = window.paint_image(strip, mapped_full, no_round, img.clone(), 0, false);
    }
}

/// Rasterizes the equalizer frequency curve + grid lines into a cached `RenderImage`.
pub(super) fn eq_curve_image(
    w_px: u32,
    h_px: u32,
    scale: f32,
    outline_rgb: u32,
    accent_rgb: u32,
    eq: EqualizerPreferences,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    if w_px == 0 || h_px == 0 {
        return None;
    }
    let max_dim = w_px.max(h_px);
    let down = if max_dim > 540 {
        540.0 / max_dim as f32
    } else {
        1.0
    };
    let rw = ((w_px as f32 * down).round() as u32).max(16);
    let rh = ((h_px as f32 * down).round() as u32).max(16);
    let key = EqKey {
        w: rw,
        h: rh,
        scale_milli: (scale * down * 1000.0).round() as u32,
        outline: outline_rgb,
        accent: accent_rgb,
        eq,
    };
    if let Some(hit) = EQ_CACHE.with(|c| lru_get(&mut c.borrow_mut(), key)) {
        return Some(hit);
    }

    let fw = rw as f32;
    let fh = rh as f32;
    let mut buf = vec![0u8; (rw * rh * 4) as usize];

    let grid = rgb_bytes(outline_rgb);
    let grid_alpha = (0.6 * 255.0) as u8;
    for n in 1..=3 {
        let y_f = fh * (n as f32 / 4.0);
        let y_row = (y_f.round() as i32).clamp(0, rh as i32 - 1) as u32;
        let row = (y_row * rw) as usize * 4;
        for x in 0..rw {
            let idx = row + (x as usize) * 4;
            buf[idx] = grid[2];
            buf[idx + 1] = grid[1];
            buf[idx + 2] = grid[0];
            buf[idx + 3] = grid_alpha;
        }
    }

    let stroke_half = (2.0 * scale * down * 0.5).max(0.9);
    let accent = rgb_bytes(accent_rgb);
    let reach = stroke_half + 0.75;
    let r_outer_sq = (stroke_half + 0.5) * (stroke_half + 0.5);
    let pts_y_norm: [f32; 65] = std::array::from_fn(|index| {
        let hz = 20. * 1000_f32.powf(index as f32 / 64.);
        0.5 - (eq_magnitude_db(&eq, hz, 48_000.) / 32.).clamp(-0.49, 0.49)
    });

    for seg in 0..64 {
        let ax = fw * (seg as f32 / 64.0);
        let ay = fh * pts_y_norm[seg];
        let bx = fw * ((seg + 1) as f32 / 64.0);
        let by = fh * pts_y_norm[seg + 1];
        let min_x = (ax.min(bx) - reach).floor().max(0.0) as i32;
        let max_x = (ax.max(bx) + reach).ceil().min((rw - 1) as f32) as i32;
        let min_y = (ay.min(by) - reach).floor().max(0.0) as i32;
        let max_y = (ay.max(by) + reach).ceil().min((rh - 1) as f32) as i32;
        for y in min_y..=max_y {
            let py = y as f32 + 0.5;
            let row = (y as u32 * rw) as usize * 4;
            for x in min_x..=max_x {
                let px = x as f32 + 0.5;
                let d2 = dist_sq_to_segment(px, py, ax, ay, bx, by);
                if d2 >= r_outer_sq {
                    continue;
                }
                let cov = (stroke_half + 0.5 - d2.sqrt()).clamp(0.0, 1.0);
                let idx = row + (x as usize) * 4;
                let a_new = (cov * 255.0 + 0.5) as u8;
                if a_new > buf[idx + 3] {
                    buf[idx] = accent[2];
                    buf[idx + 1] = accent[1];
                    buf[idx + 2] = accent[0];
                    buf[idx + 3] = a_new;
                }
            }
        }
    }

    let image = make_bgra_image(rw, rh, buf);
    let image = EQ_CACHE.with(|c| {
        lru_put(
            &mut c.borrow_mut(),
            key,
            image,
            12,
            std::convert::identity,
            cx,
        )
    });
    Some(image)
}

fn convex_quad_planes(vertices: [(f32, f32); 4]) -> [[f32; 3]; 4] {
    // Vertices are in clockwise screen order (x right, y down):
    // outward normal for edge a -> b is (dy, -dx).
    std::array::from_fn(|i| {
        let (ax, ay) = vertices[i];
        let (bx, by) = vertices[(i + 1) % 4];
        let dx = bx - ax;
        let dy = by - ay;
        let len = dx.hypot(dy);
        if len <= 1e-5 {
            return [0., 0., f32::NEG_INFINITY];
        }
        let nx = dy / len;
        let ny = -dx / len;
        [nx, ny, -(nx * ax + ny * ay)]
    })
}

fn convex_quad_sdf(px: f32, py: f32, planes: &[[f32; 3]; 4]) -> f32 {
    planes
        .iter()
        .fold(f32::NEG_INFINITY, |distance, &[nx, ny, offset]| {
            distance.max(nx * px + ny * py + offset)
        })
}

/// Rasterizes the Play/Pause morph glyph into a cached BGRA `RenderImage`.
pub(super) fn playback_glyph_image(
    side_px: u32,
    morph: f32,
    color_rgb: u32,
    cx: &mut App,
) -> Arc<RenderImage> {
    let side = side_px.clamp(12, 128);
    let morph_q = (morph.clamp(0.0, 1.0) * 64.0).round() as u8;
    let key = GlyphKey {
        side,
        morph_q,
        color: color_rgb,
    };
    if let Some(hit) = GLYPH_CACHE.with(|c| lru_get(&mut c.borrow_mut(), key)) {
        return hit;
    }

    let m = f32::from(morph_q) / 64.0;
    let s = side as f32;
    let lerp = |a: f32, b: f32| a + (b - a) * m;

    let left = [
        (lerp(0.24, 0.19) * s, lerp(0.14, 0.17) * s),
        (lerp(0.555, 0.41) * s, lerp(0.325, 0.17) * s),
        (lerp(0.555, 0.41) * s, lerp(0.675, 0.83) * s),
        (lerp(0.24, 0.19) * s, lerp(0.86, 0.83) * s),
    ];
    let right = [
        (lerp(0.54, 0.59) * s, lerp(0.315, 0.17) * s),
        (lerp(0.86, 0.81) * s, lerp(0.495, 0.17) * s),
        (lerp(0.86, 0.81) * s, lerp(0.505, 0.83) * s),
        (lerp(0.54, 0.59) * s, lerp(0.685, 0.83) * s),
    ];
    let left = convex_quad_planes(left);
    let right = convex_quad_planes(right);

    let rgb = rgb_bytes(color_rgb);
    let mut buf = vec![0u8; (side * side * 4) as usize];
    for y in 0..side {
        let py = y as f32 + 0.5;
        let row = (y * side) as usize * 4;
        for x in 0..side {
            let px = x as f32 + 0.5;
            let d = convex_quad_sdf(px, py, &left).min(convex_quad_sdf(px, py, &right));
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov <= 0.002 {
                continue;
            }
            let idx = row + (x as usize) * 4;
            buf[idx] = rgb[2];
            buf[idx + 1] = rgb[1];
            buf[idx + 2] = rgb[0];
            buf[idx + 3] = (cov * 255.0 + 0.5) as u8;
        }
    }

    let image = make_bgra_image(side, side, buf);
    GLYPH_CACHE.with(|c| {
        lru_put(
            &mut c.borrow_mut(),
            key,
            image,
            64,
            std::convert::identity,
            cx,
        )
    })
}
