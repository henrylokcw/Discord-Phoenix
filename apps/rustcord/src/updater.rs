//! Cross-platform GitHub release updater for Discord (Phoenix).
//!
//! Works on Windows, macOS, and Linux:
//! - Checks `https://api.github.com/repos/henrylokcw/Discord-Phoenix/releases/latest`
//!   for a newer release (handling tags like `v0.4.51-phoenix`).
//! - Verifies SHA-256 against the matching `.sha256` release asset.
//! - **Windows:** downloads `discord-phoenix.exe`, swaps the running `.exe` aside
//!   to `.old`, moves the new binary into place, and restarts on click.
//! - **macOS:** downloads the universal `.dmg`, mounts it silently with `hdiutil`,
//!   replaces `Discord (Phoenix).app` (using native admin prompt if `/Applications`
//!   is protected) or the bare binary, detaches the `.dmg`, and restarts on click.
//! - **Linux:** downloads `.tar.gz` for user-writable installs (e.g. `~/.local/bin`)
//!   for instant atomic binary replacement, or `.deb` / `.rpm` (installed via `pkexec`)
//!   when running from a system package (`/usr/bin/discord-phoenix`).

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
#[cfg(windows)]
const DEFAULT_EXE_NAME: &str = "discord-phoenix.exe";
#[cfg(not(windows))]
const DEFAULT_EXE_NAME: &str = "discord-phoenix";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetKind {
    WindowsExe,
    MacOsDmg,
    LinuxTarGz,
    LinuxDeb,
    LinuxRpm,
}

/// Metadata for a newer release found on GitHub.
#[derive(Clone, Debug, PartialEq)]
pub struct ReleaseInfo {
    /// Clean numeric version, e.g. `"0.4.51"`.
    pub version: String,
    /// Full GitHub tag name, e.g. `"v0.4.51-phoenix"`.
    pub tag: String,
    /// Release page URL on GitHub.
    pub html_url: String,
    /// Direct download URL for this platform's release artifact, if attached.
    pub exe_url: Option<String>,
    pub exe_size: u64,
    /// Direct download URL for the matching `.sha256` file, if attached.
    pub sha256_url: Option<String>,
    /// What kind of artifact `exe_url` points to.
    pub asset_kind: Option<AssetKind>,
}

