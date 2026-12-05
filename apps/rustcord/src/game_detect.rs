//! Automatic game detection, like Discord's desktop client: fetches Discord's
//! official `/applications/detectable` database (cached on disk for 24 h) and
//! periodically scans running processes to detect active games, tracking each
//! game's start timestamp so your profile shows "Playing <Game>".

use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// One currently detected running game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedGame {
    pub app_id: String,
    pub name: String,
    pub start_ms: u64,
}

impl DetectedGame {
    /// Convert into a Discord gateway Op 3 activity object (`type: 0` = Playing).
    pub fn to_gateway(&self) -> Value {
        json!({
            "application_id": self.app_id,
            "name": self.name,
            "type": 0,
            "created_at": self.start_ms,
            "timestamps": { "start": self.start_ms },
        })
    }
}

#[derive(Debug, Deserialize)]
struct RawDetectable {
    id: String,
    name: String,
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
    "python.exe",
    "pythonw.exe",
    "node.exe",
    "electron.exe",
    "nw.exe",
    "dotnet.exe",
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
];

fn normalize_path(s: &str) -> String {
    s.trim().trim_start_matches('>').replace('\\', "/").to_ascii_lowercase()
}

fn basename_of(norm: &str) -> &str {
    norm.rsplit('/').next().unwrap_or(norm)
}

impl DetectableDb {
    pub fn from_json(bytes: &[u8]) -> Option<Self> {
        let raw: Vec<RawDetectable> = serde_json::from_slice(bytes).ok()?;
        let mut db = Self::default();
        for g in raw {
            let mut rules = Vec::new();
            for exe in g.executables {
                if exe.os != "win32" || exe.is_launcher {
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
    pub fn match_processes(&self, procs: &[(String, Vec<String>)]) -> Vec<(String, String)> {
        let mut found: Vec<(String, String)> = Vec::new();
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
                    found.push((game.id.clone(), game.name.clone()));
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
            || (game_lower == "minecraft" && (t.contains("minecraft") || t.contains("lunar client") || t.contains("badlion") || t.contains("feather client")))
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

        if !db.is_empty() {
            let candidates: HashSet<String> = db.by_basename.keys().cloned().collect();
            let scanned = tokio::task::spawn_blocking(move || scan_running_processes(&candidates))
                .await
                .unwrap_or_default();
            let matched = db.match_processes(&scanned);
            let ts = now_ms();
            let mut next_active: HashMap<String, DetectedGame> = HashMap::new();
            for (app_id, name) in matched {
                let entry = active.remove(&app_id).unwrap_or_else(|| {
                    log::info!("game_detect: started playing {name} ({app_id})");
                    DetectedGame { app_id: app_id.clone(), name, start_ms: ts }
                });
                next_active.insert(app_id, entry);
            }
            for (_, stopped) in active {
                log::info!("game_detect: stopped playing {} ({})", stopped.name, stopped.app_id);
            }
            active = next_active;

            let mut list: Vec<DetectedGame> = active.values().cloned().collect();
            list.sort_by_key(|g| (g.start_ms, g.app_id.clone()));
            if list != last_sent {
                last_sent = list.clone();
                on_change(list);
            }
        }

        tokio::time::sleep(Duration::from_secs(4)).await;
    }
}

#[cfg(windows)]
fn scan_running_processes(candidates: &HashSet<String>) -> Vec<(String, Vec<String>)> {
    win_scan::scan(candidates)
}

#[cfg(not(windows))]
fn scan_running_processes(_candidates: &HashSet<String>) -> Vec<(String, Vec<String>)> {
    Vec::new()
}

#[cfg(windows)]
mod win_scan {
    use super::{GENERIC_RUNTIMES};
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
        let db = DetectableDb::from_json(sample).unwrap();

        let procs = vec![
            (r"C:\Program Files (x86)\Steam\steamapps\common\Counter-Strike Global Offensive\game\bin\win64\cs2.exe".into(), vec![]),
            (r"C:\Users\Test\AppData\Local\Roblox\RobloxPlayerLauncher.exe".into(), vec![]),
            (r"C:\Program Files\Java\bin\javaw.exe".into(), vec!["intellij idea".into()]),
            (r"C:\Program Files\Java\bin\javaw.exe".into(), vec!["minecraft* 1.21.4 - multiplayer".into()]),
        ];
        let matched = db.match_processes(&procs);
        assert_eq!(matched, vec![("111".into(), "Counter-Strike 2".into()), ("333".into(), "Minecraft".into())]);
    }
}
