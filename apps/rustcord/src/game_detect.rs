//! Automatic and custom game detection, like Discord's desktop client:
//! fetches Discord's official `/applications/detectable` database (cached on disk
//! for 24 h), merges user-added games from Settings → Registered Games, and
//! periodically scans running processes so your profile shows "Playing <Game>"
//! and the Game Overlay knows when to activate.

use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{OnceLock, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// One currently detected running game (either from Discord's detectable DB or
/// manually registered by the user in Settings → Registered Games).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedGame {
    pub app_id: String,
    pub name: String,
    /// Discord CDN app icon hash (from `/applications/detectable`), if available.
    pub icon: Option<String>,
    /// Normalized lowercase executable key (e.g. `"cs2.exe"`, `"minecraft"`).
    pub exe: String,
    /// True when matched in Discord's official `/applications/detectable` DB.
    pub verified: bool,
    pub start_ms: u64,
}

impl DetectedGame {
    /// Official Discord CDN icon URL for this game, if known.
    pub fn icon_url(&self) -> Option<String> {
        let hash = self.icon.as_deref().filter(|s| !s.is_empty())?;
        if self.app_id.is_empty() {
            return None;
        }
        Some(format!("https://cdn.discordapp.com/app-icons/{}/{hash}.png?size=64", self.app_id))
    }

    /// Convert into a Discord gateway Op 3 activity object (`type: 0` = Playing).
    pub fn to_gateway(&self) -> Value {
        if self.app_id.is_empty() {
            json!({
                "name": self.name,
                "type": 0,
                "created_at": self.start_ms,
                "timestamps": { "start": self.start_ms },
            })
        } else {
            json!({
                "application_id": self.app_id,
                "name": self.name,
                "type": 0,
                "created_at": self.start_ms,
                "timestamps": { "start": self.start_ms },
            })
        }
    }
}

/// A manually added game from Settings → Registered Games.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomGameRule {
    pub exe: String,
    pub name: String,
}

/// One currently running app/window shown in the "Add it!" picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningApp {
    /// Lowercase exe basename (used as the RegisteredGame key).
    pub exe: String,
    /// Full path when available.
    pub path: String,
    /// Friendly display name (window title or exe stem).
    pub title: String,
}

fn custom_rules() -> &'static RwLock<Vec<CustomGameRule>> {
    static RULES: OnceLock<RwLock<Vec<CustomGameRule>>> = OnceLock::new();
    RULES.get_or_init(|| RwLock::new(Vec::new()))
}

/// Update the live list of user-registered custom games scanned alongside
/// Discord's detectable games database.
pub fn set_custom_games(rules: Vec<CustomGameRule>) {
    if let Ok(mut guard) = custom_rules().write() {
        *guard = rules;
    }
}

#[derive(Debug, Deserialize)]
struct RawDetectable {
    id: String,
    name: String,
    #[serde(default, alias = "icon_hash")]
    icon: Option<String>,
    #[serde(default)]
    executables: Vec<RawExecutable>,
}

#[derive(Debug, Deserialize)]
struct RawExecutable {
    os: String,
    name: String,
    #[serde(default)]
    is_launcher: bool,
}

#[derive(Debug, Clone)]
struct ExeRule {
    /// Normalized lowercase forward-slash pattern (with any leading `>` stripped).
    pattern: String,
    /// True if `pattern` contains a directory separator (path-suffix match).
    has_slash: bool,
    /// Basename of `pattern` (used as index key).
    basename: String,
}

#[derive(Debug, Clone)]
struct GameEntry {
    id: String,
    name: String,
    icon: Option<String>,
    name_lower: String,
    rules: Vec<ExeRule>,
}

#[derive(Default)]
pub struct DetectableDb {
    games: Vec<GameEntry>,
    /// Lowercase exe basename -> indices in `games`.
    by_basename: HashMap<String, Vec<usize>>,
}

/// Runtimes shared by many non-game apps: require a matching window title so
/// random IDEs / scripts don't falsely report as games.
const GENERIC_RUNTIMES: &[&str] = &[
    "java.exe",
    "javaw.exe",
    "java",
    "python.exe",
    "pythonw.exe",
    "python",
    "python3",
    "node.exe",
    "node",
    "electron.exe",
    "electron",
    "nw.exe",
    "dotnet.exe",
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
];

