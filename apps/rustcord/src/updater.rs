//! GitHub release updater for Discord (Phoenix).
//!
//! Checks `https://api.github.com/repos/henrylokcw/Discord-Phoenix/releases/latest`
//! for a newer release (handling tags like `v0.4.46-phoenix`). When a newer
//! release is found, Settings → About offers an **Update** button.
//!
//! On Windows, clicking **Update** downloads `discord-phoenix.exe` from the
//! GitHub release, verifies its SHA-256 against `discord-phoenix.exe.sha256`,
//! renames the running `.exe` aside to `discord-phoenix.old`, moves the new
//! `.exe` into place, and offers **Restart to Update** (rolling back if the
//! swap fails). On next startup, `discord-phoenix.old` is cleaned up.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The latest published (not draft, not pre-release) release.
const LATEST: &str = "https://api.github.com/repos/henrylokcw/Discord-Phoenix/releases/latest";
/// Where release binaries are downloaded from (nothing outside this prefix is run).
const DOWNLOADS: &str = "https://github.com/henrylokcw/Discord-Phoenix/releases/download/";
pub const RELEASES_PAGE: &str = "https://github.com/henrylokcw/Discord-Phoenix/releases";
const FIRST_CHECK: Duration = Duration::from_secs(60);
const EVERY: Duration = Duration::from_secs(6 * 3600);
const EXE: &str = "discord-phoenix.exe";

/// Metadata for a newer release found on GitHub.
#[derive(Clone, Debug, PartialEq)]
pub struct ReleaseInfo {
    /// Clean numeric version, e.g. `"0.4.46"`.
    pub version: String,
    /// Full GitHub tag name, e.g. `"v0.4.46-phoenix"`.
    pub tag: String,
    /// Release page URL on GitHub.
    pub html_url: String,
    /// Direct download URL for `discord-phoenix.exe`, if attached to the release.
    pub exe_url: Option<String>,
    pub exe_size: u64,
    /// Direct download URL for `discord-phoenix.exe.sha256`, if attached.
    pub sha256_url: Option<String>,
}

impl ReleaseInfo {
    /// Whether this platform can download and self-update directly in place.
    pub fn can_self_update(&self) -> bool {
        cfg!(windows) && self.exe_url.is_some()
    }
}

#[derive(Clone, PartialEq)]
pub enum Status {
    /// Not checked yet.
    Idle,
    Checking,
    /// Nothing newer, as of then.
    UpToDate(chrono::DateTime<chrono::Local>),
    /// A newer GitHub release is available; waiting for the user to click Update.
    Available(ReleaseInfo),
    Downloading { version: String, done: u64, total: u64 },
    Installing(String),
    /// Installed in place: Discord (Phoenix) starts as this version on restart.
    Ready(String),
    Failed(String),
}

impl Status {
    /// Checking, downloading or installing.
    pub fn busy(&self) -> bool {
        matches!(self, Self::Checking | Self::Downloading { .. } | Self::Installing(_))
    }
}

enum Action {
    Check,
    Install(ReleaseInfo),
}

pub struct Updater {
    status: Arc<Mutex<Status>>,
    auto_check: bool,
    tx: Sender<Action>,
    exe_path: PathBuf,
}

impl Updater {
    /// Start the background updater worker for both standalone and installed builds.
    pub fn start(ctx: &eframe::egui::Context) -> Option<Self> {
        let exe_path = std::env::current_exe().ok().unwrap_or_else(|| PathBuf::from(EXE));
        let pretend = crate::diagnostics::dev_var("RUSTCORD_DEV_UPDATE_FROM").ok();
        let first = if pretend.is_some() { Duration::from_secs(5) } else { FIRST_CHECK };
        let version = pretend.unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
        let status = Arc::new(Mutex::new(Status::Idle));
        let (tx, rx) = std::sync::mpsc::channel();
        let (shared, ctx, exe) = (status.clone(), ctx.clone(), exe_path.clone());
        let auto_check = enabled();
        std::thread::Builder::new()
            .name("updater".into())
            .spawn(move || run(&shared, &rx, &ctx, &exe, version, first))
            .ok()?;
        Some(Self { status, auto_check, tx, exe_path })
    }

