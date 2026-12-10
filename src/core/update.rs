use crate::core::network::{NetClient, StreamStatusError};
use anyhow::{Context as _, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::{digest, signature};
use semver::Version;
use serde::Deserialize;
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::Path,
    process::Command,
    time::Duration,
};
use tempfile::TempPath;
use url::Url;

#[cfg(target_os = "windows")]
use std::{os::windows::fs::OpenOptionsExt, path::PathBuf};

const FEED_URL: Option<&str> = option_env!("SONA_UPDATE_URL");
const PUBLIC_KEY: Option<&str> = option_env!("SONA_UPDATE_PUBLIC_KEY");
const MANIFEST_LIMIT: u64 = 8192;
const SETUP_LIMIT: u64 = 128 * 1024 * 1024;
const SETUP_PREFIX: &str = "sona-update-";
const PACKAGE_EXTENSION: &str = if cfg!(target_os = "macos") {
    ".dmg"
} else {
    ".exe"
};

pub(crate) const INSTALL_ACTION: &str = if cfg!(target_os = "macos") {
    "Open Disk Image"
} else {
    "Restart Sona"
};
pub(crate) const UPDATE_READY: &str = if cfg!(target_os = "macos") {
    "Update ready. Open the disk image from Notifications"
} else {
    "Update ready. Restart Sona from Notifications"
};

fn package_name(version: &Version) -> String {
    if cfg!(target_os = "macos") {
        let arch = if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "x86_64"
        };
        format!("Sona-{version}-macos-{arch}.dmg")
    } else {
        format!("Sona-{version}-win64-setup.exe")
    }
}

#[derive(Deserialize)]
struct SignedManifest {
    payload: String,
    signature: String,
}

#[derive(Deserialize)]
struct Manifest {
    version: String,
    size: u64,
    sha256: String,
    url: Option<Url>,
}

#[derive(Clone)]
pub(crate) struct Release {
    pub version: Version,
    url: Url,
    size: u64,
    hash: [u8; 32],
}

pub(crate) struct Staged {
    pub release: Release,
    installer: TempPath,
}

#[derive(Default)]
pub(crate) enum State {
    #[default]
    Idle,
    Available(Release),
    Downloading(u8),
    Ready(Staged),
    Failed(Release),
    Restarting,
}

pub(crate) enum Event {
    Available(Release),
    Progress(u8),
    Downloaded(Release, Result<Staged>),
}

pub(crate) fn enabled() -> bool {
    FEED_URL.is_some() && PUBLIC_KEY.is_some()
}

pub(crate) fn check(net: &NetClient) -> Result<Option<Release>> {
    let feed = Url::parse(FEED_URL.context("Missing update feed URL")?)?;
    let public_key = STANDARD.decode(PUBLIC_KEY.context("Missing update public key")?)?;
    ensure!(
        feed.scheme() == "https"
            || (feed.scheme() == "http" && feed.host_str() == Some("127.0.0.1")),
        "Invalid update feed scheme"
    );
    let response = match net.get_stream(feed.as_str(), None) {
        Ok(response) => response,
        Err(error)
            if error
                .downcast_ref::<StreamStatusError>()
                .is_some_and(|status| status.0 == http::StatusCode::NOT_FOUND) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error).context("Could not fetch update manifest"),
    };
    ensure!(
        response.status == 200,
        "Unexpected update manifest response"
    );
    let mut bytes = Vec::new();
    response
        .reader
        .take(MANIFEST_LIMIT + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MANIFEST_LIMIT,
        "Update manifest is too large"
    );
    let envelope: SignedManifest = serde_json::from_slice(&bytes)?;
    let payload = STANDARD.decode(envelope.payload)?;
    signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_FIXED, public_key)
        .verify(&payload, &STANDARD.decode(envelope.signature)?)
        .map_err(|_| anyhow::anyhow!("Update manifest signature is invalid"))?;

    let Manifest {
        version,
        size,
        sha256,
        url,
    } = serde_json::from_slice(&payload)?;
    let version = Version::parse(&version)?;
    let installed = Version::parse(env!("CARGO_PKG_VERSION"))?;
    if !version.pre.is_empty() || !version.build.is_empty() || version <= installed {
        return Ok(None);
    }
    ensure!((1..=SETUP_LIMIT).contains(&size), "Invalid update size");
    let hash = STANDARD
        .decode(sha256)?
        .try_into()
        .map_err(|_| anyhow::anyhow!("Invalid update hash"))?;
    let url = match url {
        Some(url) => url,
        None => feed.join(&package_name(&version))?,
    };
    ensure!(
        url.scheme() == "https" || (feed.scheme() == "http" && url.origin() == feed.origin()),
        "Invalid update download scheme"
    );
    Ok(Some(Release {
        version,
        url,
        size,
        hash,
    }))
}