fn current_discord_os() -> &'static str {
    if cfg!(windows) {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    }
}

pub fn normalize_path(s: &str) -> String {
    s.trim().trim_start_matches('>').replace('\\', "/").to_ascii_lowercase()
}

pub fn basename_of(norm: &str) -> &str {
    norm.rsplit('/').next().unwrap_or(norm)
}

impl DetectableDb {
    pub fn from_json(bytes: &[u8]) -> Option<Self> {
        Self::from_json_for_os(bytes, current_discord_os())
    }

    pub fn from_json_for_os(bytes: &[u8], target_os: &str) -> Option<Self> {
        let raw: Vec<RawDetectable> = serde_json::from_slice(bytes).ok()?;
        let mut db = Self::default();
        for g in raw {
            let mut rules = Vec::new();
            for exe in g.executables {
                if exe.os != target_os || exe.is_launcher {
                    continue;
                }
                let pattern = normalize_path(&exe.name);
                if pattern.is_empty() {
                    continue;
                }
                let basename = basename_of(&pattern).to_string();
                if basename.is_empty() {
                    continue;
                }
                let has_slash = pattern.contains('/');
                rules.push(ExeRule { pattern, has_slash, basename });
            }
            if rules.is_empty() {
                continue;
            }
            let idx = db.games.len();
            let mut seen_bases = HashSet::new();
            for r in &rules {
                if seen_bases.insert(r.basename.clone()) {
                    db.by_basename.entry(r.basename.clone()).or_default().push(idx);
                }
            }
            db.games.push(GameEntry {
                id: g.id,
                name_lower: g.name.to_ascii_lowercase(),
                name: g.name,
                icon: g.icon,
                rules,
            });
        }
        Some(db)
    }

    pub fn is_empty(&self) -> bool {
        self.games.is_empty()
    }

    /// Match a list of `(normalized_full_path_or_basename, window_titles_lower)`
    /// against the detectable games database.
    /// Returns `(app_id, name, icon_hash, matched_basename)`.
    pub fn match_processes(&self, procs: &[(String, Vec<String>)]) -> Vec<(String, String, Option<String>, String)> {
        let mut found: Vec<(String, String, Option<String>, String)> = Vec::new();
        let mut seen_ids: HashSet<String> = HashSet::new();

        for (proc_path, titles) in procs {
            let norm = normalize_path(proc_path);
            let base = basename_of(&norm);
            let Some(candidates) = self.by_basename.get(base) else { continue };
            let is_generic = GENERIC_RUNTIMES.contains(&base);

            // Prefer path-specific matches over bare filename matches.
            let mut best: Option<(u8, &GameEntry)> = None;
            for &idx in candidates {
                let game = &self.games[idx];
                if is_generic && !title_matches_game(titles, &game.name_lower) {
                    continue;
                }
                for rule in &game.rules {
                    if rule.basename != base {
                        continue;
                    }
                    let score = if rule.has_slash {
                        let suffix = format!("/{}", rule.pattern);
                        if norm == rule.pattern || norm.ends_with(&suffix) {
                            2
                        } else {
                            0
                        }
                    } else if base == rule.pattern {
                        1
                    } else {
                        0
                    };
                    if score > 0 && best.is_none_or(|(s, _)| score > s) {
                        best = Some((score, game));
                    }
                }
            }

            if let Some((_, game)) = best {
                if seen_ids.insert(game.id.clone()) {
                    found.push((game.id.clone(), game.name.clone(), game.icon.clone(), base.to_string()));
                }
            }
        }
        found
    }
}

fn title_matches_game(titles: &[String], game_lower: &str) -> bool {
    if titles.is_empty() || game_lower.len() < 3 {
        return false;
    }
    titles.iter().any(|t| {
        t.contains(game_lower)
            || (game_lower == "minecraft"
                && (t.contains("minecraft")
                    || t.contains("lunar client")
                    || t.contains("badlion")
                    || t.contains("feather client")))
    })
}

