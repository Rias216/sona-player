use crate::catalog::Track;
use crate::lyrics::Blur;
use gpui::{
    App, Asset, AssetSource, Context, Image, ImageFormat, RenderImage, SharedString, Window,
};
use std::{
    borrow::Cow,
    cell::Cell,
    collections::HashMap,
    sync::{Arc, LazyLock},
    time::Duration,
};

pub struct EmbeddedAssets;

impl AssetSource for EmbeddedAssets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        Ok(match path {
            "logo.svg" => Some(Cow::Borrowed(include_bytes!("../assets/logo.svg"))),
            _ => crate::icons::svg_bytes(path).map(Cow::Borrowed),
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
        include_bytes!("../assets/night-drive.jpg").to_vec(),
    ))
});

pub static HOME_WAVE: LazyLock<Arc<Image>> =
    LazyLock::new(|| embedded_jpeg(include_bytes!("../assets/home/wave.jpg")));

fn embedded_jpeg(bytes: &[u8]) -> Arc<Image> {
    Arc::new(Image::from_bytes(ImageFormat::Jpeg, bytes.to_vec()))
}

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

static SOFT_FADE_MASK: LazyLock<Vec<f32>> = LazyLock::new(|| {
    let mut mask = vec![0.0_f32; 144 * 144];
    for y in 0..144 {
        let dy = y as f32 / 71.5 - 1.;
        let dy2 = dy * dy;
        for x in 0..144 {
            let dx = x as f32 / 71.5 - 1.;
            let radius = (dx * dx + dy2).sqrt();
            let fade = ((0.94 - radius) / 0.68).clamp(0., 1.);
            mask[y * 144 + x] = if fade <= 0. {
                0.
            } else {
                fade * fade * (3. - 2. * fade)
            };
        }
    }
    mask
});

static SOFT_LIFT_LUT: LazyLock<[u8; 256]> =
    LazyLock::new(|| std::array::from_fn(|v| (v as f32 * 1.34 + 12.).min(255.) as u8));

