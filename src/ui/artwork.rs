use crate::library::catalog::Track;
use crate::playback::lyrics::Blur;
use gpui::{
    App, Asset, AssetSource, Image, ImageFormat, RenderImage, SharedString, Styled, Window,
};
use std::{
    borrow::Cow,
    cell::Cell,
    collections::HashMap,
    sync::{Arc, LazyLock},
    time::Instant,
};

pub struct EmbeddedAssets;

impl AssetSource for EmbeddedAssets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        Ok(match path {
            "logo.svg" => Some(Cow::Borrowed(include_bytes!("../../assets/logo.svg"))),
            _ => crate::ui::icons::svg_bytes(path).map(Cow::Borrowed),
        })
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(if path.is_empty() {
            vec!["logo.svg".into()]
        } else {
            vec![]
        })
    }
}

pub static NIGHT_DRIVE: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Jpeg,
        include_bytes!("../../assets/night-drive.jpg").to_vec(),
    ))
});

pub struct TheaterArtwork {
    pub id: gpui::ImageId,
    pub blur: Blur,
    pub amount: u16,
    pub image: Arc<RenderImage>,
    pub soft: Arc<RenderImage>,
    pub preview: Arc<RenderImage>,
    pub colors: [u32; 3],
    pub loaded: std::time::Instant,
}

static SOFT_FADE_MASK_U16: LazyLock<Vec<u16>> = LazyLock::new(|| {
    let mut mask = vec![0_u16; 144 * 144];
    for y in 0..144 {
        let dy = y as f32 / 71.5 - 1.;
        let dy2 = dy * dy;
        for x in 0..144 {
            let dx = x as f32 / 71.5 - 1.;
            let radius = (dx * dx + dy2).sqrt();
            let fade = ((0.94 - radius) / 0.68).clamp(0., 1.);
            let smooth = if fade <= 0. {
                0.
            } else {
                fade * fade * (3. - 2. * fade)
            };
            mask[y * 144 + x] = (smooth * 256.).round() as u16;
        }
    }
    mask
});

static SOFT_LIFT_LUT: LazyLock<[u8; 256]> =
    LazyLock::new(|| std::array::from_fn(|v| (v as f32 * 1.34 + 12.).min(255.) as u8));

