use std::ffi::CStr;

#[cfg(all(target_os = "android", feature = "android-trace"))]
#[link(name = "android")]
unsafe extern "C" {
    fn ATrace_isEnabled() -> bool;
    fn ATrace_beginSection(name: *const std::ffi::c_char);
    fn ATrace_endSection();
}

/// Ends a native Perfetto section on the thread that started it.
#[must_use]
pub struct Section {
    #[cfg(all(target_os = "android", feature = "android-trace"))]
    enabled: bool,
}

impl Section {
    /// Marks a synchronous span when Android tracing is enabled.
    #[inline]
    pub fn begin(_name: &'static CStr) -> Self {
        #[cfg(all(target_os = "android", feature = "android-trace"))]
        unsafe {
            let enabled = ATrace_isEnabled();
            if enabled {
                ATrace_beginSection(_name.as_ptr());
            }
            Self { enabled }
        }
        #[cfg(not(all(target_os = "android", feature = "android-trace")))]
        Self {}
    }
}

impl Drop for Section {
    fn drop(&mut self) {
        #[cfg(all(target_os = "android", feature = "android-trace"))]
        if self.enabled {
            unsafe { ATrace_endSection() };
        }
    }
}
