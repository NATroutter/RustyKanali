//! Downloads and runs the installer of a newer release.
//!
//! Only the installed copy on Windows updates itself. A portable copy and the
//! Linux packages show the release page instead, and on Linux the package
//! manager installs the update.

use std::fs::{self, File};
use std::path::PathBuf;
use std::time::Duration;

use crate::download::{self, DownloadProgress, Limits, split_url};
use crate::error::{Context, Result};

/// A release asset as the GitHub API lists it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct Asset {
    pub name: String,
    pub browser_download_url: String,
    /// `sha256:<hex>` for assets uploaded since GitHub started hashing them.
    #[serde(default)]
    pub digest: Option<String>,
}

/// The installer of a release for this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installer {
    pub name: String,
    pub url: String,
    /// The SHA-256 that GitHub reports for the asset.
    pub sha256: Option<String>,
    /// The published `.sha256` file, used when GitHub reports no digest.
    pub checksum_url: Option<String>,
}

/// A release newer than this build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub installer: Option<Installer>,
}

const ARCHITECTURE: &str = if cfg!(target_arch = "aarch64") {
    "arm64"
} else {
    "x64"
};

const INSTALLER_LIMITS: Limits = Limits {
    // The installer is about 10 MB.
    size: 256 * 1024 * 1024,
    deadline: Duration::from_secs(10 * 60),
    timeout: Duration::from_secs(30),
};

const CHECKSUM_LIMITS: Limits = Limits {
    size: 4 * 1024,
    deadline: Duration::from_secs(60),
    timeout: Duration::from_secs(30),
};

fn sha256(text: &str) -> Option<String> {
    let text = text.trim().to_ascii_lowercase();
    (text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_hexdigit())).then_some(text)
}

/// Finds the MSI for this computer among the assets of `version`.
pub fn find_installer(version: &str, assets: &[Asset]) -> Option<Installer> {
    let name = format!("RustyKanali-{version}-{ARCHITECTURE}.msi");
    let asset = assets.iter().find(|asset| asset.name == name)?;
    split_url(&asset.browser_download_url)?;
    let sha256 = asset
        .digest
        .as_deref()
        .and_then(|digest| digest.strip_prefix("sha256:"))
        .and_then(sha256);
    let checksum_name = format!("{name}.sha256");
    let checksum_url = assets
        .iter()
        .find(|asset| asset.name == checksum_name)
        .map(|asset| asset.browser_download_url.clone())
        .filter(|url| split_url(url).is_some());
    (sha256.is_some() || checksum_url.is_some()).then(|| Installer {
        name,
        url: asset.browser_download_url.clone(),
        sha256,
        checksum_url,
    })
}

/// Whether this copy can install updates itself.
pub fn can_install() -> bool {
    #[cfg(windows)]
    return crate::service::runs_installed_executable();
    #[cfg(not(windows))]
    return false;
}

/// Downloads the installer into a temporary folder and verifies it.
pub fn download(
    installer: &Installer,
    mut progress: impl FnMut(DownloadProgress),
) -> Result<PathBuf> {
    let failed = "Could not download the update.";
    let expected = match (&installer.sha256, &installer.checksum_url) {
        (Some(sha256), _) => sha256.clone(),
        (None, Some(url)) => published_checksum(url).context(failed)?,
        (None, None) => return Err("The update has no checksum to verify it.".into()),
    };
    let (host, path) = split_url(&installer.url).ok_or("The update address is not valid.")?;
    let folder = std::env::temp_dir().join("RustyKanali-update");
    // Earlier downloads are not needed any more.
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).context(failed)?;
    let partial = folder.join(format!("{}.partial", installer.name));
    let result = (|| -> Result<PathBuf> {
        let mut file = File::create_new(&partial)?;
        let digest = download::fetch(
            host,
            path,
            "application/octet-stream",
            INSTALLER_LIMITS,
            &mut file,
            &mut progress,
        )?;
        progress(DownloadProgress::Verifying);
        file.sync_all()?;
        if digest != expected {
            return Err("The update did not match its checksum. Nothing was installed.".into());
        }
        let target = folder.join(&installer.name);
        fs::rename(&partial, &target)?;
        Ok(target)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&partial);
    }
    result.context(failed)
}

/// Reads a `.sha256` file of the form `<hex>  <file name>`.
fn published_checksum(url: &str) -> Result<String> {
    let (host, path) = split_url(url).ok_or("The checksum address is not valid.")?;
    let mut text = Vec::new();
    download::fetch(
        host,
        path,
        "text/plain",
        CHECKSUM_LIMITS,
        &mut text,
        &mut |_| {},
    )?;
    String::from_utf8_lossy(&text)
        .split_whitespace()
        .next()
        .and_then(sha256)
        .ok_or_else(|| "The published checksum is not valid.".into())
}

/// Runs the downloaded installer and starts the installed app again when it
/// finishes. The caller quits right after, so the installer can replace the
/// executable.
#[cfg(windows)]
pub fn install(msi: &std::path::Path) -> Result<()> {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    let app = crate::service::installed_executable()?;
    let system = std::env::var_os("SystemRoot")
        .map(|root| PathBuf::from(root).join("System32"))
        .ok_or("Could not locate the Windows folder.")?;
    // The paths come from the temporary folder and Program Files, which
    // cannot contain quotes. Windows Installer asks for administrator
    // approval itself. The app starts again also when the update is
    // canceled, so the user is not left without it.
    let script = format!(
        "start \"\" /wait \"{}\" /i \"{}\" /passive & start \"\" \"{}\"",
        system.join("msiexec.exe").display(),
        msi.display(),
        app.display()
    );
    std::process::Command::new(system.join("cmd.exe"))
        .raw_arg(format!("/d /s /c \"{script}\""))
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .context("Could not start the installer.")?;
    Ok(())
}

#[cfg(test)]
#[path = "../../tests/desktop/update.rs"]
mod tests;