/// Approximate Gaussian blur of sigma `sigma` on a 144x144 RGBA8 buffer via 3 separable
/// sliding-window box passes using exact Kovesi box widths and sequential cache-friendly sweeps.
fn fast_blur_rgba_144(src: &[u8], sigma: f32) -> Vec<u8> {
    const W: usize = 144;
    const N: usize = W * W * 4;
    debug_assert_eq!(src.len(), N);
    if sigma <= 0.25 {
        return src.to_vec();
    }
    let s2 = sigma * sigma;
    let w_ideal = (4.0 * s2 + 1.0).sqrt();
    let mut wl = w_ideal.floor() as usize;
    if wl.is_multiple_of(2) {
        wl = wl.saturating_sub(1);
    }
    let wl = wl.max(1);
    let wu = wl + 2;
    let m_ideal =
        (12.0 * s2 - (3 * wl * wl + 12 * wl + 9) as f32) / (-4.0 * wl as f32 - 4.0);
    let m = (m_ideal.round() as isize).clamp(0, 3) as usize;

    let mut a = src.to_vec();
    let mut b = vec![0u8; N];
    let mut acc_row = [0u32; W * 4];

    for pass in 0..3 {
        let width = if pass < m { wl } else { wu };
        let r = ((width - 1) / 2).min(W / 2 - 1);
        let win = (2 * r + 1) as u32;
        let recip = ((1u64 << 22) + u64::from(win / 2)) / u64::from(win);

        // Horizontal sliding-window pass (a -> b) with unbranched interior sweep.
        for y in 0..W {
            let row = &a[y * W * 4..(y + 1) * W * 4];
            let dst = &mut b[y * W * 4..(y + 1) * W * 4];
            let left0 = [row[0], row[1], row[2], row[3]];
            let right_edge = [
                row[(W - 1) * 4],
                row[(W - 1) * 4 + 1],
                row[(W - 1) * 4 + 2],
                row[(W - 1) * 4 + 3],
            ];
            let rep = (r + 1) as u32;
            let mut sum = [
                u32::from(left0[0]) * rep,
                u32::from(left0[1]) * rep,
                u32::from(left0[2]) * rep,
                u32::from(left0[3]) * rep,
            ];
            for x in 1..=r {
                let p = &row[x * 4..x * 4 + 4];
                sum[0] += u32::from(p[0]);
                sum[1] += u32::from(p[1]);
                sum[2] += u32::from(p[2]);
                sum[3] += u32::from(p[3]);
            }
            for x in 0..=r {
                let o = x * 4;
                dst[o] = (((u64::from(sum[0]) * recip + (1 << 21)) >> 22) as u32).min(255) as u8;
                dst[o + 1] = (((u64::from(sum[1]) * recip + (1 << 21)) >> 22) as u32).min(255) as u8;
                dst[o + 2] = (((u64::from(sum[2]) * recip + (1 << 21)) >> 22) as u32).min(255) as u8;
                dst[o + 3] = (((u64::from(sum[3]) * recip + (1 << 21)) >> 22) as u32).min(255) as u8;
                let ao = (x + r + 1) * 4;
                let exit = if x >= r {
                    let eo = (x - r) * 4;
                    [row[eo], row[eo + 1], row[eo + 2], row[eo + 3]]
                } else {
                    left0
                };
                sum[0] = sum[0] + u32::from(row[ao]) - u32::from(exit[0]);
                sum[1] = sum[1] + u32::from(row[ao + 1]) - u32::from(exit[1]);
                sum[2] = sum[2] + u32::from(row[ao + 2]) - u32::from(exit[2]);
                sum[3] = sum[3] + u32::from(row[ao + 3]) - u32::from(exit[3]);
            }
            for x in (r + 1)..(W - r - 1) {
                let o = x * 4;
                dst[o] = (((u64::from(sum[0]) * recip + (1 << 21)) >> 22) as u32).min(255) as u8;
                dst[o + 1] = (((u64::from(sum[1]) * recip + (1 << 21)) >> 22) as u32).min(255) as u8;
                dst[o + 2] = (((u64::from(sum[2]) * recip + (1 << 21)) >> 22) as u32).min(255) as u8;
                dst[o + 3] = (((u64::from(sum[3]) * recip + (1 << 21)) >> 22) as u32).min(255) as u8;
                let eo = (x - r) * 4;
                let ao = (x + r + 1) * 4;
                sum[0] = sum[0] + u32::from(row[ao]) - u32::from(row[eo]);
                sum[1] = sum[1] + u32::from(row[ao + 1]) - u32::from(row[eo + 1]);
                sum[2] = sum[2] + u32::from(row[ao + 2]) - u32::from(row[eo + 2]);
                sum[3] = sum[3] + u32::from(row[ao + 3]) - u32::from(row[eo + 3]);
            }
            for x in (W - r - 1)..W {
                let o = x * 4;
                dst[o] = (((u64::from(sum[0]) * recip + (1 << 21)) >> 22) as u32).min(255) as u8;
                dst[o + 1] = (((u64::from(sum[1]) * recip + (1 << 21)) >> 22) as u32).min(255) as u8;
                dst[o + 2] = (((u64::from(sum[2]) * recip + (1 << 21)) >> 22) as u32).min(255) as u8;
                dst[o + 3] = (((u64::from(sum[3]) * recip + (1 << 21)) >> 22) as u32).min(255) as u8;
                let eo = (x - r) * 4;
                sum[0] = sum[0] + u32::from(right_edge[0]) - u32::from(row[eo]);
                sum[1] = sum[1] + u32::from(right_edge[1]) - u32::from(row[eo + 1]);
                sum[2] = sum[2] + u32::from(right_edge[2]) - u32::from(row[eo + 2]);
                sum[3] = sum[3] + u32::from(right_edge[3]) - u32::from(row[eo + 3]);
            }
        }

        // Vertical sliding-window pass along sequential rows (b -> a).
        let row0 = &b[0..W * 4];
        let rep = (r + 1) as u32;
        for (acc, &v) in acc_row.iter_mut().zip(row0) {
            *acc = u32::from(v) * rep;
        }
        for sy in 1..=r {
            let row = &b[sy * W * 4..(sy + 1) * W * 4];
            for (acc, &v) in acc_row.iter_mut().zip(row) {
                *acc += u32::from(v);
            }
        }
        let last_row = &b[(W - 1) * W * 4..W * W * 4];
        for y in 0..W {
            let dst = &mut a[y * W * 4..(y + 1) * W * 4];
            let exit_row = if y >= r {
                &b[(y - r) * W * 4..(y - r + 1) * W * 4]
            } else {
                row0
            };
            let enter_row = if y + r + 1 < W {
                &b[(y + r + 1) * W * 4..(y + r + 2) * W * 4]
            } else {
                last_row
            };
            for ((acc, dst), (&en, &ex)) in acc_row
                .iter_mut()
                .zip(dst.iter_mut())
                .zip(enter_row.iter().zip(exit_row.iter()))
            {
                *dst = (((u64::from(*acc) * recip + (1 << 21)) >> 22) as u32).min(255) as u8;
                *acc = *acc + u32::from(en) - u32::from(ex);
            }
        }
    }
    a
}

