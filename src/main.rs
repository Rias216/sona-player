#![windows_subsystem = "windows"]

macro_rules! profile_scope {
    ($name:literal) => {
        #[cfg(feature = "profiling")]
        let _span = {
            static SITE: crate::core::profiling::Site =
                crate::core::profiling::Site::new(concat!(module_path!(), "::", $name));
            SITE.enter()
        };
    };
}

mod core;
mod library;
mod mixes;
mod playback;
mod social;
mod ui;

fn main() {
    core::launch();
}
