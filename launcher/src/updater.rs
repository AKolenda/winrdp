// SPDX-License-Identifier: AGPL-3.0-only
//! Official amd64 Debian releases. The launcher can request a version, never
//! supply the privileged installer with a file, a URL or a checksum.
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use reqwest::{Client, redirect::Policy};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};

pub const LAUNCHER: &str = "/usr/lib/winrdp-next/bin/winrdp-next";
const LATEST: &str = "https://api.github.com/repos/AKolenda/winrdp/releases/latest";
const DOWNLOAD: &str = "https://github.com/AKolenda/winrdp/releases/download";
const INSTALL: &str = "--install-update";

pub fn packaged() -> bool {
    cfg!(target_arch = "x86_64") && std::env::current_exe().is_ok_and(|path| path == Path::new(LAUNCHER))
}

#[derive(Deserialize)]
struct Metadata {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: usize,
    digest: Option<String>,
}

struct Release {
    version: Version,
    asset: Asset,
}

async fn fetch(url: &str, limit: usize, timeout: u64) -> Result<Vec<u8>> {
    let metadata = url == LATEST;
    let client = Client::builder()
        .user_agent(concat!("winrdp-next/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(timeout))
        .redirect(Policy::custom(move |attempt| {
            let url = attempt.url();
            if !metadata
                && attempt.previous().len() < 5
                && url.scheme() == "https"
                && url.port().is_none()
                && matches!(
                    url.host_str(),
                    Some("github.com" | "release-assets.githubusercontent.com" | "objects.githubusercontent.com")
                )
            {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()?;
    let mut response = client.get(url).send().await?;
    ensure!(response.status() == 200, "GitHub returned {}", response.status());
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(data.len() + chunk.len() <= limit, "Oversized release response");
        data.extend_from_slice(&chunk);
    }
    Ok(data)
}

async fn latest() -> Result<Release> {
    // Use the same TLS provider as the session process in workspace builds.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let meta: Metadata = serde_json::from_slice(&fetch(LATEST, 1024 * 1024, 20).await?)?;
    let version = Version::parse(meta.tag_name.strip_prefix('v').context("Expected a release tag")?)?;
    ensure!(
        !meta.draft && !meta.prerelease && version.pre.is_empty() && version.build.is_empty(),
        "Expected a stable release"
    );
    let name = format!("winrdp-next_{version}_amd64.deb");
    let asset = meta
        .assets
        .into_iter()
        .find(|a| a.name == name)
        .context("Missing Debian installer")?;
    ensure!((1..=100 * 1024 * 1024).contains(&asset.size), "Invalid installer size");
    let digest = asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .context("Missing SHA-256")?;
    ensure!(
        digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid SHA-256"
    );
    Ok(Release { version, asset })
}

pub async fn check() -> Result<Version, String> {
    latest().await.map(|r| r.version).map_err(|e| {
        eprintln!("Update check failed: {e:#}");
        "Couldn’t check GitHub. Try again later.".into()
    })
}

pub fn request_install(version: &Version) -> Result<(), String> {
    let status = Command::new("/usr/bin/pkexec")
        .args(["--disable-internal-agent", LAUNCHER, INSTALL, &version.to_string()])
        .status()
        .map_err(|_| "Couldn’t start the system installer.")?;
    match status.code() {
        Some(0) => Ok(()),
        Some(126) => Err("Installation canceled.".into()),
        Some(127) => Err("Administrator approval is required.".into()),
        _ => Err("Update failed. Check for updates and try again.".into()),
    }
}

/// Run before initializing the GUI. Re-read GitHub metadata after approval,
/// and keep the verified package in a private directory through the apt call.
pub fn installer_command() -> Option<Result<()>> {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some(INSTALL) {
        return None;
    }
    Some(install(&args.next().unwrap_or_default()))
}

fn install(requested: &str) -> Result<()> {
    ensure!(packaged(), "Use the installed Debian package");
    let installed = Command::new("/usr/bin/dpkg-query")
        .args(["-W", "-f=${Status} ${Version} ${Architecture}", "winrdp-next"])
        .output()?;
    let current = env!("CARGO_PKG_VERSION");
    // Packages write a prerelease with a tilde: 0.10.0-rc.1 is 0.10.0~rc.1 to dpkg.
    let packaged_as = current.replacen('-', "~", 1);
    ensure!(
        installed.status.success()
            && installed.stdout == format!("install ok installed {packaged_as} amd64").as_bytes(),
        "Restart the installed launcher"
    );
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let Release { version, asset } = runtime.block_on(latest())?;
    ensure!(
        version > Version::parse(current)? && requested == version.to_string(),
        "Release changed"
    );
    let url = format!("{DOWNLOAD}/v{version}/{}", asset.name);
    let data = runtime.block_on(fetch(&url, asset.size, 180))?;
    ensure!(
        data.len() == asset.size && asset.digest == Some(format!("sha256:{:x}", Sha256::digest(&data))),
        "Installer verification failed"
    );
    let dir = tempfile::Builder::new()
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir_in("/var/tmp")?;
    let package = dir.path().join(asset.name);
    std::fs::write(&package, data)?;
    let fields = Command::new("/usr/bin/dpkg-deb")
        .args(["--show", "--showformat=${Package} ${Version} ${Architecture}"])
        .arg(&package)
        .output()?;
    ensure!(
        fields.status.success() && fields.stdout == format!("winrdp-next {version} amd64").as_bytes(),
        "Unexpected package contents"
    );
    let status = Command::new("/usr/bin/apt-get")
        .args(["--yes", "--no-remove", "install"])
        .arg(package)
        .status()?;
    ensure!(status.success(), "apt could not install Win RDP");
    Ok(())
}