fn downsample_rgba_bilinear(src: &[u8], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<u8> {
    if sw == dw && sh == dh && src.len() == sw * sh * 4 {
        return src.to_vec();
    }
    let mut dst = vec![0u8; dw * dh * 4];
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return dst;
    }
    let sx_scale = sw as f32 / dw as f32;
    let sy_scale = sh as f32 / dh as f32;
    let x_map: Vec<(usize, usize, u32, u32)> = (0..dw)
        .map(|dx| {
            let fx = ((dx as f32 + 0.5) * sx_scale - 0.5).clamp(0.0, (sw - 1) as f32);
            let x0 = fx as usize;
            let x1 = (x0 + 1).min(sw - 1);
            let wx1 = ((fx - x0 as f32) * 256.0).round() as u32;
            (x0 * 4, x1 * 4, 256 - wx1, wx1)
        })
        .collect();
    let row_stride = sw * 4;
    for dy in 0..dh {
        let fy = ((dy as f32 + 0.5) * sy_scale - 0.5).clamp(0.0, (sh - 1) as f32);
        let y0 = fy as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let wy1 = ((fy - y0 as f32) * 256.0).round() as u32;
        let wy0 = 256 - wy1;
        let r0 = &src[y0 * row_stride..(y0 + 1) * row_stride];
        let r1 = &src[y1 * row_stride..(y1 + 1) * row_stride];
        let out_row = &mut dst[dy * dw * 4..(dy + 1) * dw * 4];
        for (dx, &(x0, x1, wx0, wx1)) in x_map.iter().enumerate() {
            let w00 = wx0 * wy0;
            let w01 = wx1 * wy0;
            let w10 = wx0 * wy1;
            let w11 = wx1 * wy1;
            let o = dx * 4;
            for c in 0..4 {
                let sum = u32::from(r0[x0 + c]) * w00
                    + u32::from(r0[x1 + c]) * w01
                    + u32::from(r1[x0 + c]) * w10
                    + u32::from(r1[x1 + c]) * w11;
                out_row[o + c] = ((sum + 32768) >> 16) as u8;
            }
        }
    }
    dst
}

impl TheaterArtwork {
    fn prepare(cover: &RenderImage) -> Option<(Arc<RenderImage>, [u32; 3])> {
        use image::{Frame, RgbaImage};
        let size = cover.size(0);
        let sw = size.width.0 as usize;
        let sh = size.height.0 as usize;
        let bytes = cover.as_bytes(0)?;
        if bytes.len() != sw * sh * 4 || sw == 0 || sh == 0 {
            return None;
        }
        let small_raw = downsample_rgba_bilinear(bytes, sw, sh, 144, 144);
        let palette_raw = downsample_rgba_bilinear(&small_raw, 144, 144, 24, 24);
        let colors = [(0usize, 12usize), (12, 24), (8, 20)].map(|(left, right)| {
            let mut best_score = 0u16;
            let mut best_px = [76u8, 62, 88, 255];
            let mut found = false;
            for y in 0..24usize {
                for x in left..right {
                    let i = (y * 24 + x) * 4;
                    let px = [
                        palette_raw[i],
                        palette_raw[i + 1],
                        palette_raw[i + 2],
                        palette_raw[i + 3],
                    ];
                    let [b, g, r, _] = px.map(u16::from);
                    let hi = r.max(g).max(b);
                    let lo = r.min(g).min(b);
                    let score = (hi - lo) * 4 + hi;
                    if !found || score > best_score {
                        best_score = score;
                        best_px = px;
                        found = true;
                    }
                }
            }
            let [b, g, r, _] = best_px;
            let lift = |value: u8| (f32::from(value) * 0.80 + 26.).min(232.) as u32;
            (lift(r) << 16) | (lift(g) << 8) | lift(b)
        });
        let small = RgbaImage::from_raw(144, 144, small_raw)?;
        Some((Arc::new(RenderImage::new([Frame::new(small)])), colors))
    }

