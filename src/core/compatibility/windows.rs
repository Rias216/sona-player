use super::{asset_info, data_dir, data_dir_info, push, tls_info};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{env, fs, io::Write, mem::size_of, path::PathBuf};
use windows::{
    Wdk::System::SystemServices::RtlGetVersion,
    Win32::{
        Foundation::{FreeLibrary, HMODULE},
        Graphics::{
            Direct3D::{
                D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_10_1,
                D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
            },
            Direct3D11::{
                D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_FEATURE_D3D10_X_HARDWARE_OPTIONS,
                D3D11_FEATURE_DATA_D3D10_X_HARDWARE_OPTIONS, D3D11_SDK_VERSION, D3D11CreateDevice,
                ID3D11Device,
            },
            Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter1, IDXGIFactory6},
        },
        Media::Audio::{IMMDeviceEnumerator, MMDeviceEnumerator, eMultimedia, eRender},
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
            Console::{ATTACH_PARENT_PROCESS, AttachConsole},
            LibraryLoader::{
                GetModuleHandleW, LOAD_LIBRARY_AS_DATAFILE, LOAD_LIBRARY_SEARCH_SYSTEM32,
                LoadLibraryExW,
            },
            SystemInformation::OSVERSIONINFOW,
        },
    },
    core::{Interface, PCWSTR},
};

const MIN_WINDOWS_BUILD: u32 = 17134; // Windows 10 1803 (upstream GPUI uses IDXGIFactory6)

pub(super) fn collect(installer_check: bool) -> Value {
    let mut checks = Vec::new();
    let mut ok = true;

    let os = os_info();
    let os_ok = os["build"]
        .as_u64()
        .is_some_and(|build| build >= MIN_WINDOWS_BUILD as u64);
    push(
        &mut checks,
        &mut ok,
        "windows_version",
        if os_ok { "pass" } else { "fail" },
        format!(
            "Windows {}.{} build {}{}",
            os["major"].as_u64().unwrap_or(0),
            os["minor"].as_u64().unwrap_or(0),
            os["build"].as_u64().unwrap_or(0),
            os["display"].as_str().unwrap_or("")
        ),
    );

    let cpu = cpu_info();
    push(
        &mut checks,
        &mut ok,
        "cpu_baseline",
        "pass",
        format!(
            "{}; SSE2={} AVX={} AVX2={}",
            env::consts::ARCH,
            cpu["sse2"],
            cpu["avx"],
            cpu["avx2"]
        ),
    );

    let (dlls, dlls_ok, dlls_detail) = dll_info();
    push(
        &mut checks,
        &mut ok,
        "system_dlls",
        if dlls_ok { "pass" } else { "fail" },
        dlls_detail,
    );

    let mf_result = crate::playback::engine::check_aac_decoder();
    let mf_ok = mf_result.is_ok();
    push(
        &mut checks,
        &mut ok,
        "media_foundation",
        if mf_ok {
            "pass"
        } else if !installer_check && env::var_os("SONA_COMPAT_ALLOW_NO_MEDIA").is_some() {
            "warn"
        } else {
            "fail"
        },
        if mf_ok {
            "Media Foundation startup and AAC decoder activation succeeded".into()
        } else {
            format!("AAC playback unavailable: {}", mf_result.unwrap_err())
        },
    );

    let (gpu, gpu_ok, gpu_detail) = gpu_info();
    let allow_no_gpu = !installer_check && env::var_os("SONA_COMPAT_ALLOW_NO_GPU").is_some();
    push(
        &mut checks,
        &mut ok,
        "direct3d",
        if gpu_ok {
            "pass"
        } else if allow_no_gpu {
            "warn"
        } else {
            "fail"
        },
        gpu_detail,
    );

    let (audio_ok, audio_detail) = audio_info();
    let allow_no_audio = installer_check || env::var_os("SONA_COMPAT_ALLOW_NO_AUDIO").is_some();
    push(
        &mut checks,
        &mut ok,
        "audio_endpoint",
        if audio_ok {
            "pass"
        } else if allow_no_audio {
            "warn"
        } else {
            "fail"
        },
        audio_detail.clone(),
    );

    let (data_ok, data_detail) = data_dir_info();
    push(
        &mut checks,
        &mut ok,
        "data_directory",
        if data_ok { "pass" } else { "fail" },
        data_detail,
    );

    let (tls_ok, tls_detail) = tls_info();
    push(
        &mut checks,
        &mut ok,
        "tls",
        if tls_ok { "pass" } else { "fail" },
        tls_detail,
    );

    let (assets_ok, assets_detail) = asset_info();
    push(
        &mut checks,
        &mut ok,
        "bundled_assets",
        if assets_ok { "pass" } else { "fail" },
        assets_detail,
    );

    json!({
        "ok": ok,
        "application": {
            "name": "Sona",
            "version": env!("CARGO_PKG_VERSION"),
            "architecture": env::consts::ARCH,
            "executable": env::current_exe().ok(),
        },
        "os": os,
        "cpu": cpu,
        "system_dlls": dlls,
        "gpu": gpu,
        "audio": {
            "available": audio_ok,
            "detail": audio_detail,
        },
        "data_dir": {
            "path": data_dir().ok(),
            "writable": data_ok,
        },
        "checks": checks,
    })
}

