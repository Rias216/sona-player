use crate::catalog::Track;
use gpui::{App, Asset, Image, ImageFormat, RenderImage, Window};
use std::{
    collections::VecDeque,
    io::Read,
    sync::{Arc, LazyLock},
    time::Duration,
};

pub static NIGHT_DRIVE: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Jpeg,
        include_bytes!("../assets/night-drive.jpg").to_vec(),
    ))
});

pub static HOME_WAVE: LazyLock<Arc<Image>> =
    LazyLock::new(|| embedded_jpeg(include_bytes!("../assets/home/wave.jpg")));

pub static MIX_ART: LazyLock<[Arc<Image>; 3]> = LazyLock::new(|| {
    [
        embedded_jpeg(include_bytes!("../assets/home/mix-1.jpg")),
        embedded_jpeg(include_bytes!("../assets/home/mix-2.jpg")),
        embedded_jpeg(include_bytes!("../assets/home/mix-3.jpg")),
    ]
});

fn embedded_jpeg(bytes: &[u8]) -> Arc<Image> {
    Arc::new(Image::from_bytes(ImageFormat::Jpeg, bytes.to_vec()))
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
                    static HTTP: LazyLock<ureq::Agent> = LazyLock::new(|| {
                        ureq::AgentBuilder::new()
                            .timeout(Duration::from_secs(6))
                            .build()
                    });
                    let url = if key.starts_with("https://") {
                        key.to_owned()
                    } else {
                        format!("https://i.ytimg.com/vi/{key}/default.jpg")
                    };
                    let mut data = Vec::new();
                    HTTP.get(&url)
                        .call()
                        .ok()?
                        .into_reader()
                        .take(2 * 1024 * 1024)
                        .read_to_end(&mut data)
                        .ok()?;
                    data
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

    pub fn preload_url(&mut self, url: &str, window: Option<&mut Window>, cx: &mut App) {
        if !url.is_empty() {
            let key = url.to_owned();
            self.touch(&key, window, cx);
            let _ = cx.fetch_asset::<Cover>(&key);
        }
    }

    pub fn preload_track(&mut self, t: &Track, window: Option<&mut Window>, cx: &mut App) {
        let key = if t.thumbnail.is_empty() {
            &t.id
        } else {
            &t.thumbnail
        };
        if !key.is_empty() {
            self.touch(key, window, cx);
            let _ = cx.fetch_asset::<Cover>(key);
        }
    }

    fn touch(&mut self, key: &String, window: Option<&mut Window>, cx: &mut App) {
        if let Some(i) = self.0.iter().position(|k| k == key) {
            self.0.remove(i);
        }
        self.0.push_back(key.clone());
        if self.0.len() > 128 {
            if let Some(old) = self.0.pop_front() {
                if let Some(window) = window
                    && let Some(Some(image)) = window.get_asset::<Cover>(&old, cx)
                {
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
        self.touch(key, Some(window), cx);
        window.use_asset::<Cover>(key, cx)
    }
}