impl ReleaseInfo {
    /// Whether this platform has a downloadable artifact that can self-update in place.
    pub fn can_self_update(&self) -> bool {
        self.exe_url.is_some() && self.asset_kind.is_some()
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
    /// Start the background updater worker on Windows, macOS, and Linux.
    pub fn start(ctx: &eframe::egui::Context) -> Option<Self> {
        let exe_path = std::env::current_exe().ok().unwrap_or_else(|| PathBuf::from(DEFAULT_EXE_NAME));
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

/// If `exe_path` is inside a macOS `.app` bundle (`.../App.app/Contents/MacOS/bin`),
/// return the `.app` directory path.
#[cfg(target_os = "macos")]
pub fn macos_app_bundle(exe_path: &Path) -> Option<PathBuf> {
    let macos = exe_path.parent()?;
    if macos.file_name().and_then(|s| s.to_str()) != Some("MacOS") {
        return None;
    }
    let contents = macos.parent()?;
    if contents.file_name().and_then(|s| s.to_str()) != Some("Contents") {
        return None;
    }
    let bundle = contents.parent()?;
    if bundle.extension().and_then(|s| s.to_str()) == Some("app") {
        Some(bundle.to_path_buf())
    } else {
        None
    }
}

#[cfg(not(target_os = "macos"))]
#[allow(dead_code)]
pub fn macos_app_bundle(_exe_path: &Path) -> Option<PathBuf> {
    None
}

#[cfg(unix)]
fn is_dir_writable(dir: Option<&Path>) -> bool {
    let Some(dir) = dir else { return false };
    let probe = dir.join(format!(".discord-phoenix-write-test-{}", std::process::id()));
    if std::fs::File::create(&probe).is_ok() {
        let _ = std::fs::remove_file(&probe);
        true
    } else {
        false
    }
}

#[cfg(target_os = "linux")]
fn has_cmd(name: &str) -> bool {
    std::process::Command::new("sh")
        .args(["-c", &format!("command -v {name} >/dev/null 2>&1")])
        .status()
        .is_ok_and(|s| s.success())
}

/// The background thread: checks GitHub on demand or periodically, and installs
/// updates when requested by the user.
fn run(
    status: &Mutex<Status>,
    rx: &Receiver<Action>,
    ctx: &eframe::egui::Context,
    exe_path: &Path,
    mut installed: String,
    first: Duration,
) {
    let set = |s: Status| {
        if let Ok(mut current) = status.lock() {
            *current = s;
        }
        ctx.request_repaint();
    };
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .user_agent("DiscordPhoenix")
        .build()
    else {
        return;
    };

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
                let ready = status
                    .lock()
                    .ok()
                    .and_then(|s| if let Status::Ready(v) = &*s { Some(v.clone()) } else { None });
                set(Status::Checking);
                match runtime.block_on(check_latest(&client, &installed, exe_path)) {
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
                match runtime.block_on(download_and_install(&client, exe_path, &info, &set)) {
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

/// Select the best matching release asset for the current OS and install type.
fn pick_platform_asset(
    assets: &[serde_json::Value],
    exe_path: &Path,
) -> (Option<AssetKind>, Option<String>, u64, Option<String>) {
    let find_by = |pred: &dyn Fn(&str) -> bool| -> Option<(String, String, u64)> {
        assets.iter().find_map(|a| {
            let name = a["name"].as_str()?;
            if !pred(&name.to_ascii_lowercase()) {
                return None;
            }
            let url = a["browser_download_url"].as_str()?;
            if !url.starts_with(DOWNLOADS) {
                return None;
            }
            Some((name.to_string(), url.to_string(), a["size"].as_u64().unwrap_or(0)))
        })
    };
    let find_sha = |asset_name: &str| -> Option<String> {
        let want = format!("{asset_name}.sha256").to_ascii_lowercase();
        assets.iter().find_map(|a| {
            let name = a["name"].as_str()?;
            if name.to_ascii_lowercase() != want {
                return None;
            }
            let url = a["browser_download_url"].as_str()?;
            url.starts_with(DOWNLOADS).then(|| url.to_string())
        })
    };

    #[cfg(windows)]
    {
        let _ = exe_path;
        if let Some((name, url, size)) = find_by(&|n| n == "discord-phoenix.exe") {
            let sha = find_sha(&name);
            return (Some(AssetKind::WindowsExe), Some(url), size, sha);
        }
    }

    #[cfg(target_os = "macos")]
    {
        let _ = exe_path;
        if let Some((name, url, size)) = find_by(&|n| n.ends_with(".dmg") && !n.ends_with(".sha256")) {
            let sha = find_sha(&name);
            return (Some(AssetKind::MacOsDmg), Some(url), size, sha);
        }
    }

    #[cfg(target_os = "linux")]
    {
        let writable = is_dir_writable(exe_path.parent());
        if !writable {
            if has_cmd("dpkg") {
                if let Some((name, url, size)) = find_by(&|n| n.ends_with(".deb")) {
                    let sha = find_sha(&name);
                    return (Some(AssetKind::LinuxDeb), Some(url), size, sha);
                }
            }
            if has_cmd("rpm") {
                if let Some((name, url, size)) = find_by(&|n| n.ends_with(".rpm")) {
                    let sha = find_sha(&name);
                    return (Some(AssetKind::LinuxRpm), Some(url), size, sha);
                }
            }
        }
        if let Some((name, url, size)) = find_by(&|n| n.ends_with(".tar.gz")) {
            let sha = find_sha(&name);
            return (Some(AssetKind::LinuxTarGz), Some(url), size, sha);
        }
        if has_cmd("dpkg") {
            if let Some((name, url, size)) = find_by(&|n| n.ends_with(".deb")) {
                let sha = find_sha(&name);
                return (Some(AssetKind::LinuxDeb), Some(url), size, sha);
            }
        }
        if has_cmd("rpm") {
            if let Some((name, url, size)) = find_by(&|n| n.ends_with(".rpm")) {
                let sha = find_sha(&name);
                return (Some(AssetKind::LinuxRpm), Some(url), size, sha);
            }
        }
    }

    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    let _ = (find_by, find_sha, exe_path);

    (None, None, 0, None)
}

/// Query GitHub's latest release and return `Some(ReleaseInfo)` if it is newer than `installed`.
async fn check_latest(client: &reqwest::Client, installed: &str, exe_path: &Path) -> Result<Option<ReleaseInfo>, String> {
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
    let assets = release["assets"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let (asset_kind, exe_url, exe_size, sha256_url) = pick_platform_asset(assets, exe_path);
    Ok(Some(ReleaseInfo { version, tag, html_url, exe_url, exe_size, sha256_url, asset_kind }))
}

/// Download the platform release asset to `dest`, verifying SHA-256 if published.
async fn download_verified(
    client: &reqwest::Client,
    info: &ReleaseInfo,
    dest: &Path,
    set: &impl Fn(Status),
) -> Result<(), String> {
    let url = info
        .exe_url
        .as_deref()
        .ok_or_else(|| format!("Discord (Phoenix) {} has no build attached for this OS yet", info.tag))?;
    if !url.starts_with(DOWNLOADS) {
        return Err(format!("Discord (Phoenix) {}'s download URL isn't on the official releases page", info.tag));
    }
    let failed = |e: reqwest::Error| format!("Couldn't download Discord (Phoenix) {} ({e})", info.version);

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

    let mut response = client
        .get(url)
        .timeout(Duration::from_secs(30 * 60))
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(failed)?;
    let total = response.content_length().unwrap_or(info.exe_size);

    let result = async {
        use sha2::Digest;
        use std::io::Write;
        if let Some(parent) = dest.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut out = std::fs::File::create(dest).map_err(|e| format!("Couldn't create update file ({e})"))?;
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

    if result.is_err() {
        let _ = std::fs::remove_file(dest);
    }
    result
}

/// Download, verify, and install the update for Windows, macOS, or Linux.
async fn download_and_install(
    client: &reqwest::Client,
    exe_path: &Path,
    info: &ReleaseInfo,
    set: &impl Fn(Status),
) -> Result<(), String> {
    let kind = info
        .asset_kind
        .ok_or_else(|| format!("No automatic update asset found for this platform in {}", info.tag))?;

    match kind {
        AssetKind::WindowsExe => {
            let new_path = sidecar_path(exe_path, "new");
            download_verified(client, info, &new_path, set).await?;
            set(Status::Installing(info.version.clone()));
            swap_binary_in_place(exe_path, &new_path)
        }
        AssetKind::MacOsDmg => {
            let dmg_path = std::env::temp_dir().join(format!("discord-phoenix-update-{}.dmg", info.version));
            download_verified(client, info, &dmg_path, set).await?;
            set(Status::Installing(info.version.clone()));
            let res = install_macos_dmg(&dmg_path, exe_path);
            let _ = std::fs::remove_file(&dmg_path);
            res
        }
        AssetKind::LinuxTarGz => {
            let tar_path = std::env::temp_dir().join(format!("discord-phoenix-update-{}.tar.gz", info.version));
            download_verified(client, info, &tar_path, set).await?;
            set(Status::Installing(info.version.clone()));
            let res = install_linux_targz(&tar_path, exe_path);
            let _ = std::fs::remove_file(&tar_path);
            res
        }
        AssetKind::LinuxDeb => {
            let deb_path = std::env::temp_dir().join(format!("discord-phoenix_{}_amd64.deb", info.version));
            download_verified(client, info, &deb_path, set).await?;
            set(Status::Installing(info.version.clone()));
            let res = install_linux_deb(&deb_path);
            let _ = std::fs::remove_file(&deb_path);
            res
        }
        AssetKind::LinuxRpm => {
            let rpm_path = std::env::temp_dir().join(format!("discord-phoenix-{}-1.x86_64.rpm", info.version));
            download_verified(client, info, &rpm_path, set).await?;
            set(Status::Installing(info.version.clone()));
            let res = install_linux_rpm(&rpm_path);
            let _ = std::fs::remove_file(&rpm_path);
            res
        }
    }
}

/// Atomically replace `exe_path` with `new_path`, rolling back if the final rename fails.
fn swap_binary_in_place(exe_path: &Path, new_path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(new_path, std::fs::Permissions::from_mode(0o755));
    }
    log::info!("updater: replacing {} with {}", exe_path.display(), new_path.display());
    let old_path = sidecar_path(exe_path, "old");
    let _ = std::fs::remove_file(&old_path);
    if let Err(e) = std::fs::rename(exe_path, &old_path) {
        let _ = std::fs::remove_file(new_path);
        return Err(format!("Couldn't move the running executable aside ({e})"));
    }
    if let Err(e) = std::fs::rename(new_path, exe_path) {
        let _ = std::fs::rename(&old_path, exe_path);
        let _ = std::fs::remove_file(new_path);
        return Err(format!("Couldn't move the new executable into place ({e})"));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn install_macos_dmg(dmg_path: &Path, exe_path: &Path) -> Result<(), String> {
    use std::process::Command;

    let mount = std::env::temp_dir().join(format!("discord-phoenix-mnt-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&mount);
    let attached = Command::new("hdiutil")
        .args(["attach", "-nobrowse", "-readonly", "-mountpoint"])
        .arg(&mount)
        .arg(dmg_path)
        .output()
        .map_err(|e| format!("Couldn't run hdiutil ({e})"))?;
    if !attached.status.success() {
        let _ = std::fs::remove_dir_all(&mount);
        return Err("Couldn't mount the downloaded macOS update image".into());
    }

    let install_res = (|| -> Result<(), String> {
        // Locate the `.app` bundle inside the mounted DMG.
        let src_app = std::fs::read_dir(&mount)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.extension().and_then(|s| s.to_str()) == Some("app"))
            .ok_or_else(|| "Downloaded disk image didn't contain Discord (Phoenix).app".to_string())?;

        if let Some(bundle) = macos_app_bundle(exe_path) {
            let parent = bundle.parent().ok_or("Couldn't locate .app parent folder")?;
            if is_dir_writable(Some(parent)) {
                let staged = parent.join("Discord (Phoenix).app.new");
                let backup = parent.join("Discord (Phoenix).app.old");
                let _ = std::fs::remove_dir_all(&staged);
                let _ = std::fs::remove_dir_all(&backup);
                let copied = Command::new("ditto")
                    .arg(&src_app)
                    .arg(&staged)
                    .status()
                    .map_err(|e| format!("Couldn't copy updated app bundle ({e})"))?;
                if !copied.success() {
                    let _ = std::fs::remove_dir_all(&staged);
                    return Err("Couldn't copy the updated app bundle".into());
                }
                if let Err(e) = std::fs::rename(&bundle, &backup) {
                    let _ = std::fs::remove_dir_all(&staged);
                    return Err(format!("Couldn't move existing app aside ({e})"));
                }
                if let Err(e) = std::fs::rename(&staged, &bundle) {
                    let _ = std::fs::rename(&backup, &bundle);
                    let _ = std::fs::remove_dir_all(&staged);
                    return Err(format!("Couldn't put updated app in place ({e})"));
                }
                let _ = std::fs::remove_dir_all(&backup);
                Ok(())
            } else {
                // Protected /Applications folder: ask macOS for administrator privileges.
                let esc = |p: &Path| p.to_string_lossy().replace('\'', "'\\''");
                let shell_cmd = format!(
                    "rm -rf '{}' && ditto '{}' '{}'",
                    esc(&bundle),
                    esc(&src_app),
                    esc(&bundle)
                );
                let script = format!(
                    "do shell script \"{}\" with administrator privileges",
                    shell_cmd.replace('\\', "\\\\").replace('"', "\\\"")
                );
                let status = Command::new("osascript")
                    .args(["-e", &script])
                    .status()
                    .map_err(|e| format!("Couldn't launch macOS installer prompt ({e})"))?;
                if status.success() {
                    Ok(())
                } else {
                    Err("Administrator permission was cancelled or failed".into())
                }
            }
        } else {
            // Bare binary (not inside a `.app` bundle): replace executable directly.
            let src_bin = src_app.join("Contents/MacOS/discord-phoenix");
            if !src_bin.is_file() {
                return Err("Updated binary missing inside disk image".into());
            }
            let new_path = sidecar_path(exe_path, "new");
            std::fs::copy(&src_bin, &new_path).map_err(|e| format!("Couldn't extract binary ({e})"))?;
            swap_binary_in_place(exe_path, &new_path)
        }
    })();

    let _ = Command::new("hdiutil").args(["detach", "-quiet"]).arg(&mount).status();
    let _ = std::fs::remove_dir_all(&mount);
    install_res
}

#[cfg(not(target_os = "macos"))]
fn install_macos_dmg(_dmg_path: &Path, _exe_path: &Path) -> Result<(), String> {
    Err("macOS .dmg updates are only supported on macOS".into())
}

#[cfg(target_os = "linux")]
fn install_linux_targz(tar_path: &Path, exe_path: &Path) -> Result<(), String> {
    use std::process::Command;

    let stage = std::env::temp_dir().join(format!("discord-phoenix-extract-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&stage);
    std::fs::create_dir_all(&stage).map_err(|e| format!("Couldn't create temp extract folder ({e})"))?;

    let res = (|| -> Result<(), String> {
        let extracted = Command::new("tar")
            .args(["-xzf"])
            .arg(tar_path)
            .arg("-C")
            .arg(&stage)
            .status()
            .map_err(|e| format!("Couldn't run tar ({e})"))?;
        if !extracted.success() {
            return Err("Couldn't extract the downloaded Linux archive".into());
        }
        // Locate `discord-phoenix` inside the extracted folder.
        let src_bin = find_binary_recursive(&stage, "discord-phoenix")
            .ok_or_else(|| "Downloaded archive didn't contain discord-phoenix".to_string())?;

        if is_dir_writable(exe_path.parent()) {
            let new_path = sidecar_path(exe_path, "new");
            std::fs::copy(&src_bin, &new_path).map_err(|e| format!("Couldn't copy updated binary ({e})"))?;
            swap_binary_in_place(exe_path, &new_path)
        } else {
            let status = Command::new("pkexec")
                .args(["install", "-m", "755"])
                .arg(&src_bin)
                .arg(exe_path)
                .status()
                .map_err(|e| format!("Couldn't run pkexec to update {} ({e})", exe_path.display()))?;
            if status.success() {
                Ok(())
            } else {
                Err("Administrator authentication was cancelled or failed".into())
            }
        }
    })();

    let _ = std::fs::remove_dir_all(&stage);
    res
}

#[cfg(target_os = "linux")]
fn find_binary_recursive(dir: &Path, target: &str) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.is_file() && path.file_name().and_then(|n| n.to_str()) == Some(target) {
            return Some(path);
        }
        if path.is_dir() {
            if let Some(found) = find_binary_recursive(&path, target) {
                return Some(found);
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn install_linux_deb(deb_path: &Path) -> Result<(), String> {
    use std::process::Command;
    let status = if has_cmd("apt-get") {
        Command::new("pkexec")
            .args(["apt-get", "install", "-y"])
            .arg(deb_path)
            .status()
    } else {
        Command::new("pkexec")
            .args(["dpkg", "-i"])
            .arg(deb_path)
            .status()
    }
    .map_err(|e| format!("Couldn't launch package installer ({e})"))?;
    if status.success() {
        Ok(())
    } else {
        Err("Package installation was cancelled or failed".into())
    }
}

#[cfg(target_os = "linux")]
fn install_linux_rpm(rpm_path: &Path) -> Result<(), String> {
    use std::process::Command;
    let status = if has_cmd("dnf") {
        Command::new("pkexec")
            .args(["dnf", "install", "-y"])
            .arg(rpm_path)
            .status()
    } else {
        Command::new("pkexec")
            .args(["rpm", "-Uvh", "--replacepkgs"])
            .arg(rpm_path)
            .status()
    }
    .map_err(|e| format!("Couldn't launch RPM package installer ({e})"))?;
    if status.success() {
        Ok(())
    } else {
        Err("RPM package installation was cancelled or failed".into())
    }
}

#[cfg(not(target_os = "linux"))]
fn install_linux_targz(_tar_path: &Path, _exe_path: &Path) -> Result<(), String> {
    Err("Linux .tar.gz updates are only supported on Linux".into())
}

#[cfg(not(target_os = "linux"))]
fn install_linux_deb(_deb_path: &Path) -> Result<(), String> {
    Err("Linux .deb updates are only supported on Linux".into())
}

#[cfg(not(target_os = "linux"))]
fn install_linux_rpm(_rpm_path: &Path) -> Result<(), String> {
    Err("Linux .rpm updates are only supported on Linux".into())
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
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut value as *mut u32).cast(),
            &mut size,
        )
    };
    read != 0 || value != 0
}

#[cfg(windows)]
fn set_enabled(on: bool) {
    use windows_sys::Win32::System::Registry::{RegSetKeyValueW, HKEY_CURRENT_USER, REG_DWORD};
    let (key, name) = registry_names();
    let value = u32::from(on);
    // SAFETY: NUL-terminated names; a DWORD and its size in bytes.
    let written = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            REG_DWORD,
            (&value as *const u32).cast(),
            4,
        )
    };
    if written != 0 {
        log::warn!("updater: couldn't save the setting (error {written})");
    }
}

#[cfg(not(windows))]
fn auto_update_pref_path() -> Option<PathBuf> {
    directories::ProjectDirs::from("dev", "DiscordPhoenix", "DiscordPhoenix")
        .map(|d| d.config_dir().join("auto-update"))
}

#[cfg(not(windows))]
fn enabled() -> bool {
    let Some(path) = auto_update_pref_path() else { return true };
    match std::fs::read_to_string(path) {
        Ok(s) => s.trim() != "0",
        Err(_) => true,
    }
}

#[cfg(not(windows))]
fn set_enabled(on: bool) {
    let Some(path) = auto_update_pref_path() else { return };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, if on { "1" } else { "0" });
}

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
