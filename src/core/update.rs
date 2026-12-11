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
const RELEASE_VERSION: Option<&str> = option_env!("SONA_RELEASE_VERSION");
const GITHUB_REPO: &str = "https://github.com/Rias216/sona-player";
const GITHUB_LATEST: &str = "https://api.github.com/repos/Rias216/sona-player/releases/latest";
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

fn mac_arch() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x86_64"
    }
}

fn package_name(version: &str) -> String {
    if cfg!(target_os = "macos") {
        let arch = mac_arch();
        format!("Sona-{version}-macos-{arch}.dmg")
    } else {
        format!("Sona-{version}-win64-setup.exe")
    }
}

fn github_manifest_name() -> &'static str {
    if cfg!(target_os = "macos") {
        if cfg!(target_arch = "aarch64") {
            "latest-macos-arm64.json"
        } else {
            "latest-macos-x86_64.json"
        }
    } else {
        "latest.json"
    }
}

fn is_github_feed(feed: &str) -> bool {
    feed.strip_prefix(GITHUB_REPO)
        .and_then(|path| path.strip_prefix("/releases/latest/download/"))
        == Some(github_manifest_name())
}

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    assets: Vec<GitHubAsset>,
}

#[derive(Deserialize)]
struct GitHubAsset {
    name: String,
    state: String,
    size: u64,
    digest: Option<String>,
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

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Release {
    pub version: String,
    url: Url,
    verification: Option<Verification>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Verification {
    size: u64,
    hash: [u8; 32],
}

impl Release {
    pub(crate) fn release_page(&self) -> Option<&str> {
        self.verification.is_none().then_some(self.url.as_str())
    }
}

pub(crate) struct Staged {
    pub release: Release,
    installer: TempPath,
    verification: Verification,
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
    Checked(Option<Release>),
    Progress(u8),
    Downloaded(Release, Result<Staged>),
}

pub(crate) fn enabled() -> bool {
    FEED_URL.is_some_and(|feed| {
        if is_github_feed(feed) {
            RELEASE_VERSION.is_some()
        } else {
            PUBLIC_KEY.is_some()
        }
    })
}

pub(crate) fn check(net: &NetClient) -> Result<Option<Release>> {
    let feed = FEED_URL.context("Missing update feed URL")?;
    if is_github_feed(feed) {
        let installed = RELEASE_VERSION.context("Missing installed release version")?;
        return check_github(net, installed, PUBLIC_KEY);
    }
    check_signed_feed(net, &Url::parse(feed)?)
}

fn check_github(
    net: &NetClient,
    installed: &str,
    public_key: Option<&str>,
) -> Result<Option<Release>> {
    let bytes = net.get_bytes(
        GITHUB_LATEST,
        &[
            ("accept", "application/vnd.github+json"),
            ("accept-encoding", "identity"),
            ("user-agent", "Sona"),
        ],
        1024 * 1024,
        Duration::from_secs(12),
    )?;
    let GitHubRelease { tag_name, assets } = serde_json::from_slice(&bytes)?;
    let version = tag_name.strip_prefix('v').unwrap_or(&tag_name);
    if version == installed {
        return Ok(None);
    }

    let name = package_name(version);
    let asset = assets
        .into_iter()
        .find(|asset| asset.state == "uploaded" && asset.name == name);
    let Some(asset) = asset else {
        return Ok(None);
    };
    let download = github_release_url("download", &tag_name, Some(&name))?;
    let verification = github_verification(net, &tag_name, &download, &asset, public_key);
    let (url, verification) = match verification {
        Ok(verification) => (download, Some(verification)),
        Err(error) => {
            crate::core::compatibility::append_log(&format!(
                "Update verification unavailable: {error:#}"
            ));
            (github_release_url("tag", &tag_name, None)?, None)
        }
    };
    Ok(Some(Release {
        version: version.to_owned(),
        url,
        verification,
    }))
}

fn github_release_url(action: &str, tag: &str, asset: Option<&str>) -> Result<Url> {
    let mut url = Url::parse(GITHUB_REPO)?;
    url.path_segments_mut()
        .map_err(|_| anyhow::anyhow!("Invalid GitHub repository URL"))?
        .extend(["releases", action, tag].into_iter().chain(asset));
    Ok(url)
}

fn github_verification(
    net: &NetClient,
    tag: &str,
    download: &Url,
    asset: &GitHubAsset,
    public_key: Option<&str>,
) -> Result<Verification> {
    ensure!(
        (1..=SETUP_LIMIT).contains(&asset.size),
        "Invalid update size"
    );
    let hex = asset
        .digest
        .as_deref()
        .and_then(|digest| digest.strip_prefix("sha256:"))
        .context("Missing GitHub update digest")?;
    ensure!(hex.len() == 64 && hex.is_ascii(), "Invalid update digest");
    let mut hash = [0; 32];
    for (index, byte) in hash.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * index..2 * index + 2], 16)?;
    }
    let verification = Verification {
        size: asset.size,
        hash,
    };
    if let Some(public_key) = public_key {
        let feed = github_release_url("download", tag, Some(github_manifest_name()))?;
        let manifest = read_signed_manifest(net, &feed, public_key)?
            .context("Missing signed manifest for GitHub release")?;
        ensure!(
            manifest.url.as_ref().is_none_or(|url| url == download)
                && manifest.verification()? == verification,
            "Signed manifest does not match the GitHub release asset"
        );
    }
    Ok(verification)
}