impl TheaterArtwork {
    pub fn new(cover: &Arc<RenderImage>, blur: Blur, amount: u16) -> Option<Self> {
        profile_scope!("new");
        use image::{Frame, ImageBuffer, Rgba, RgbaImage, imageops};
        let size = cover.size(0);
        let source = ImageBuffer::<Rgba<u8>, _>::from_raw(
            size.width.0 as u32,
            size.height.0 as u32,
            cover.as_bytes(0)?,
        )?;
        let small = imageops::resize(&source, 144, 144, imageops::FilterType::Triangle);
        let palette = imageops::resize(&source, 24, 24, imageops::FilterType::Triangle);
        let colors = [(0, 12), (12, 24), (8, 20)].map(|(left, right)| {
            let sample = palette
                .enumerate_pixels()
                .filter(|(x, _, _)| (left..right).contains(x))
                .max_by_key(|(_, _, pixel)| {
                    let [b, g, r, _] = pixel.0.map(u16::from);
                    let hi = r.max(g).max(b);
                    let lo = r.min(g).min(b);
                    (hi - lo) * 4 + hi
                })
                .map(|(_, _, pixel)| pixel.0)
                .unwrap_or([76, 62, 88, 255]);
            let [b, g, r, _] = sample;
            let lift = |value: u8| (f32::from(value) * 0.80 + 26.).min(232.) as u32;
            (lift(r) << 16) | (lift(g) << 8) | lift(b)
        });
        let amount = amount.min(160);
        let strength = f32::from(amount) / 5.5;
        let blurred = match blur {
            _ if amount == 0 => None,
            Blur::Gaussian => Some(imageops::blur(&small, strength)),
            Blur::Directional => {
                let src = small.as_raw();
                let mut streaks_raw = vec![0u8; 144 * 144 * 4];
                for y in 0..144 {
                    for x in 0..144 {
                        let mut sum = [0_u32; 4];
                        for tap in -6..=6 {
                            let step = tap as f32 * strength / 4.;
                            let sx = (x as f32 + step).clamp(0., 143.) as usize;
                            let sy = (y as f32 + step * 0.45).clamp(0., 143.) as usize;
                            let idx = (sy * 144 + sx) * 4;
                            sum[0] += u32::from(src[idx]);
                            sum[1] += u32::from(src[idx + 1]);
                            sum[2] += u32::from(src[idx + 2]);
                            sum[3] += u32::from(src[idx + 3]);
                        }
                        let dst = (y * 144 + x) * 4;
                        streaks_raw[dst] = (sum[0] / 13) as u8;
                        streaks_raw[dst + 1] = (sum[1] / 13) as u8;
                        streaks_raw[dst + 2] = (sum[2] / 13) as u8;
                        streaks_raw[dst + 3] = (sum[3] / 13) as u8;
                    }
                }
                let streaks = RgbaImage::from_raw(144, 144, streaks_raw).unwrap();
                Some(imageops::blur(&streaks, strength / 3.))
            }
            Blur::Liquid => {
                let softened = imageops::blur(&small, strength / 2.5);
                let src = softened.as_raw();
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
                        raw[didx..didx + 4].copy_from_slice(&src[sidx..sidx + 4]);
                    }
                }
                RgbaImage::from_raw(144, 144, raw)
            }
            Blur::Bloom => {
                let mut base = imageops::blur(&small, strength * 0.4);
                let glow = imageops::blur(&small, strength * 1.4);
                for (pixel, glow) in (*base)
                    .chunks_exact_mut(4)
                    .zip(glow.as_raw().chunks_exact(4))
                {
                    for i in 0..3 {
                        pixel[i] =
                            (f32::from(pixel[i]) * 0.65 + f32::from(glow[i]) * 0.6).min(255.) as u8;
                    }
                }
                Some(base)
            }
        };
        let resolved_ref = blurred.as_ref().unwrap_or(&small);
        let mask = &*SOFT_FADE_MASK;
        let lut = &*SOFT_LIFT_LUT;
        let mut soft_raw = vec![0u8; 144 * 144 * 4];
        for ((dst, src), &smooth) in soft_raw
            .chunks_exact_mut(4)
            .zip(resolved_ref.as_raw().chunks_exact(4))
            .zip(mask.iter())
        {
            dst[0] = lut[usize::from(src[0])];
            dst[1] = lut[usize::from(src[1])];
            dst[2] = lut[usize::from(src[2])];
            dst[3] = if smooth <= 0. {
                0
            } else {
                (f32::from(src[3]) * smooth) as u8
            };
        }
        let soft = RgbaImage::from_raw(144, 144, soft_raw).unwrap();
        let image = match blurred {
            Some(resolved) => Arc::new(RenderImage::new([Frame::new(resolved)])),
            None => cover.clone(),
        };
        Some(Self {
            id: cover.id,
            blur,
            amount,
            image,
            soft: Arc::new(RenderImage::new([Frame::new(soft)])),
            preview: Arc::new(RenderImage::new([Frame::new(small)])),
            colors,
            loaded: std::time::Instant::now(),
        })
    }
}

struct Cover;
impl Asset for Cover {
    type Source = Arc<str>;
    type Output = Option<Arc<RenderImage>>;
    fn load(key: Arc<str>, cx: &mut App) -> impl Future<Output = Self::Output> + Send + 'static {
        let renderer = cx.svg_renderer();
        async move {
            profile_scope!("cover_load");
            let bytes = match &*key {
                "hJQjWKq7vrc" => include_bytes!("../assets/home/icedancer.jpg").to_vec(),
                "kiUsJJboQNM" => include_bytes!("../assets/home/cold-visions.jpg").to_vec(),
                "HYaNTTOn41w" => include_bytes!("../assets/home/talk-nice.jpg").to_vec(),
                "eH7tI8RiF5s" => include_bytes!("../assets/home/rumer.jpg").to_vec(),
                "LfgNorryffc" => include_bytes!("../assets/covers/LfgNorryffc.jpg").to_vec(),
                "K8v_DaCcORQ" | "dX3k_QDnzHE" => {
                    include_bytes!("../assets/covers/K8v_DaCcORQ.jpg").to_vec()
                }
                "khnokW3Mw24" => include_bytes!("../assets/covers/khnokW3Mw24.jpg").to_vec(),
                "X2NmCohQcHw" => include_bytes!("../assets/covers/X2NmCohQcHw.jpg").to_vec(),
                "Qzp6Xigrts0" => include_bytes!("../assets/covers/Qzp6Xigrts0.jpg").to_vec(),
                "2Hwp0tA7IAM" => include_bytes!("../assets/covers/2Hwp0tA7IAM.jpg").to_vec(),
                "uSDWUx7S8dw" => include_bytes!("../assets/covers/uSDWUx7S8dw.jpg").to_vec(),
                "PvM79DJ2PmM" => include_bytes!("../assets/covers/PvM79DJ2PmM.jpg").to_vec(),
                "SoH0BWBmVZY" => include_bytes!("../assets/covers/SoH0BWBmVZY.jpg").to_vec(),
                "P0Nryn0YZ-A" => include_bytes!("../assets/covers/P0Nryn0YZ-A.jpg").to_vec(),
                key => {
                    if !key.starts_with("https://") && key.len() != 11 {
                        return None;
                    }
                    let net = crate::net::NetClient::shared().ok()?;
                    let url = if key.starts_with("https://") {
                        key.to_owned()
                    } else {
                        format!("https://i.ytimg.com/vi/{key}/mqdefault.jpg")
                    };
                    net.get_bytes(&url, &[], 2 * 1024 * 1024, Duration::from_secs(6))
                        .ok()?
                }
            };
            let format = if bytes.starts_with(b"RIFF") {
                ImageFormat::Webp
            } else if bytes.starts_with(b"\x89PNG") {
                ImageFormat::Png
            } else {
                ImageFormat::Jpeg
            };
            Image::from_bytes(format, bytes)
                .to_image_data(renderer)
                .ok()
        }
    }
}