    pub fn new(
        cover: &Arc<RenderImage>,
        blur: Blur,
        amount: u16,
        prepared: Option<(Arc<RenderImage>, [u32; 3])>,
    ) -> Option<Self> {
        profile_scope!("new");
        use image::{Frame, RgbaImage};
        let (preview, colors) = prepared.or_else(|| Self::prepare(cover))?;
        let bytes = preview.as_bytes(0)?;
        if bytes.len() != 144 * 144 * 4 {
            return None;
        }
        let amount = amount.min(160);
        let strength = f32::from(amount) / 5.5;
        let blurred_raw = match blur {
            _ if amount == 0 => None,
            Blur::Gaussian => Some(fast_blur_rgba_144(bytes, strength)),
            Blur::Directional => {
                let mut streaks_raw = vec![0u8; 144 * 144 * 4];
                // Each tap's horizontal and vertical coordinates are independent.
                // Keep the original float rounding and edge clamp on both axes.
                let offsets = |axis_scale: f32, stride: usize| -> [[usize; 13]; 144] {
                    std::array::from_fn(|pos| {
                        std::array::from_fn(|tap| {
                            let step = (tap as i32 - 6) as f32 * strength / 4.;
                            (pos as f32 + step * axis_scale).clamp(0., 143.) as usize * stride
                        })
                    })
                };
                let columns = offsets(1., 4);
                let rows = offsets(0.45, 144 * 4);
                for y in 0..144 {
                    for x in 0..144 {
                        let mut sum = [0_u32; 4];
                        for tap in 0..13 {
                            let idx = rows[y][tap] + columns[x][tap];
                            sum[0] += u32::from(bytes[idx]);
                            sum[1] += u32::from(bytes[idx + 1]);
                            sum[2] += u32::from(bytes[idx + 2]);
                            sum[3] += u32::from(bytes[idx + 3]);
                        }
                        let dst = (y * 144 + x) * 4;
                        streaks_raw[dst] = (sum[0] / 13) as u8;
                        streaks_raw[dst + 1] = (sum[1] / 13) as u8;
                        streaks_raw[dst + 2] = (sum[2] / 13) as u8;
                        streaks_raw[dst + 3] = (sum[3] / 13) as u8;
                    }
                }
                Some(fast_blur_rgba_144(&streaks_raw, strength / 3.))
            }
            Blur::Liquid => {
                let softened = fast_blur_rgba_144(bytes, strength / 2.5);
                let mut raw = vec![0u8; 144 * 144 * 4];
                let x_shift: [f32; 144] =
                    std::array::from_fn(|y| strength * (y as f32 / 22.).sin());
                let y_shift: [f32; 144] =
                    std::array::from_fn(|x| strength * (x as f32 / 24.).cos());
                for y in 0..144 {
                    let xs = x_shift[y];
                    for x in 0..144 {
                        let sx = (x as f32 + xs).clamp(0., 143.) as usize;
                        let sy = (y as f32 + y_shift[x]).clamp(0., 143.) as usize;
                        let sidx = (sy * 144 + sx) * 4;
                        let didx = (y * 144 + x) * 4;
                        raw[didx..didx + 4].copy_from_slice(&softened[sidx..sidx + 4]);
                    }
                }
                Some(raw)
            }
            Blur::Bloom => {
                let mut base = fast_blur_rgba_144(bytes, strength * 0.4);
                let glow = fast_blur_rgba_144(bytes, strength * 1.4);
                for (pixel, glow) in base.chunks_exact_mut(4).zip(glow.chunks_exact(4)) {
                    for i in 0..3 {
                        pixel[i] =
                            ((u32::from(pixel[i]) * 166 + u32::from(glow[i]) * 154) >> 8).min(255)
                                as u8;
                    }
                }
                Some(base)
            }
        };
        let resolved_bytes = blurred_raw.as_deref().unwrap_or(bytes);
        let mask = &*SOFT_FADE_MASK_U16;
        let lut = &*SOFT_LIFT_LUT;
        let mut soft_raw = vec![0u8; 144 * 144 * 4];
        for ((dst, src), &smooth) in soft_raw
            .chunks_exact_mut(4)
            .zip(resolved_bytes.chunks_exact(4))
            .zip(mask.iter())
        {
            dst[0] = lut[usize::from(src[0])];
            dst[1] = lut[usize::from(src[1])];
            dst[2] = lut[usize::from(src[2])];
            dst[3] = if smooth == 0 {
                0
            } else {
                ((u16::from(src[3]) * smooth) >> 8) as u8
            };
        }
        let soft = RgbaImage::from_raw(144, 144, soft_raw).unwrap();
        let image = match blurred_raw.and_then(|raw| RgbaImage::from_raw(144, 144, raw)) {
            Some(resolved) => Arc::new(RenderImage::new([Frame::new(resolved)])),
            None => cover.clone(),
        };
        Some(Self {
            id: cover.id,
            blur,
            amount,
            image,
            soft: Arc::new(RenderImage::new([Frame::new(soft)])),
            preview,
            colors,
            loaded: std::time::Instant::now(),
        })
    }
}