    pub fn status(&self) -> Status {
        self.status.lock().map(|s| s.clone()).unwrap_or(Status::Idle)
    }

    pub fn auto_check(&self) -> bool {
        self.auto_check
    }

    /// Turn automatic background update checks on or off.
    pub fn set_auto_check(&mut self, on: bool) {
        self.auto_check = on;
        set_enabled(on);
        log::info!("updater: automatic update checks turned {}", if on { "on" } else { "off" });
        if on && !self.status().busy() {
            let _ = self.tx.send(Action::Check);
        }
    }

    /// Ask GitHub right now whether a newer release is available.
    pub fn check_now(&self) {
        if !self.status().busy() {
            let _ = self.tx.send(Action::Check);
        }
    }

    /// Download and install the given available release in place.
    pub fn install_now(&self, info: ReleaseInfo) {
        if !self.status().busy() {
            let _ = self.tx.send(Action::Install(info));
        }
    }

    /// The title bar's button: `Some(true)` when an update is ready to restart
    /// into, `Some(false)` while downloading/installing.
    pub fn title_bar_button(&self) -> Option<bool> {
        match self.status() {
            Status::Ready(_) => Some(true),
            Status::Downloading { .. } | Status::Installing(_) => Some(false),
            _ => None,
        }
    }

    /// Path to the executable (after an in-place update, this points to the new binary).
    pub fn exe(&self) -> PathBuf {
        self.exe_path.clone()
    }
}

/// Cleanup paths next to `exe_path`: `<stem>.old` and `<stem>.new`.
fn sidecar_path(exe_path: &Path, ext: &str) -> PathBuf {
    let mut name = exe_path
        .file_stem()
        .map(|s| s.to_os_string())
        .unwrap_or_else(|| "discord-phoenix".into());
    name.push(".");
    name.push(ext);
    exe_path.with_file_name(name)
}

/// The background thread: checks GitHub on demand or periodically, and installs
/// updates when requested by the user.
fn run(status: &Mutex<Status>, rx: &Receiver<Action>, ctx: &eframe::egui::Context, exe_path: &Path, mut installed: String, first: Duration) {
    let set = |s: Status| {
        if let Ok(mut current) = status.lock() {
            *current = s;
        }
        ctx.request_repaint();
    };
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
    let Ok(client) = reqwest::Client::builder().timeout(Duration::from_secs(60)).user_agent("DiscordPhoenix").build() else { return };

    // Clean up any leftover backup/temp executable from a previous update.
    let _ = std::fs::remove_file(sidecar_path(exe_path, "old"));
    let _ = std::fs::remove_file(sidecar_path(exe_path, "new"));

    let mut next = Instant::now() + first;
    loop {
        let action = match rx.recv_timeout(next.saturating_duration_since(Instant::now())) {
            Ok(a) => a,
            Err(RecvTimeoutError::Timeout) => {
                next = Instant::now() + EVERY;
                if !enabled() {
                    continue;
                }
                // Don't clobber an already-ready or available update on periodic ticks.
                let cur = status.lock().ok().map(|s| s.clone());
                if matches!(cur, Some(Status::Ready(_))) {
                    continue;
                }
                Action::Check
            }
            Err(RecvTimeoutError::Disconnected) => return,
        };

        match action {
            Action::Check => {
                let ready = status.lock().ok().and_then(|s| if let Status::Ready(v) = &*s { Some(v.clone()) } else { None });
                set(Status::Checking);
                match runtime.block_on(check_latest(&client, &installed)) {
                    Ok(Some(info)) => {
                        log::info!("updater: newer release {} ({}) is available on GitHub", info.tag, info.version);
                        set(Status::Available(info));
                    }
                    Ok(None) => set(ready.map_or_else(|| Status::UpToDate(chrono::Local::now()), Status::Ready)),
                    Err(e) => {
                        log::warn!("updater: check failed: {e}");
                        set(ready.map_or(Status::Failed(e), Status::Ready));
                    }
                }
            }
            Action::Install(info) => {
                let version = info.version.clone();
                match runtime.block_on(download_and_replace(&client, exe_path, &info, &set)) {
                    Ok(()) => {
                        log::info!("updater: Discord (Phoenix) {version} installed; restart to use it");
                        installed = version.clone();
                        set(Status::Ready(version));
                    }
                    Err(e) => {
                        log::warn!("updater: install failed: {e}");
                        set(Status::Failed(e));
                    }
                }
            }
        }
    }
}

