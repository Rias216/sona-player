use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

fn find_rc(arch: &str) -> Option<PathBuf> {
    let sdk_arch = match arch {
        "x86" => "x86",
        "aarch64" => "arm64",
        _ => "x64",
    };
    let kits_bin = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if let Ok(entries) = fs::read_dir(kits_bin) {
        let mut versions: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.join(sdk_arch).join("rc.exe").is_file())
            .collect();
        versions.sort();
        if let Some(latest) = versions.pop() {
            return Some(latest.join(sdk_arch).join("rc.exe"));
        }
    }
    for candidate in ["rc.exe", "llvm-rc.exe"] {
        if Command::new(candidate).arg("/?").output().is_ok() {
            return Some(PathBuf::from(candidate));
        }
    }
    None
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/sona.ico");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let ico_path = manifest_dir.join("assets").join("sona.ico");
    let rc_path = out_dir.join("sona.rc");
    let res_path = out_dir.join("sona.res");

    let ico_escaped = ico_path.to_string_lossy().replace('\\', "/");
    fs::write(&rc_path, format!("1 ICON \"{ico_escaped}\"\n")).expect("write sona.rc");

    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let rc = find_rc(&arch).expect("Windows resource compiler (rc.exe or llvm-rc.exe) not found");
    let status = Command::new(&rc)
        .args(["/nologo", "/fo"])
        .arg(&res_path)
        .arg(&rc_path)
        .status()
        .expect("run resource compiler");
    assert!(status.success(), "resource compiler failed: {status}");

    println!("cargo:rustc-link-arg-bin=sona={}", res_path.display());
}