pub(crate) fn download(
    net: &NetClient,
    release: Release,
    mut progress: impl FnMut(u8),
) -> Result<Staged> {
    let dir = crate::core::compatibility::data_dir()?.join("updates");
    fs::create_dir_all(&dir)?;
    remove_old_installers(&dir);
    let mut installer = tempfile::Builder::new()
        .prefix(SETUP_PREFIX)
        .suffix(PACKAGE_EXTENSION)
        .tempfile_in(&dir)?;
    let response = net.get_stream(release.url.as_str(), None)?;
    ensure!(
        response.status == 200 && response.content_length.is_none_or(|n| n == release.size),
        "Unexpected update download size"
    );
    let mut reader = response.reader.take(release.size + 1);
    let mut hasher = digest::Context::new(&digest::SHA256);
    let mut downloaded = 0;
    let mut last_percent = 0;
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let n = reader.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        downloaded += n as u64;
        ensure!(
            downloaded <= release.size,
            "Update download is larger than expected"
        );
        let chunk = &buffer[..n];
        installer.write_all(chunk)?;
        hasher.update(chunk);
        let percent = (100 * downloaded / release.size) as u8;
        if percent != last_percent {
            progress(percent);
            last_percent = percent;
        }
    }
    ensure!(
        downloaded == release.size && hasher.finish().as_ref() == release.hash,
        "Update download failed verification"
    );
    installer.as_file().sync_all()?;
    Ok(Staged {
        release,
        installer: installer.into_temp_path(),
    })
}

fn remove_old_installers(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(SETUP_PREFIX)
            && name.ends_with(PACKAGE_EXTENSION)
            && entry
                .metadata()
                .ok()
                .and_then(|meta| meta.modified().ok())
                .and_then(|time| time.elapsed().ok())
                .is_some_and(|age| age > Duration::from_secs(7 * 24 * 60 * 60))
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

impl Staged {
    fn verified_file(&self) -> Result<File> {
        let mut options = OpenOptions::new();
        options.read(true);
        // Deny writes and deletes through process creation on Windows.
        #[cfg(target_os = "windows")]
        options.share_mode(1);
        let mut file = options.open(&self.installer)?;
        let mut hasher = digest::Context::new(&digest::SHA256);
        let mut reader = (&mut file).take(self.release.size + 1);
        let mut buffer = vec![0; 64 * 1024];
        let mut size = 0;
        loop {
            let n = reader.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            size += n as u64;
            hasher.update(&buffer[..n]);
        }
        ensure!(
            size == self.release.size && hasher.finish().as_ref() == self.release.hash,
            "Staged update failed verification"
        );
        Ok(file)
    }

    #[cfg(target_os = "windows")]
    pub fn launch(&mut self) -> Result<()> {
        let executable = std::env::current_exe()?;
        ensure!(
            executable
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("sona.exe")),
            "The running application must be named sona.exe"
        );
        let folder = executable.parent().context("Sona folder is missing")?;
        let log = crate::core::compatibility::log_path()
            .context("Sona log location is missing")?
            .with_file_name("update-setup.log");
        if let Some(parent) = log.parent() {
            fs::create_dir_all(parent)?;
        }

        let _verified = self.verified_file()?;
        Command::new(Path::new(&self.installer))
            .arg("/VERYSILENT")
            .arg("/SP-")
            .arg("/NORESTART")
            .arg("/NOCLOSEAPPLICATIONS")
            .arg(format!("/SONAUPDATE={}", std::process::id()))
            .arg(path_argument("/DIR=", folder))
            .arg(path_argument("/LOG=", &log))
            .spawn()
            .context("Could not start Sona Setup")?;
        self.installer.disable_cleanup(true);
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub fn launch(&mut self) -> Result<()> {
        let _verified = self.verified_file()?;
        let status = Command::new("/usr/bin/open")
            .arg(Path::new(&self.installer))
            .status()
            .context("Could not open the Sona disk image")?;
        ensure!(status.success(), "Could not open the Sona disk image");
        self.installer.disable_cleanup(true);
        Ok(())
    }
}

#[cfg(target_os = "windows")]
fn path_argument(prefix: &str, path: &Path) -> PathBuf {
    let mut argument = std::ffi::OsString::from(prefix);
    argument.push(path);
    PathBuf::from(argument)
}