#[derive(Default)]
pub struct Covers {
    entries: HashMap<Arc<str>, CoverEntry>,
    tick: u64,
}

struct CoverEntry {
    used: Cell<u64>,
    // None means the GPUI asset task has yet to return a result.
    loaded: Option<Option<Arc<RenderImage>>>,
}

impl Covers {
    pub fn get(
        &mut self,
        t: &Track,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Arc<RenderImage>> {
        if t.thumbnail.is_empty() {
            return self.fetch(&t.id, window, cx).flatten();
        }
        match self.fetch(&t.thumbnail, window, cx) {
            Some(Some(image)) => Some(image),
            Some(None) => self.fetch(&t.id, window, cx).flatten(),
            None => None,
        }
    }

    pub fn get_url(
        &mut self,
        url: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Arc<RenderImage>> {
        if url.is_empty() {
            return None;
        }
        self.fetch(url, window, cx).flatten()
    }

    pub fn preload_url(&mut self, url: &str, window: &mut Window, cx: &mut Context<crate::Desk>) {
        if !url.is_empty() {
            self.preload(url, window, cx);
        }
    }

    pub fn preload_track(&mut self, t: &Track, window: &mut Window, cx: &mut Context<crate::Desk>) {
        let key = if t.thumbnail.is_empty() {
            t.id.as_str()
        } else {
            t.thumbnail.as_str()
        };
        if !key.is_empty() {
            self.preload(key, window, cx);
        }
    }

    fn preload(&mut self, key: &str, window: &mut Window, cx: &mut Context<crate::Desk>) {
        let (key, loaded) = self.touch(key, window, cx);
        if loaded.is_some() {
            return;
        }
        let (task, is_first) = cx.fetch_asset::<Cover>(&key);
        if is_first {
            let desk = cx.entity_id();
            window
                .spawn(cx, async move |cx| {
                    task.await;
                    cx.on_next_frame(move |_, cx| cx.notify(desk));
                })
                .detach();
        }
    }

    fn touch(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> (Arc<str>, Option<Option<Arc<RenderImage>>>) {
        let stamp = self.tick;
        self.tick = self.tick.wrapping_add(1);
        if let Some((existing, entry)) = self.entries.get_key_value(key) {
            entry.used.set(stamp);
            return (existing.clone(), entry.loaded.clone());
        }
        let cached: Arc<str> = Arc::from(key);
        self.entries.insert(
            cached.clone(),
            CoverEntry {
                used: Cell::new(stamp),
                loaded: None,
            },
        );
        if self.entries.len() > 128 {
            if let Some(old) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.used.get())
                .map(|(k, _)| k.clone())
            {
                let entry = self.entries.remove(&old).expect("evicted cover is cached");
                let loaded = entry.loaded.or_else(|| window.get_asset::<Cover>(&old, cx));
                if let Some(Some(image)) = loaded {
                    cx.drop_image(image, Some(window));
                }
                cx.remove_asset::<Cover>(&old);
            }
        }
        (cached, None)
    }

    fn fetch(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Option<Arc<RenderImage>>> {
        let (key, loaded) = self.touch(key, window, cx);
        if loaded.is_some() {
            return loaded;
        }
        let loaded = window.use_asset::<Cover>(&key, cx);
        if loaded.is_some() {
            // A ready asset no longer needs a shared task lookup on every redraw.
            self.entries.get_mut(&key).expect("cover is cached").loaded = loaded.clone();
        }
        loaded
    }
}