fn cache_path() -> Option<PathBuf> {
    directories::ProjectDirs::from("dev", "DiscordPhoenix", "DiscordPhoenix")
        .map(|d| d.cache_dir().join("detectable-games.json"))
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

/// Load the cached detectable database (if younger than 24 h), otherwise fetch
/// it from Discord's public `/api/v9/applications/detectable` endpoint.
async fn load_or_fetch_db() -> DetectableDb {
    const MAX_AGE: Duration = Duration::from_secs(24 * 3600);
    if let Some(path) = cache_path() {
        if let Ok(meta) = std::fs::metadata(&path) {
            let fresh = meta.modified().ok().and_then(|m| m.elapsed().ok()).is_some_and(|age| age < MAX_AGE);
            if fresh {
                if let Ok(bytes) = std::fs::read(&path) {
                    if let Some(db) = DetectableDb::from_json(&bytes) {
                        if !db.is_empty() {
                            log::info!("game_detect: loaded {} detectable games from cache", db.games.len());
                            return db;
                        }
                    }
                }
            }
        }
    }

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .user_agent(discord::fingerprint::user_agent())
        .build();
    if let Ok(client) = client {
        match client.get("https://discord.com/api/v9/applications/detectable").send().await {
            Ok(resp) if resp.status().is_success() => {
                if let Ok(bytes) = resp.bytes().await {
                    if let Some(db) = DetectableDb::from_json(&bytes) {
                        if !db.is_empty() {
                            if let Some(path) = cache_path() {
                                if let Some(parent) = path.parent() {
                                    let _ = std::fs::create_dir_all(parent);
                                }
                                let _ = std::fs::write(&path, &bytes);
                            }
                            log::info!("game_detect: fetched {} detectable games from Discord", db.games.len());
                            return db;
                        }
                    }
                }
            }
            Ok(resp) => log::warn!("game_detect: Discord detectable list returned HTTP {}", resp.status()),
            Err(e) => log::warn!("game_detect: couldn't fetch detectable games: {e}"),
        }
    }

    // Fall back to a stale cache if the network fetch failed.
    if let Some(path) = cache_path() {
        if let Ok(bytes) = std::fs::read(&path) {
            if let Some(db) = DetectableDb::from_json(&bytes) {
                log::info!("game_detect: using cached detectable games ({} entries)", db.games.len());
                return db;
            }
        }
    }
    DetectableDb::default()
}

/// Continuously scan for running games every 4 seconds and call `on_change`
/// whenever the list of detected games changes.
pub async fn serve<F>(on_change: F)
where
    F: Fn(Vec<DetectedGame>) + Send + Sync + 'static,
{
    let mut db = load_or_fetch_db().await;
    let mut active: HashMap<String, DetectedGame> = HashMap::new();
    let mut last_sent: Vec<DetectedGame> = Vec::new();
    let mut retries = 0u32;

    loop {
        if db.is_empty() && retries < 6 {
            retries += 1;
            tokio::time::sleep(Duration::from_secs(15)).await;
            db = load_or_fetch_db().await;
            continue;
        }

        let custom: Vec<CustomGameRule> = custom_rules().read().map(|g| g.clone()).unwrap_or_default();
        if !db.is_empty() || !custom.is_empty() {
            let mut candidates: HashSet<String> = db.by_basename.keys().cloned().collect();
            for rule in &custom {
                let norm = normalize_path(&rule.exe);
                let base = basename_of(&norm);
                if !base.is_empty() {
                    candidates.insert(base.to_string());
                }
            }
            let scanned = tokio::task::spawn_blocking(move || scan_running_processes(&candidates))
                .await
                .unwrap_or_default();

            let ts = now_ms();
            let mut next_active: HashMap<String, DetectedGame> = HashMap::new();
            let mut matched_exes: HashSet<String> = HashSet::new();

            for (app_id, name, icon, exe) in db.match_processes(&scanned) {
                matched_exes.insert(exe.clone());
                let key = format!("app:{app_id}");
                let entry = active.remove(&key).unwrap_or_else(|| {
                    log::info!("game_detect: started playing {name} ({app_id})");
                    DetectedGame { app_id, name, icon, exe, verified: true, start_ms: ts }
                });
                next_active.insert(key, entry);
            }

            // Match user-registered custom games not already matched by Discord's DB.
            for (proc_path, _) in &scanned {
                let norm = normalize_path(proc_path);
                let base = basename_of(&norm);
                if matched_exes.contains(base) {
                    continue;
                }
                for rule in &custom {
                    let rule_norm = normalize_path(&rule.exe);
                    let rule_base = basename_of(&rule_norm);
                    let hit = if rule_norm.contains('/') {
                        norm == rule_norm || norm.ends_with(&format!("/{rule_norm}"))
                    } else {
                        base == rule_base
                    };
                    if hit {
                        let key = format!("custom:{rule_base}");
                        let entry = active.remove(&key).unwrap_or_else(|| {
                            log::info!("game_detect: started custom game {} ({rule_base})", rule.name);
                            DetectedGame {
                                app_id: String::new(),
                                name: rule.name.clone(),
                                icon: None,
                                exe: rule_base.to_string(),
                                verified: false,
                                start_ms: ts,
                            }
                        });
                        next_active.insert(key, entry);
                        matched_exes.insert(base.to_string());
                        break;
                    }
                }
            }

            for (_, stopped) in active {
                log::info!("game_detect: stopped playing {} ({})", stopped.name, stopped.exe);
            }
            active = next_active;

            let mut list: Vec<DetectedGame> = active.values().cloned().collect();
            list.sort_by_key(|g| (g.start_ms, g.name.clone()));
            if list != last_sent {
                last_sent = list.clone();
                on_change(list);
            }
        }

        tokio::time::sleep(Duration::from_secs(4)).await;
    }
}

/// Enumerate currently running user applications/windows for the Registered
/// Games "Add it!" picker.
pub fn list_running_apps() -> Vec<RunningApp> {
    #[cfg(windows)]
    return win_scan::list_running_apps();
    #[cfg(target_os = "linux")]
    return linux_scan::list_running_apps();
    #[cfg(target_os = "macos")]
    return macos_scan::list_running_apps();
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    Vec::new()
}

#[cfg(windows)]
fn scan_running_processes(candidates: &HashSet<String>) -> Vec<(String, Vec<String>)> {
    win_scan::scan(candidates)
}

#[cfg(target_os = "linux")]
fn scan_running_processes(candidates: &HashSet<String>) -> Vec<(String, Vec<String>)> {
    linux_scan::scan(candidates)
}

#[cfg(target_os = "macos")]
fn scan_running_processes(candidates: &HashSet<String>) -> Vec<(String, Vec<String>)> {
    macos_scan::scan(candidates)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn scan_running_processes(_candidates: &HashSet<String>) -> Vec<(String, Vec<String>)> {
    Vec::new()
}

#[cfg(windows)]
mod win_scan {
    use super::{RunningApp, GENERIC_RUNTIMES};
    use std::collections::{HashMap, HashSet};

    #[repr(C)]
    struct Entry {
        size: u32,
        usage: u32,
        pid: u32,
        heap: usize,
        module: u32,
        threads: u32,
        parent: u32,
        prio: i32,
        flags: u32,
        exe: [u16; 260],
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> isize;
        fn Process32FirstW(snapshot: isize, entry: *mut Entry) -> i32;
        fn Process32NextW(snapshot: isize, entry: *mut Entry) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
        fn QueryFullProcessImageNameW(process: isize, flags: u32, exe_name: *mut u16, size: *mut u32) -> i32;
        fn CloseHandle(handle: isize) -> i32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn EnumWindows(cb: unsafe extern "system" fn(isize, isize) -> i32, lparam: isize) -> i32;
        fn IsWindowVisible(hwnd: isize) -> i32;
        fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
        fn GetWindowTextW(hwnd: isize, buf: *mut u16, max: i32) -> i32;
    }

    unsafe extern "system" fn enum_window_cb(hwnd: isize, lparam: isize) -> i32 {
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 {
            return 1;
        }
        let map = &mut *(lparam as *mut HashMap<u32, Vec<String>>);
        if let Some(titles) = map.get_mut(&pid) {
            let mut buf = [0u16; 256];
            let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            if len > 0 {
                let title = String::from_utf16_lossy(&buf[..len as usize]).to_ascii_lowercase();
                if !title.is_empty() {
                    titles.push(title);
                }
            }
        }
        1
    }

    unsafe extern "system" fn enum_visible_apps_cb(hwnd: isize, lparam: isize) -> i32 {
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let mut buf = [0u16; 256];
        let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if len <= 0 {
            return 1;
        }
        let title = String::from_utf16_lossy(&buf[..len as usize]).trim().to_string();
        if title.is_empty() {
            return 1;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 || pid == std::process::id() {
            return 1;
        }
        let list = &mut *(lparam as *mut Vec<(u32, String)>);
        list.push((pid, title));
        1
    }

    pub fn list_running_apps() -> Vec<RunningApp> {
        const SKIP: &[&str] = &[
            "explorer.exe",
            "applicationframehost.exe",
            "shellexperiencehost.exe",
            "startmenuexperiencehost.exe",
            "textinputhost.exe",
            "searchhost.exe",
            "discord-phoenix.exe",
            "dwm.exe",
            "systemsettings.exe",
            "taskmgr.exe",
        ];
        let mut windows: Vec<(u32, String)> = Vec::new();
        unsafe {
            let ptr = (&mut windows as *mut Vec<(u32, String)>) as isize;
            EnumWindows(enum_visible_apps_cb, ptr);
        }
        let mut seen: HashSet<String> = HashSet::new();
        let mut out = Vec::new();
        for (pid, title) in windows {
            let Some(path) = (unsafe { full_image_path(pid) }) else { continue };
            let exe = path.rsplit(['\\', '/']).next().unwrap_or(&path).to_ascii_lowercase();
            if exe.is_empty() || SKIP.contains(&exe.as_str()) || !seen.insert(exe.clone()) {
                continue;
            }
            out.push(RunningApp { exe, path, title });
        }
        out.sort_by(|a, b| a.title.to_ascii_lowercase().cmp(&b.title.to_ascii_lowercase()));
        out
    }

    pub fn scan(candidates: &HashSet<String>) -> Vec<(String, Vec<String>)> {
        let mut hits: Vec<(u32, String, bool)> = Vec::new();
        let mut need_titles: HashMap<u32, Vec<String>> = HashMap::new();

        unsafe {
            let snap = CreateToolhelp32Snapshot(2, 0);
            if snap == -1 {
                return Vec::new();
            }
            let mut e: Entry = std::mem::zeroed();
            e.size = std::mem::size_of::<Entry>() as u32;
            let mut more = Process32FirstW(snap, &mut e);
            while more != 0 {
                let len = e.exe.iter().position(|c| *c == 0).unwrap_or(e.exe.len());
                let exe = String::from_utf16_lossy(&e.exe[..len]);
                let lower = exe.to_ascii_lowercase();
                if candidates.contains(&lower) {
                    let full = full_image_path(e.pid).unwrap_or_else(|| lower.clone());
                    let is_generic = GENERIC_RUNTIMES.contains(&lower.as_str());
                    if is_generic {
                        need_titles.entry(e.pid).or_default();
                    }
                    hits.push((e.pid, full, is_generic));
                }
                more = Process32NextW(snap, &mut e);
            }
            CloseHandle(snap);

            if !need_titles.is_empty() {
                let ptr = (&mut need_titles as *mut HashMap<u32, Vec<String>>) as isize;
                EnumWindows(enum_window_cb, ptr);
            }
        }

        hits.into_iter()
            .map(|(pid, path, is_generic)| {
                let titles = if is_generic { need_titles.remove(&pid).unwrap_or_default() } else { Vec::new() };
                (path, titles)
            })
            .collect()
    }

    unsafe fn full_image_path(pid: u32) -> Option<String> {
        // PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
        let h = OpenProcess(0x1000, 0, pid);
        if h == 0 {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(h);
        if ok != 0 && len > 0 {
            Some(String::from_utf16_lossy(&buf[..len as usize]))
        } else {
            None
        }
    }
}

#[cfg(target_os = "linux")]
mod linux_scan {
    use super::RunningApp;
    use std::collections::HashSet;

    pub fn scan(candidates: &HashSet<String>) -> Vec<(String, Vec<String>)> {
        let mut out = Vec::new();
        let Ok(entries) = std::fs::read_dir("/proc") else { return out };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if !name.to_string_lossy().chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            let pid_dir = entry.path();
            let full = std::fs::read_link(pid_dir.join("exe"))
                .ok()
                .map(|p| p.to_string_lossy().into_owned())
                .or_else(|| std::fs::read_to_string(pid_dir.join("comm")).ok().map(|s| s.trim().to_string()));
            let Some(path) = full else { continue };
            let base = path.rsplit('/').next().unwrap_or(&path).to_ascii_lowercase();
            if candidates.contains(&base) {
                let cmdline = std::fs::read_to_string(pid_dir.join("cmdline"))
                    .ok()
                    .map(|s| vec![s.replace('\0', " ").to_ascii_lowercase()])
                    .unwrap_or_default();
                out.push((path, cmdline));
            }
        }
        out
    }

    pub fn list_running_apps() -> Vec<RunningApp> {
        const SKIP: &[&str] = &[
            "systemd", "bash", "sh", "zsh", "fish", "dbus-daemon", "pipewire",
            "wireplumber", "pulseaudio", "xorg", "xwayland", "gnome-shell",
            "kwin_wayland", "kwin_x11", "discord-phoenix", "sshd",
        ];
        let my_pid = std::process::id();
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        let Ok(entries) = std::fs::read_dir("/proc") else { return out };
        for entry in entries.flatten() {
            let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else { continue };
            if pid == my_pid {
                continue;
            }
            let Ok(exe_path) = std::fs::read_link(entry.path().join("exe")) else { continue };
            let path = exe_path.to_string_lossy().into_owned();
            let base = path.rsplit('/').next().unwrap_or(&path).to_string();
            let lower = base.to_ascii_lowercase();
            if lower.is_empty() || SKIP.contains(&lower.as_str()) || !seen.insert(lower.clone()) {
                continue;
            }
            out.push(RunningApp { exe: lower, path, title: base });
        }
        out.sort_by(|a, b| a.title.to_ascii_lowercase().cmp(&b.title.to_ascii_lowercase()));
        out
    }
}

#[cfg(target_os = "macos")]
mod macos_scan {
    use super::RunningApp;
    use std::collections::HashSet;

    pub fn scan(candidates: &HashSet<String>) -> Vec<(String, Vec<String>)> {
        let Ok(out) = std::process::Command::new("ps").args(["-axo", "comm="]).output() else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let path = line.trim();
            let base = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
            if candidates.contains(&base) {
                found.push((path.to_string(), vec![base]));
            }
        }
        found
    }

    pub fn list_running_apps() -> Vec<RunningApp> {
        let Ok(out) = std::process::Command::new("ps").args(["-axo", "comm="]).output() else {
            return Vec::new();
        };
        let mut seen = HashSet::new();
        let mut list = Vec::new();
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let path = line.trim();
            if !path.contains(".app/Contents/MacOS/") {
                continue;
            }
            let base = path.rsplit('/').next().unwrap_or(path);
            let lower = base.to_ascii_lowercase();
            if lower.is_empty() || lower == "discord-phoenix" || !seen.insert(lower.clone()) {
                continue;
            }
            let title = path
                .split(".app/")
                .next()
                .and_then(|s| s.rsplit('/').next())
                .unwrap_or(base)
                .to_string();
            list.push(RunningApp { exe: lower, path: path.to_string(), title });
        }
        list.sort_by(|a, b| a.title.to_ascii_lowercase().cmp(&b.title.to_ascii_lowercase()));
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_path_and_basename_and_skips_launchers() {
        let sample = br#"[
            {"id":"111","name":"Counter-Strike 2","executables":[{"os":"win32","name":"game/bin/win64/cs2.exe","is_launcher":false}]},
            {"id":"222","name":"Roblox","executables":[{"os":"win32","name":"RobloxPlayerBeta.exe","is_launcher":false},{"os":"win32","name":"RobloxPlayerLauncher.exe","is_launcher":true}]},
            {"id":"333","name":"Minecraft","executables":[{"os":"win32","name":"javaw.exe","is_launcher":false}]}
        ]"#;
        let db = DetectableDb::from_json_for_os(sample, "win32").unwrap();

        let procs = vec![
            (r"C:\Program Files (x86)\Steam\steamapps\common\Counter-Strike Global Offensive\game\bin\win64\cs2.exe".into(), vec![]),
            (r"C:\Users\Test\AppData\Local\Roblox\RobloxPlayerLauncher.exe".into(), vec![]),
            (r"C:\Program Files\Java\bin\javaw.exe".into(), vec!["intellij idea".into()]),
            (r"C:\Program Files\Java\bin\javaw.exe".into(), vec!["minecraft* 1.21.4 - multiplayer".into()]),
        ];
        let matched = db.match_processes(&procs);
        assert_eq!(
            matched,
            vec![
                ("111".into(), "Counter-Strike 2".into(), None, "cs2.exe".into()),
                ("333".into(), "Minecraft".into(), None, "javaw.exe".into())
            ]
        );
    }
}