static COVER_REQUESTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(12);
const MAX_COVER_BYTES: usize = 24 * 1024 * 1024;
const MAX_COVER_ENTRIES: usize = 256;

pub(crate) struct Cover;
impl Cover {
    pub(crate) async fn load_image(key: &str) -> Option<Arc<RenderImage>> {
        let banner = key.starts_with("banner:");
        let key = key.strip_prefix("banner:").unwrap_or(key);
        let bytes: Cow<'static, [u8]> = match key {
            "hJQjWKq7vrc" => Cow::Borrowed(include_bytes!("../../assets/home/icedancer.jpg")),
            "kiUsJJboQNM" => Cow::Borrowed(include_bytes!("../../assets/home/cold-visions.jpg")),
            "HYaNTTOn41w" => Cow::Borrowed(include_bytes!("../../assets/home/talk-nice.jpg")),
            "eH7tI8RiF5s" => Cow::Borrowed(include_bytes!("../../assets/home/rumer.jpg")),
            "LfgNorryffc" => Cow::Borrowed(include_bytes!("../../assets/covers/LfgNorryffc.jpg")),
            "K8v_DaCcORQ" | "dX3k_QDnzHE" => {
                Cow::Borrowed(include_bytes!("../../assets/covers/K8v_DaCcORQ.jpg"))
            }
            "khnokW3Mw24" => Cow::Borrowed(include_bytes!("../../assets/covers/khnokW3Mw24.jpg")),
            "X2NmCohQcHw" => Cow::Borrowed(include_bytes!("../../assets/covers/X2NmCohQcHw.jpg")),
            "Qzp6Xigrts0" => Cow::Borrowed(include_bytes!("../../assets/covers/Qzp6Xigrts0.jpg")),
            "2Hwp0tA7IAM" => Cow::Borrowed(include_bytes!("../../assets/covers/2Hwp0tA7IAM.jpg")),
            "uSDWUx7S8dw" => Cow::Borrowed(include_bytes!("../../assets/covers/uSDWUx7S8dw.jpg")),
            "PvM79DJ2PmM" => Cow::Borrowed(include_bytes!("../../assets/covers/PvM79DJ2PmM.jpg")),
            "SoH0BWBmVZY" => Cow::Borrowed(include_bytes!("../../assets/covers/SoH0BWBmVZY.jpg")),
            "P0Nryn0YZ-A" => Cow::Borrowed(include_bytes!("../../assets/covers/P0Nryn0YZ-A.jpg")),
            key => {
                if !key.starts_with("https://") && key.len() != 11 {
                    return None;
                }
                let net = crate::core::network::NetClient::shared().ok()?;
                let url = if key.starts_with("https://") {
                    key.to_owned()
                } else {
                    format!("https://i.ytimg.com/vi/{key}/mqdefault.jpg")
                };
                let _permit = COVER_REQUESTS.acquire().await.ok()?;
                let sharper = (banner && url.starts_with("https://i.ytimg.com/vi/"))
                    .then(|| url.strip_suffix("/mqdefault.jpg"))
                    .flatten();
                let bytes = if let Some(base) = sharper {
                    if let Ok(bytes) = net.get_cover(&format!("{base}/maxresdefault.jpg")).await {
                        bytes
                    } else if let Ok(bytes) = net.get_cover(&format!("{base}/hqdefault.jpg")).await
                    {
                        bytes
                    } else {
                        net.get_cover(&url).await.ok()?
                    }
                } else {
                    net.get_cover(&url).await.ok()?
                };
                Cow::Owned(bytes)
            }
        };
        profile_scope!("cover_decode");
        let format = if bytes.starts_with(b"RIFF") {
            image::ImageFormat::WebP
        } else if bytes.starts_with(b"\x89PNG") {
            image::ImageFormat::Png
        } else {
            image::ImageFormat::Jpeg
        };
        let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(4096);
        limits.max_image_height = Some(4096);
        limits.max_alloc = Some(32 * 1024 * 1024);
        reader.limits(limits);
        let mut decoded = reader.decode().ok()?;
        let (width, height) = if banner {
            // Keep the detail a wide banner can display within the shared image cache budget.
            let crop = decoded.height().min((decoded.width() / 4).max(1));
            decoded = decoded.crop_imm(0, (decoded.height() - crop) / 2, decoded.width(), crop);
            (880, 220)
        } else if decoded.width() / decoded.height().max(1) >= 2 {
            (1120, 560)
        } else {
            (352, 352)
        };
        let mut pixels = if decoded.width() > width || decoded.height() > height {
            let filter = if banner {
                image::imageops::FilterType::Lanczos3
            } else {
                image::imageops::FilterType::Triangle
            };
            decoded.resize(width, height, filter)
        } else {
            decoded
        }
        .into_rgba8();
        for pixel in pixels.chunks_exact_mut(4) {
            let bgra = [pixel[2], pixel[1], pixel[0], pixel[3]];
            pixel.copy_from_slice(&bgra);
        }
        Some(Arc::new(RenderImage::new([image::Frame::new(pixels)])))
    }
}