impl Manifest {
    fn verification(&self) -> Result<Verification> {
        ensure!(
            (1..=SETUP_LIMIT).contains(&self.size),
            "Invalid update size"
        );
        let hash = STANDARD
            .decode(&self.sha256)?
            .try_into()
            .map_err(|_| anyhow::anyhow!("Invalid update hash"))?;
        Ok(Verification {
            size: self.size,
            hash,
        })
    }
}

fn check_signed_feed(net: &NetClient, feed: &Url) -> Result<Option<Release>> {
    let public_key = PUBLIC_KEY.context("Missing update public key")?;
    ensure!(
        feed.scheme() == "https"
            || (feed.scheme() == "http" && feed.host_str() == Some("127.0.0.1")),
        "Invalid update feed scheme"
    );
    let Some(manifest) = read_signed_manifest(net, feed, public_key)? else {
        return Ok(None);
    };
    let version = Version::parse(&manifest.version)?;
    let installed = Version::parse(env!("CARGO_PKG_VERSION"))?;
    if !version.pre.is_empty() || !version.build.is_empty() || version <= installed {
        return Ok(None);
    }
    let verification = manifest.verification()?;
    let url = match manifest.url {
        Some(url) => url,
        None => feed.join(&package_name(&manifest.version))?,
    };
    ensure!(
        url.scheme() == "https" || (feed.scheme() == "http" && url.origin() == feed.origin()),
        "Invalid update download scheme"
    );
    Ok(Some(Release {
        version: manifest.version,
        url,
        verification: Some(verification),
    }))
}

fn read_signed_manifest(net: &NetClient, feed: &Url, public_key: &str) -> Result<Option<Manifest>> {
    let public_key = STANDARD.decode(public_key)?;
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

    Ok(Some(serde_json::from_slice(&payload)?))
}

pub(crate) fn download(
    net: &NetClient,
    release: Release,
    mut progress: impl FnMut(u8),
) -> Result<Staged> {
    let verification = release
        .verification
        .context("Update requires a browser download")?;
    let Verification { size, hash } = verification;
    let dir = crate::core::compatibility::data_dir()?.join("updates");
    fs::create_dir_all(&dir)?;
    remove_old_installers(&dir);
    let mut installer = tempfile::Builder::new()
        .prefix(SETUP_PREFIX)
        .suffix(PACKAGE_EXTENSION)
        .tempfile_in(&dir)?;
    let response = net.get_stream(release.url.as_str(), None)?;
    ensure!(
        response.status == 200 && response.content_length.is_none_or(|n| n == size),
        "Unexpected update download size"
    );
    let mut reader = response.reader.take(size + 1);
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
            downloaded <= size,
            "Update download is larger than expected"
        );
        let chunk = &buffer[..n];
        installer.write_all(chunk)?;
        hasher.update(chunk);
        let percent = (100 * downloaded / size) as u8;
        if percent != last_percent {
            progress(percent);
            last_percent = percent;
        }
    }
    ensure!(
        downloaded == size && hasher.finish().as_ref() == hash,
        "Update download failed verification"
    );
    installer.as_file().sync_all()?;
    Ok(Staged {
        release,
        installer: installer.into_temp_path(),
        verification,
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
        let mut reader = (&mut file).take(self.verification.size + 1);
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
            size == self.verification.size && hasher.finish().as_ref() == self.verification.hash,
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
