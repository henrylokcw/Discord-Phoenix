//! Clips manager for Discord (Phoenix): keeps the rolling H.264 clip ring
//! buffer synchronized with Settings → Clips, handles `ALT + C` (or custom)
//! clip capture into standard `.mp4` files, and maintains the Saved Clips
//! library so users can open, share to chat, or delete recorded clips.

use crate::app::RustCord;
use crate::features::ClipsPrefs;
use eframe::egui::{self, Color32};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant, UNIX_EPOCH};

#[derive(Clone, Debug)]
pub struct SavedClip {
    pub path: PathBuf,
    pub filename: String,
    pub size_bytes: u64,
    pub modified_secs: u64,
}

#[derive(Default)]
pub struct ClipsManager {
    recorder: Option<voice::ClipRecorder>,
    recorder_key: Option<(u32, u32, u32)>,
    recorder_error: Option<String>,
    saving: bool,
    save_rx: Option<Receiver<Result<voice::SavedClipMeta, String>>>,
    pub library: Vec<SavedClip>,
    last_scan: Option<Instant>,
}

impl ClipsManager {
    pub fn is_saving(&self) -> bool {
        self.saving
    }

    pub fn recorder_error(&self) -> Option<&str> {
        self.recorder_error.as_deref()
    }

    pub fn is_background_capturing(&self) -> bool {
        self.recorder.is_some()
    }

    /// Keep the rolling clip ring buffer and optional Windows standalone
    /// background recorder synchronized with `prefs` and Go Live state.
    pub fn sync(&mut self, prefs: &ClipsPrefs, is_streaming: bool) {
        voice::set_clip_buffer_config(voice::ClipBufferConfig {
            enabled: prefs.enabled,
            max_seconds: prefs.length_secs,
        });

        if !prefs.enabled || is_streaming {
            if self.recorder.take().is_some() {
                log::info!("clips: stopped standalone capture");
            }
            self.recorder_key = None;
            if !prefs.enabled {
                self.recorder_error = None;
            }
            return;
        }

        let want_key = (prefs.resolution, prefs.fps, prefs.quality_pct);
        if self.recorder.is_some() && self.recorder_key == Some(want_key) {
            return;
        }
        // Only retry once per setting change if capture failed (e.g. non-Windows).
        if self.recorder_key == Some(want_key) && self.recorder_error.is_some() {
            return;
        }

        self.recorder = None;
        self.recorder_key = Some(want_key);
        match voice::ClipRecorder::start(prefs.resolution, prefs.fps, prefs.quality_pct) {
            Ok(rec) => {
                log::info!(
                    "clips: started standalone capture ({}p @ {} fps, {}% quality)",
                    prefs.resolution,
                    prefs.fps,
                    prefs.quality_pct
                );
                self.recorder = Some(rec);
                self.recorder_error = None;
            }
            Err(e) => {
                log::info!("clips: standalone capture inactive: {e}");
                self.recorder_error = Some(e.to_string());
            }
        }
    }

    /// Scan the user's configured storage folder for saved `.mp4` clips.
    pub fn refresh_library(&mut self, storage_dir: &str, force: bool) {
        if !force && self.last_scan.is_some_and(|t| t.elapsed() < Duration::from_secs(3)) {
            return;
        }
        self.last_scan = Some(Instant::now());
        let dir = Path::new(storage_dir);
        let mut items = Vec::new();
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("mp4")) {
                    let meta = entry.metadata().ok();
                    let size_bytes = meta.as_ref().map(|m| m.len()).unwrap_or(0);
                    let modified_secs = meta
                        .and_then(|m| m.modified().ok())
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    let filename = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    items.push(SavedClip { path, filename, size_bytes, modified_secs });
                }
            }
        }
        items.sort_by(|a, b| b.modified_secs.cmp(&a.modified_secs));
        self.library = items;
    }

    pub fn stop(&mut self) {
        self.recorder = None;
    }
}

fn sanitize_name(raw: &str) -> String {
    let mut out: String = raw
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    while out.contains("__") {
        out = out.replace("__", "_");
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "Clip".into()
    } else {
        trimmed.chars().take(32).collect()
    }
}

/// Open a folder or `.mp4` file in the operating system's default viewer.
pub fn open_in_os(path: &Path) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", &path.to_string_lossy()])
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(path).spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let _ = std::process::Command::new("xdg-open").arg(path).spawn();
    }
}

impl RustCord {
    /// Keep Clips buffer, standalone capture, and finished saves polled every frame.
    pub fn pump_clips(&mut self) {
        let streaming = self.go_live.is_some();
        self.clips.sync(&self.prefs.clips, streaming);

        let done = self.clips.save_rx.as_ref().and_then(|rx| rx.try_recv().ok());
        if let Some(res) = done {
            self.clips.save_rx = None;
            self.clips.saving = false;
            match res {
                Ok(meta) => {
                    let fname = meta
                        .path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "clip.mp4".into());
                    let mb = meta.bytes as f64 / (1024.0 * 1024.0);
                    let summary = format!("Saved {fname} ({:.1}s, {:.1} MB)", meta.duration_secs, mb);
                    log::info!("clips: {summary}");
                    if self.prefs.clips.reminders {
                        self.toast(summary.clone(), false);
                        if self.overlay_visible() && self.prefs.overlay.widget_notifications {
                            self.overlay.push_notification(
                                "Clip Saved!",
                                summary,
                                Color32::from_rgb(0x23, 0xa5, 0x5a),
                                None,
                            );
                        }
                    }
                    self.clips.refresh_library(&self.prefs.clips.storage_dir, true);
                }
                Err(e) => {
                    log::warn!("clips: save failed: {e}");
                    self.toast(format!("Couldn't save clip: {e}"), true);
                }
            }
        }
    }

    /// Trigger saving the last N seconds from the rolling clip buffer to an `.mp4` file.
    pub fn trigger_save_clip(&mut self, ctx: &egui::Context) {
        if !self.prefs.clips.enabled {
            self.toast("Enable Clipping in Settings → Clips first.", true);
            return;
        }
        if self.clips.saving {
            return;
        }
        let dir = PathBuf::from(&self.prefs.clips.storage_dir);
        let game = self
            .detected_games
            .first()
            .map(|g| sanitize_name(&g.name))
            .unwrap_or_else(|| "Desktop".into());
        let stamp = chrono::Local::now().format("%Y%m%d_%H%M%S");
        let path = dir.join(format!("DiscordPhoenix_{game}_{stamp}.mp4"));
        let max_secs = self.prefs.clips.length_secs;
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx_clone = ctx.clone();
        self.clips.saving = true;
        self.clips.save_rx = Some(rx);

        let _ = std::thread::Builder::new().name("phoenix-clip-save".into()).spawn(move || {
            let res = voice::save_clip(&path, max_secs);
            let _ = tx.send(res);
            ctx_clone.request_repaint();
        });
    }
}