impl Asset for Cover {
    type Source = Arc<str>;
    type Output = Option<Arc<RenderImage>>;
    fn load(key: Arc<str>, _: &mut App) -> impl Future<Output = Self::Output> + Send + 'static {
        async move { Self::load_image(&key).await }
    }
}

pub(crate) async fn load_track_cover(track: &Track) -> Option<Arc<RenderImage>> {
    if !track.thumbnail.is_empty()
        && track.thumbnail != track.id
        && let Some(image) = Cover::load_image(&track.thumbnail).await
    {
        return Some(image);
    }
    Cover::load_image(&track.id).await
}

pub(crate) fn listening_collage(covers: &[Arc<RenderImage>]) -> anyhow::Result<Vec<u8>> {
    use image::{DynamicImage, Rgb, RgbImage, RgbaImage, imageops};
    const TEXTURE: u32 = 144;
    const FIELD_WIDTH: u32 = 640;
    const FIELD_HEIGHT: u32 = 160;

    let mut seen = std::collections::HashSet::new();
    let textures: Vec<_> = covers
        .iter()
        .filter_map(|cover| {
            let bytes = cover.as_bytes(0)?;
            let size = cover.size(0);
            if !seen.insert((size.width.0, size.height.0, bytes)) {
                return None;
            }
            let image =
                RgbaImage::from_raw(size.width.0 as u32, size.height.0 as u32, bytes.to_vec())?;
            let square = DynamicImage::ImageRgba8(image)
                .resize_to_fill(TEXTURE, TEXTURE, imageops::FilterType::Triangle)
                .into_rgba8();
            Some(imageops::blur(&square, 3.6))
        })
        .collect();
    anyhow::ensure!(
        textures.len() >= 2,
        "A listening collage needs artwork from at least two albums or tracks."
    );

    let linear: [f32; 256] = std::array::from_fn(|i| (i as f32 / 255.).powf(2.2));
    let layers: Vec<_> = textures
        .iter()
        .enumerate()
        .map(|(i, texture)| {
            let phase = i as f32 * 2.399_963;
            let (sin, cos) = phase.sin_cos();
            let x = 0.14 + 0.76 * (i as f32 * 0.618_034 + 0.71).fract();
            let y = 0.5 + sin * 0.27;
            let emphasis = 1. / (1. + i as f32 * 0.08);
            (texture, phase, sin, cos, x, y, emphasis)
        })
        .collect();
    let field = RgbImage::from_fn(FIELD_WIDTH, FIELD_HEIGHT, |x, y| {
        let x = x as f32 / (FIELD_WIDTH - 1) as f32;
        let y = y as f32 / (FIELD_HEIGHT - 1) as f32;
        let stream = y - 0.51 + 0.30 * (x * 5.6 - 1.1).sin() + 0.10 * (x * 9.4 + y * 4.).sin();
        let wave = (x * 8.5 + y * 2.7).cos();
        let sheen = (-32. * stream * stream).exp();
        let rim = (-102. * (stream + 0.17 + 0.04 * (x * 7.).sin()).powi(2)).exp();
        let mut sum = [0.; 3];
        let mut total = 0.;
        for &(texture, phase, sin, cos, cx, cy, emphasis) in &layers {
            let dx = x - cx;
            let dy = y - cy;
            // Every cover contributes across the canvas. Overlapping fields and a
            // shared flow bring different colors and textures forward.
            let weight = emphasis
                * (0.045 + (-11. * dx * dx - 2.4 * dy * dy).exp())
                * (0.66 + 0.34 * (wave + phase + stream * 4.).cos());
            let u = 0.5 + cos * (x - 0.5) * 0.63 - sin * stream * 0.42
                + 0.13 * (y * 4. + phase + x * 3.).sin();
            let v = 0.5
                + sin * (x - 0.5) * 0.47
                + cos * stream * 0.44
                + 0.14 * (x * 6. + phase - y * 2.).cos();
            let bound = (TEXTURE - 1) as f32;
            let pixel = texture.get_pixel(
                (u.clamp(0., 1.) * bound) as u32,
                (v.clamp(0., 1.) * bound) as u32,
            );
            // Cached artwork textures use BGRA.
            for (output, channel) in sum.iter_mut().zip([2, 1, 0]) {
                *output += linear[usize::from(pixel[channel])] * weight;
            }
            total += weight;
        }
        let color = sum.map(|channel| channel / total);
        let light = color[0] * 0.2126 + color[1] * 0.7152 + color[2] * 0.0722;
        let grade = |value: f32, tint: f32| {
            let saturated = (light + (value - light) * 1.52).max(0.);
            let exposure = 0.26 + sheen * 0.93 + rim * 0.23 + x * 0.18;
            (255.
                * (saturated * exposure + tint * (0.28 + sheen * 0.75))
                    .clamp(0., 1.)
                    .powf(1. / 2.2))
            .round() as u8
        };
        Rgb([
            grade(color[0], 0.004),
            grade(color[1], 0.003),
            grade(color[2], 0.013),
        ])
    });
    let soft = imageops::blur(&field, 1.65);
    let image = imageops::resize(&soft, 1600, 400, imageops::FilterType::CatmullRom);
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 91).encode_image(&image)?;
    Ok(bytes)
}