fn os_info() -> Value {
    let mut version = OSVERSIONINFOW {
        dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    let status = unsafe { RtlGetVersion(&mut version) };
    if status.0 < 0 {
        return json!({"build": 0, "major": 0, "minor": 0, "display": " (RtlGetVersion failed)"});
    }
    let display = if version.dwBuildNumber >= 22000 {
        " (Windows 11)"
    } else {
        " (Windows 10)"
    };
    json!({
        "major": version.dwMajorVersion,
        "minor": version.dwMinorVersion,
        "build": version.dwBuildNumber,
        "platform": version.dwPlatformId,
        "display": display,
    })
}

fn cpu_info() -> Value {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        json!({
            "sse2": std::arch::is_x86_feature_detected!("sse2"),
            "sse4_1": std::arch::is_x86_feature_detected!("sse4.1"),
            "avx": std::arch::is_x86_feature_detected!("avx"),
            "avx2": std::arch::is_x86_feature_detected!("avx2"),
            "fma": std::arch::is_x86_feature_detected!("fma"),
            "popcnt": std::arch::is_x86_feature_detected!("popcnt"),
        })
    }
    #[cfg(target_arch = "aarch64")]
    {
        json!({"neon": true})
    }
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64")))]
    {
        json!({})
    }
}

fn dll_info() -> (Value, bool, String) {
    // DLLs loaded at process start or needed for core playback.
    let required = [
        "d3d11.dll",
        "dxgi.dll",
        "dcomp.dll",
        "dwrite.dll",
        "icuuc.dll",
        "avrt.dll",
        "bcryptprimitives.dll",
        "comctl32.dll",
    ];
    // Not part of Windows; after static CRT linking none of these may be
    // loaded into the process.  GetModuleHandleW is the authoritative check:
    // a dynamic-CRT executable would have loaded them during startup.
    let forbidden = [
        "VCRUNTIME140.dll",
        "VCRUNTIME140_1.dll",
        "MSVCP140.dll",
        "MSVCP140_1.dll",
        "MSVCP140_2.dll",
        "CONCRT140.dll",
    ];
    // Media Foundation is delay-loaded; absence must not prevent UI startup.
    let optional = ["mfplat.dll"];

    let mut entries = serde_json::Map::new();
    let mut ok = true;
    let mut missing = Vec::new();
    for name in required {
        let present = module_available(name);
        entries.insert(name.into(), json!(present));
        if !present {
            ok = false;
            missing.push(name);
        }
    }
    let mut forbidden_present = Vec::new();
    for name in forbidden {
        let loaded = module_loaded(name);
        entries.insert(name.into(), json!(loaded));
        if loaded {
            forbidden_present.push(name);
        }
    }
    for name in optional {
        let present = module_available(name);
        entries.insert(name.into(), json!(present));
    }

    let mut detail = if missing.is_empty() {
        "required system DLLs present".to_string()
    } else {
        format!("missing required DLLs: {}", missing.join(", "))
    };
    if !forbidden_present.is_empty() {
        ok = false;
        detail.push_str(&format!(
            "; redistributable runtime DLLs loaded at startup: {}",
            forbidden_present.join(", ")
        ));
    }
    (Value::Object(entries), ok, detail)
}

fn module_available(name: &str) -> bool {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        match LoadLibraryExW(
            PCWSTR::from_raw(wide.as_ptr()),
            None,
            LOAD_LIBRARY_AS_DATAFILE | LOAD_LIBRARY_SEARCH_SYSTEM32,
        ) {
            Ok(handle) => {
                let _ = FreeLibrary(handle);
                true
            }
            Err(_) => false,
        }
    }
}

fn module_loaded(name: &str) -> bool {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe { GetModuleHandleW(PCWSTR::from_raw(wide.as_ptr())).is_ok() }
}

