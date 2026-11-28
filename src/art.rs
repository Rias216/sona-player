use crate::catalog::Track;
use crate::lyrics::Blur;
use gpui::{App, Asset, AssetSource, Context, Image, ImageFormat, RenderImage, SharedString, Window};
use std::{
    borrow::Cow,
    collections::VecDeque,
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

impl TheaterArtwork {
    pub fn new(cover: &Arc<RenderImage>, blur: Blur, amount: u16) -> Option<Self> {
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
        let resolved = match blur {
            _ if amount == 0 => small.clone(),
            Blur::Gaussian => imageops::blur(&small, strength),
            Blur::Directional => {
                let streaks = RgbaImage::from_fn(144, 144, |x, y| {
                    let mut sum = [0_u32; 4];
                    for tap in -6..=6 {
                        let step = tap as f32 * strength / 4.;
                        let sx = (x as f32 + step).clamp(0., 143.) as u32;
                        let sy = (y as f32 + step * 0.45).clamp(0., 143.) as u32;
                        for (sum, value) in sum.iter_mut().zip(small.get_pixel(sx, sy).0) {
                            *sum += u32::from(value);
                        }
                    }
                    Rgba(sum.map(|value| (value / 13) as u8))
                });
                imageops::blur(&streaks, strength / 3.)
            }
            Blur::Liquid => {
                let softened = imageops::blur(&small, strength / 2.5);
                let x_shift: [f32; 144] =
                    std::array::from_fn(|y| strength * (y as f32 / 22.).sin());
                let y_shift: [f32; 144] =
                    std::array::from_fn(|x| strength * (x as f32 / 24.).cos());
                RgbaImage::from_fn(144, 144, |x, y| {
                    let sx = (x as f32 + x_shift[y as usize]).clamp(0., 143.) as u32;
                    let sy = (y as f32 + y_shift[x as usize]).clamp(0., 143.) as u32;
                    *softened.get_pixel(sx, sy)
                })
            }
            Blur::Bloom => {
                let mut base = imageops::blur(&small, strength * 0.4);
                let glow = imageops::blur(&small, strength * 1.4);
                for (pixel, glow) in base.pixels_mut().zip(glow.pixels()) {
                    for (pixel, glow) in pixel.0[..3].iter_mut().zip(glow.0) {
                        *pixel = (f32::from(*pixel) * 0.65 + f32::from(glow) * 0.6).min(255.) as u8;
                    }
                }
                base
            }
        };
        let soft = RgbaImage::from_fn(144, 144, |x, y| {
            let radius = ((x as f32 / 71.5 - 1.).powi(2) + (y as f32 / 71.5 - 1.).powi(2)).sqrt();
            let fade = ((0.94 - radius) / 0.68).clamp(0., 1.);
            if fade <= 0. {
                return Rgba([0, 0, 0, 0]);
            }
            let [b, g, r, alpha] = resolved.get_pixel(x, y).0;
            let lift = |value: u8| (f32::from(value) * 1.34 + 12.).min(255.) as u8;
            Rgba([
                lift(b),
                lift(g),
                lift(r),
                (f32::from(alpha) * fade * fade * (3. - 2. * fade)) as u8,
            ])
        });
        let image = if amount == 0 {
            cover.clone()
        } else {
            Arc::new(RenderImage::new([Frame::new(resolved)]))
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
    type Source = String;
    type Output = Option<Arc<RenderImage>>;
    fn load(key: String, cx: &mut App) -> impl Future<Output = Self::Output> + Send + 'static {
        let renderer = cx.svg_renderer();
        async move {
            let bytes = match key.as_str() {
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
pub struct Covers(VecDeque<String>);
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
        self.fetch(&url.to_owned(), window, cx).flatten()
    }

    pub fn preload_url(&mut self, url: &str, window: &mut Window, cx: &mut Context<crate::Desk>) {
        if !url.is_empty() {
            self.preload(&url.to_owned(), window, cx);
        }
    }

    pub fn preload_track(&mut self, t: &Track, window: &mut Window, cx: &mut Context<crate::Desk>) {
        let key = if t.thumbnail.is_empty() {
            &t.id
        } else {
            &t.thumbnail
        };
        if !key.is_empty() {
            self.preload(key, window, cx);
        }
    }

    fn preload(&mut self, key: &String, window: &mut Window, cx: &mut Context<crate::Desk>) {
        self.touch(key, window, cx);
        let (task, is_first) = cx.fetch_asset::<Cover>(key);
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

    fn touch(&mut self, key: &String, window: &mut Window, cx: &mut App) {
        if let Some(index) = self.0.iter().position(|k| k == key) {
            let cached = self.0.remove(index).unwrap();
            self.0.push_back(cached);
            return;
        }
        self.0.push_back(key.clone());
        if self.0.len() > 128 {
            if let Some(old) = self.0.pop_front() {
                if let Some(Some(image)) = window.get_asset::<Cover>(&old, cx) {
                    cx.drop_image(image, Some(window));
                }
                cx.remove_asset::<Cover>(&old);
            }
        }
    }

    fn fetch(
        &mut self,
        key: &String,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Option<Arc<RenderImage>>> {
        self.touch(key, window, cx);
        window.use_asset::<Cover>(key, cx)
    }
}