#[derive(Default)]
pub struct Covers {
    entries: HashMap<Arc<str>, CoverEntry>,
    tick: u64,
    decoded_bytes: usize,
}

#[derive(Clone)]
pub(crate) struct CoverArt {
    pub(crate) image: Arc<RenderImage>,
    pub(crate) visibility: f32,
}

impl CoverArt {
    pub(crate) fn into_img(self) -> gpui::Img {
        let mut img = gpui::img(self.image);
        if self.visibility < 1. {
            img = img.opacity(self.visibility);
        }
        img
    }
}

struct CoverEntry {
    used: Cell<u64>,
    // None means the GPUI asset task has yet to return a result.
    loaded: Option<Option<Arc<RenderImage>>>,
    shown_pending: bool,
    appeared: Cell<Option<Instant>>,
}

impl CoverEntry {
    fn present(&self, window: &Window) -> Option<Option<CoverArt>> {
        let Some(image) = self.loaded.as_ref()? else {
            return Some(None);
        };
        let appeared = self
            .appeared
            .get()
            .filter(|_| window.interactive_style_animations_enabled());
        let visibility = appeared.map_or(1., |start| {
            let t = (start.elapsed().as_secs_f32() / 0.20).min(1.);
            t * t * (3. - 2. * t)
        });
        if visibility < 1. {
            window.request_animation_frame();
        } else {
            self.appeared.set(None);
        }
        Some(Some(CoverArt {
            image: image.clone(),
            visibility,
        }))
    }
}