/// Query GitHub's latest release and return `Some(ReleaseInfo)` if it is newer than `installed`.
async fn check_latest(client: &reqwest::Client, installed: &str) -> Result<Option<ReleaseInfo>, String> {
    let offline = |e: reqwest::Error| format!("Couldn't reach GitHub ({e})");
    let release: serde_json::Value = client
        .get(LATEST)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(offline)?
        .json()
        .await
        .map_err(offline)?;
    let tag = release["tag_name"]
        .as_str()
        .filter(|t| !t.trim().is_empty())
        .ok_or("GitHub's answer had no version tag")?
        .to_string();
    let version = clean_version(&tag);
    if !newer(&version, installed) {
        return Ok(None);
    }
    let html_url = release["html_url"].as_str().unwrap_or(RELEASES_PAGE).to_string();
    let asset = |file: &str| {
        release["assets"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|a| a["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(file)))
            .and_then(|a| Some((a["browser_download_url"].as_str()?.to_string(), a["size"].as_u64().unwrap_or(0))))
    };
    let (exe_url, exe_size) = match asset(EXE) {
        Some((url, size)) if url.starts_with(DOWNLOADS) => (Some(url), size),
        _ => (None, 0),
    };
    let sha256_url = asset(&format!("{EXE}.sha256"))
        .map(|(u, _)| u)
        .filter(|u| u.starts_with(DOWNLOADS));
    Ok(Some(ReleaseInfo { version, tag, html_url, exe_url, exe_size, sha256_url }))
}

/// Download `discord-phoenix.exe`, verify SHA-256 (if published), and atomically
/// swap it in place of `exe_path` on Windows.
async fn download_and_replace(
    client: &reqwest::Client,
    exe_path: &Path,
    info: &ReleaseInfo,
    set: &impl Fn(Status),
) -> Result<(), String> {
    let url = info.exe_url.as_deref().ok_or_else(|| format!("Discord (Phoenix) {} has no Windows binary attached yet", info.tag))?;
    if !url.starts_with(DOWNLOADS) {
        return Err(format!("Discord (Phoenix) {}'s download URL isn't on the official releases page", info.tag));
    }
    let failed = |e: reqwest::Error| format!("Couldn't download Discord (Phoenix) {} ({e})", info.version);

    // Fetch SHA-256 checksum if the release published one.
    let expected_hash = if let Some(sum_url) = info.sha256_url.as_deref() {
        let sums = client
            .get(sum_url)
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(failed)?
            .text()
            .await
            .map_err(failed)?;
        let h = sums
            .split_whitespace()
            .next()
            .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| format!("Discord (Phoenix) {}'s checksum file is unreadable", info.version))?
            .to_ascii_lowercase();
        Some(h)
    } else {
        None
    };

    log::info!("updater: downloading Discord (Phoenix) {} from {url}", info.version);
    set(Status::Downloading { version: info.version.clone(), done: 0, total: info.exe_size });

    let new_path = sidecar_path(exe_path, "new");
    let mut response = client
        .get(url)
        .timeout(Duration::from_secs(30 * 60))
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(failed)?;
    let total = response.content_length().unwrap_or(info.exe_size);

    let downloaded = async {
        use sha2::Digest;
        use std::io::Write;
        let mut out = std::fs::File::create(&new_path).map_err(|e| format!("Couldn't write update next to the app ({e})"))?;
        let mut hash = sha2::Sha256::new();
        let mut done = 0u64;
        let mut shown = u64::MAX;
        while let Some(chunk) = response.chunk().await.map_err(failed)? {
            out.write_all(&chunk).map_err(|e| format!("Couldn't save the download ({e})"))?;
            hash.update(&chunk);
            done += chunk.len() as u64;
            let percent = done * 100 / total.max(1);
            if percent != shown {
                shown = percent;
                set(Status::Downloading { version: info.version.clone(), done, total });
            }
        }
        out.flush().map_err(|e| format!("Couldn't finish saving the download ({e})"))?;
        if let Some(expected) = expected_hash {
            let got: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
            if got != expected {
                return Err(format!("Discord (Phoenix) {}'s download failed checksum verification", info.version));
            }
        }
        Ok(())
    }
    .await;

    if let Err(e) = downloaded {
        let _ = std::fs::remove_file(&new_path);
        return Err(e);
    }

    set(Status::Installing(info.version.clone()));
    log::info!("updater: replacing {} with downloaded {}", exe_path.display(), info.version);
    let old_path = sidecar_path(exe_path, "old");
    let _ = std::fs::remove_file(&old_path);
    if let Err(e) = std::fs::rename(exe_path, &old_path) {
        let _ = std::fs::remove_file(&new_path);
        return Err(format!("Couldn't move the running executable aside ({e})"));
    }
    if let Err(e) = std::fs::rename(&new_path, exe_path) {
        // Roll back so the original executable stays intact.
        let _ = std::fs::rename(&old_path, exe_path);
        let _ = std::fs::remove_file(&new_path);
        return Err(format!("Couldn't move the new executable into place ({e})"));
    }
    Ok(())
}

/// Extract the numeric version part from a GitHub tag:
/// `"v0.4.45-phoenix"` -> `"0.4.45"`, `"0.4.46"` -> `"0.4.46"`.
pub fn clean_version(tag: &str) -> String {
    let s = tag.trim().trim_start_matches(['v', 'V']);
    s.split(['-', '+']).next().unwrap_or(s).trim().to_string()
}

/// Is version `a` newer than `b`? Handles tags like `"v0.4.46-phoenix"` vs `"0.4.45"`.
pub fn newer(a: &str, b: &str) -> bool {
    let parts = |v: &str| {
        clean_version(v)
            .split('.')
            .map(|p| p.trim().parse::<u64>().unwrap_or(0))
            .collect::<Vec<_>>()
    };
    let (mut a, mut b) = (parts(a), parts(b));
    let len = a.len().max(b.len());
    a.resize(len, 0);
    b.resize(len, 0);
    a > b
}

#[cfg(windows)]
fn registry_names() -> (Vec<u16>, Vec<u16>) {
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    (wide("Software\\DiscordPhoenix"), wide("AutoUpdate"))
}

/// Automatic background update checks are on (default true).
#[cfg(windows)]
fn enabled() -> bool {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    let (key, name) = registry_names();
    let mut value = 1u32;
    let mut size = 4u32;
    // SAFETY: NUL-terminated names; a DWORD and its size in bytes.
    let read = unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(), (&mut value as *mut u32).cast(), &mut size) };
    read != 0 || value != 0
}