fn gpu_info() -> (Value, bool, String) {
    unsafe {
        let factory: IDXGIFactory6 = match CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS::default())
        {
            Ok(factory) => factory,
            Err(error) => {
                return (
                    json!({"adapters": [], "error": error.to_string()}),
                    false,
                    format!("CreateDXGIFactory2 failed: {error}"),
                );
            }
        };

        let mut adapters = Vec::new();
        let mut best = None;
        for index in 0u32.. {
            let adapter: IDXGIAdapter1 = match factory.EnumAdapters(index) {
                Ok(adapter) => match adapter.cast() {
                    Ok(adapter) => adapter,
                    Err(_) => break,
                },
                Err(_) => break,
            };
            let desc = adapter.GetDesc1().ok();
            let name = desc
                .as_ref()
                .map(|desc| {
                    String::from_utf16_lossy(&desc.Description)
                        .trim_end_matches('\0')
                        .to_string()
                })
                .unwrap_or_else(|| format!("adapter {index}"));

            let mut device: Option<ID3D11Device> = None;
            let mut feature_level = D3D_FEATURE_LEVEL::default();
            let result = D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[
                    D3D_FEATURE_LEVEL_11_1,
                    D3D_FEATURE_LEVEL_11_0,
                    D3D_FEATURE_LEVEL_10_1,
                ]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                Some(&mut feature_level),
                None,
            );

            let mut compute = false;
            let mut error = None;
            match result {
                Ok(()) => {
                    if let Some(device) = device {
                        let mut data = D3D11_FEATURE_DATA_D3D10_X_HARDWARE_OPTIONS::default();
                        if device
                            .CheckFeatureSupport(
                                D3D11_FEATURE_D3D10_X_HARDWARE_OPTIONS,
                                &mut data as *mut _ as _,
                                size_of::<D3D11_FEATURE_DATA_D3D10_X_HARDWARE_OPTIONS>() as u32,
                            )
                            .is_ok()
                        {
                            compute = data
                                .ComputeShaders_Plus_RawAndStructuredBuffers_Via_Shader_4_x
                                .as_bool();
                        }
                    }
                }
                Err(ref err) => error = Some(err.to_string()),
            }

            let level = feature_level_name(feature_level);
            let works = result.is_ok() && compute;
            adapters.push(json!({
                "name": name,
                "vendor_id": desc.as_ref().map(|desc| desc.VendorId),
                "device_id": desc.as_ref().map(|desc| desc.DeviceId),
                "feature_level": level,
                "compute": compute,
                "error": error,
            }));
            // Match upstream GPUI: use the first enumerated adapter that passes.
            if works && best.is_none() {
                best = Some((name.clone(), level));
            }
        }

        let ok = best.is_some();
        let detail = match &best {
            Some((name, level)) => format!("usable adapter: {name} (feature level {level})"),
            None => {
                "no enumerated adapter supports Direct3D 11 feature level 10.1 with compute/structured buffers; install the GPU manufacturer's Windows driver"
                    .into()
            }
        };
        (
            json!({
                "adapters": adapters,
                "selected": best.map(|(name, level)| json!({"name": name, "feature_level": level})),
            }),
            ok,
            detail,
        )
    }
}

fn feature_level_name(level: D3D_FEATURE_LEVEL) -> &'static str {
    match level {
        D3D_FEATURE_LEVEL_11_1 => "11_1",
        D3D_FEATURE_LEVEL_11_0 => "11_0",
        D3D_FEATURE_LEVEL_10_1 => "10_1",
        _ => "unknown",
    }
}

fn audio_info() -> (bool, String) {
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let result = unsafe {
        let enumerator: Result<IMMDeviceEnumerator, _> =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER);
        enumerator.and_then(|enumerator| {
            enumerator
                .GetDefaultAudioEndpoint(eRender, eMultimedia)
                .map(|_| ())
        })
    };
    match result {
        Ok(()) => (true, "default render endpoint available".into()),
        Err(error) => (false, format!("no default audio render endpoint: {error}")),
    }
}

pub fn emit_console(text: &str) {
    unsafe {
        if AttachConsole(ATTACH_PARENT_PROCESS).is_ok()
            && let Ok(mut out) = fs::OpenOptions::new().write(true).open("CONOUT$")
        {
            let _ = out.write_all(b"\r\n");
            let _ = out.write_all(text.as_bytes());
            let _ = out.write_all(b"\r\n");
        }
    }
}

pub(super) fn default_data_dir() -> Result<PathBuf> {
    let local = env::var_os("LOCALAPPDATA").context("LOCALAPPDATA is missing")?;
    Ok(PathBuf::from(local).join("Sona"))
}