impl Covers {
    pub fn get(&mut self, t: &Track, window: &mut Window, cx: &mut App) -> Option<CoverArt> {
        self.lookup(t, window, cx).flatten()
    }

    pub(crate) fn get_banner(
        &mut self,
        track: &Track,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<CoverArt> {
        if !track.thumbnail.is_empty() && track.thumbnail != track.id {
            match self.fetch(&format!("banner:{}", track.thumbnail), window, cx) {
                Some(None) => {}
                image => return image.flatten(),
            }
        }
        self.fetch(&format!("banner:{}", track.id), window, cx)
            .flatten()
    }

    // None is pending, while Some(None) is a completed miss.
    pub fn lookup(
        &mut self,
        t: &Track,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Option<CoverArt>> {
        if t.thumbnail.is_empty() {
            return self.fetch(&t.id, window, cx);
        }
        match self.fetch(&t.thumbnail, window, cx) {
            Some(None) => self.fetch(&t.id, window, cx),
            resolved => resolved,
        }
    }

    pub fn get_url(&mut self, url: &str, window: &mut Window, cx: &mut App) -> Option<CoverArt> {
        if url.is_empty() {
            return None;
        }
        self.fetch(url, window, cx).flatten()
    }

    pub(crate) fn preload_url(&mut self, url: &str, window: &mut Window, cx: &mut App) {
        if !url.is_empty()
            && self
                .entries
                .get(url)
                .is_none_or(|entry| entry.loaded.is_none())
        {
            self.request(url, window, cx, false);
        }
    }

    fn fetch(&mut self, key: &str, window: &mut Window, cx: &mut App) -> Option<Option<CoverArt>> {
        self.request(key, window, cx, true)
    }

    fn request(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut App,
        visible: bool,
    ) -> Option<Option<CoverArt>> {
        let stamp = self.tick;
        self.tick = self.tick.wrapping_add(1);
        let key = if let Some((existing, entry)) = self.entries.get_key_value(key) {
            entry.used.set(stamp);
            if let Some(cover) = entry.present(window) {
                return Some(cover);
            }
            existing.clone()
        } else {
            let key: Arc<str> = Arc::from(key);
            self.entries.insert(
                key.clone(),
                CoverEntry {
                    used: Cell::new(stamp),
                    loaded: None,
                    shown_pending: false,
                    appeared: Cell::new(None),
                },
            );
            key
        };
        let image = if visible {
            window.use_asset::<Cover>(&key, cx)
        } else {
            window.get_asset::<Cover>(&key, cx)
        };
        let entry = self.entries.get_mut(&key).expect("cover is cached");
        let presented = if let Some(image) = image {
            self.decoded_bytes += image.as_ref().map_or(0, |image| cover_bytes(image));
            // A ready asset no longer needs a shared task lookup on every redraw.
            entry
                .appeared
                .set((entry.shown_pending && image.is_some()).then(Instant::now));
            entry.loaded = Some(image);
            Some(entry.present(window).expect("cover load has finished"))
        } else {
            entry.shown_pending |= visible;
            None
        };
        self.trim(window, cx);
        presented
    }

    fn trim(&mut self, window: &mut Window, cx: &mut App) {
        while self.entries.len() > MAX_COVER_ENTRIES || self.decoded_bytes > MAX_COVER_BYTES {
            let key = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.used.get())
                .expect("cover cache over budget")
                .0
                .clone();
            let entry = self.entries.remove(&key).expect("evicted cover is cached");
            if let Some(Some(image)) = &entry.loaded {
                self.decoded_bytes -= cover_bytes(image);
            }
            let loaded = entry.loaded.or_else(|| window.get_asset::<Cover>(&key, cx));
            if let Some(Some(image)) = loaded {
                cx.drop_image(image, Some(window));
            }
            cx.remove_asset::<Cover>(&key);
        }
    }
}

fn cover_bytes(image: &RenderImage) -> usize {
    image.as_bytes(0).map_or(0, <[u8]>::len)
}