#[cfg(windows)]
fn set_enabled(on: bool) {
    use windows_sys::Win32::System::Registry::{RegSetKeyValueW, HKEY_CURRENT_USER, REG_DWORD};
    let (key, name) = registry_names();
    let value = u32::from(on);
    // SAFETY: NUL-terminated names; a DWORD and its size in bytes.
    let written = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), REG_DWORD, (&value as *const u32).cast(), 4) };
    if written != 0 {
        log::warn!("updater: couldn't save the setting (error {written})");
    }
}

#[cfg(not(windows))]
fn enabled() -> bool {
    false
}

#[cfg(not(windows))]
fn set_enabled(_on: bool) {}

#[cfg(test)]
mod tests {
    use super::{clean_version, newer};

    #[test]
    fn versions_compare_by_number() {
        assert!(newer("0.4.39", "0.4.38"));
        assert!(newer("0.10.0", "0.9.2"));
        assert!(newer("1.0", "0.99.99"));
        assert!(!newer("0.4.38", "0.4.38"));
        assert!(!newer("0.4.38", "0.4.39"));
        assert!(!newer("0.4", "0.4.0"));
    }

    #[test]
    fn phoenix_tags_compare_correctly() {
        assert_eq!(clean_version("v0.4.45-phoenix"), "0.4.45");
        assert!(newer("v0.4.46-phoenix", "0.4.45"));
        assert!(!newer("v0.4.45-phoenix", "0.4.45"));
        assert!(!newer("v0.4.44-phoenix", "0.4.45"));
        assert!(newer("v0.4.46-phoenix", "v0.4.45-phoenix"));
    }
}
