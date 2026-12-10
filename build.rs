use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

/// Locate the Windows resource compiler.  Release builders are not always
/// launched from a Developer Command Prompt, so look in the SDK installation
/// directories and honour the standard environment variables before falling
/// back to PATH.
fn find_rc(arch: &str) -> Option<PathBuf> {
    if let Some(rc) = env::var_os("RC") {
        let rc = PathBuf::from(rc);
        if rc.is_file() {
            return Some(rc);
        }
    }

    let sdk_arch = match arch {
        "x86" => "x86",
        "aarch64" => "arm64",
        _ => "x64",
    };

    let mut roots = Vec::new();
    if let Some(dir) = env::var_os("WindowsSdkDir") {
        roots.push(PathBuf::from(dir).join("bin"));
    }
    for var in ["ProgramFiles(x86)", "ProgramFiles", "ProgramW6432"] {
        if let Some(dir) = env::var_os(var) {
            let dir = PathBuf::from(dir).join("Windows Kits");
            roots.push(dir.join("10").join("bin"));
            roots.push(dir.join("8.1").join("bin"));
        }
    }

    let mut current: Vec<PathBuf> = Vec::new();
    let mut legacy: Vec<PathBuf> = Vec::new();
    for root in roots {
        if let Ok(entries) = fs::read_dir(&root) {
            for entry in entries.flatten() {
                let path = entry.path();
                // Windows 10+ SDKs have bin/<version>/<arch>/rc.exe.
                let versioned = path.join(sdk_arch).join("rc.exe");
                if versioned.is_file() {
                    current.push(versioned);
                }
                // Windows 8.1 SDK has bin/<arch>/rc.exe directly.
                if path.file_name().and_then(|name| name.to_str()) == Some(sdk_arch) {
                    let direct = path.join("rc.exe");
                    if direct.is_file() {
                        legacy.push(direct);
                    }
                }
            }
        }
    }
    // Prefer the newest Windows 10/11 SDK over any 8.1 installation.
    for mut candidates in [current, legacy] {
        candidates.sort();
        if let Some(latest) = candidates.pop() {
            return Some(latest);
        }
    }

    for candidate in ["rc.exe", "llvm-rc.exe"] {
        if Command::new(candidate).arg("/?").output().is_ok() {
            return Some(PathBuf::from(candidate));
        }
    }
    None
}

fn version_quad(version: &str) -> (u16, u16, u16, u16) {
    let mut parts = version
        .split(['.', '-', '+'])
        .map(|part| part.parse::<u16>().unwrap_or(0));
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    for key in [
        "RC",
        "WindowsSdkDir",
        "SONA_SKIP_RESOURCES",
        "SONA_RELEASE_VERSION",
    ] {
        println!("cargo:rerun-if-env-changed={key}");
    }
    println!("cargo:rerun-if-changed=assets/sona.ico");
    println!("cargo:rerun-if-changed=assets/sona.manifest");
    println!("cargo:rerun-if-changed=assets/fonts");
    println!("cargo:rerun-if-changed=assets/covers");
    println!("cargo:rerun-if-changed=assets/home");
    println!("cargo:rerun-if-changed=assets/night-drive.json");
    println!("cargo:rerun-if-changed=assets/home-tracks.json");
    println!("cargo:rerun-if-changed=assets/logo.svg");

    match env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("windows") => windows_resources(),
        #[cfg(target_os = "macos")]
        Ok("macos") => macos_platform(),
        _ => {}
    }
}

fn windows_resources() {
    // The MSVC resource compiler embeds the icon, manifest and version.
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        println!("cargo:warning=skipping Windows resources for non-MSVC target");
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let ico_path = manifest_dir.join("assets").join("sona.ico");
    let manifest_path = manifest_dir.join("assets").join("sona.manifest");
    let rc_path = out_dir.join("sona.rc");
    let res_path = out_dir.join("sona.res");

    let version = env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION");
    let (major, minor, patch, build) = version_quad(&version);
    let version = env::var("SONA_RELEASE_VERSION").unwrap_or(version);
    let escaped = |path: &Path| path.to_string_lossy().replace('\\', "/");

    let rc = format!(
        r#"1 ICON "{icon}"
1 24 "{manifest}"
1 VERSIONINFO
FILEVERSION {major},{minor},{patch},{build}
PRODUCTVERSION {major},{minor},{patch},{build}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "CompanyName", "Sona"
            VALUE "FileDescription", "Sona music player"
            VALUE "FileVersion", "{version}"
            VALUE "InternalName", "sona"
            VALUE "OriginalFilename", "sona.exe"
            VALUE "ProductName", "Sona"
            VALUE "ProductVersion", "{version}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x409, 1200
    END
END
"#,
        icon = escaped(&ico_path),
        manifest = escaped(&manifest_path),
    );
    fs::write(&rc_path, rc).expect("write sona.rc");

    let arch = env::var("HOST").unwrap_or_default();
    let arch = arch.split('-').next().unwrap_or("x86_64");
    let rc = match find_rc(arch) {
        Some(rc) => rc,
        None => {
            // A debug build without the SDK is still useful.  A release build
            // without the manifest/icon resource is not shippable, so make
            // that failure explicit unless the caller opts out.
            let release = env::var("PROFILE").as_deref() == Ok("release");
            if release && env::var_os("SONA_SKIP_RESOURCES").is_none() {
                panic!(
                    "Windows resource compiler (rc.exe or llvm-rc.exe) not found. \
                     Install the Windows SDK or run from a Developer Command Prompt. \
                     Set SONA_SKIP_RESOURCES=1 to build without an icon/manifest."
                );
            }
            println!(
                "cargo:warning=resource compiler not found; skipping icon, manifest and version resource"
            );
            return;
        }
    };
    let status = Command::new(&rc)
        .args(["/nologo", "/fo"])
        .arg(&res_path)
        .arg(&rc_path)
        .status()
        .expect("run resource compiler");
    assert!(status.success(), "resource compiler failed: {status}");

    println!("cargo:rustc-link-arg-bin=sona={}", res_path.display());

    // Media Foundation is an optional Windows component (absent on Windows N
    // editions without the Media Feature Pack).  The UI can start without it;
    // playback reports a clear error instead of the process failing to load.
    // engine.rs preloads mfplat.dll from System32 before the first call, so a
    // missing component is detected without invoking the delay-load failure
    // path.
    println!("cargo:rustc-link-arg=/DELAYLOAD:mfplat.dll");
    println!("cargo:rustc-link-lib=delayimp");
}

#[cfg(target_os = "macos")]
fn macos_platform() {
    for source in ["src/core/macos.m", "src/playback/engine/macos.c"] {
        println!("cargo:rerun-if-changed={source}");
    }
    cc::Build::new()
        .file("src/core/macos.m")
        .flag("-fobjc-arc")
        .compile("sona_appkit");
    cc::Build::new()
        .file("src/playback/engine/macos.c")
        .compile("sona_core_audio");
    for framework in [
        "AppKit",
        "AudioToolbox",
        "AVFoundation",
        "CoreAudio",
        "CoreFoundation",
        "CoreMedia",
        "Metal",
        "Security",
    ] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
}
