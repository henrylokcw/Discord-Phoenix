//! Rolling H.264 clip ring buffer for Discord (Phoenix)'s Clips feature.
//!
//! While Clipping is enabled, Go Live streams (and optional standalone Windows
//! clip capture) push encoded H.264 frames here. Pressing the clipping keybind
//! muxes the last `N` seconds starting on a clean IDR keyframe into a standard
//! `.mp4` file in the user's configured clips folder.

use crate::mp4::{self, Mp4Sample};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClipBufferConfig {
    pub enabled: bool,
    /// Maximum clip duration in seconds (15, 30, 60, or 120).
    pub max_seconds: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ClipBufferStatus {
    pub enabled: bool,
    pub buffered_secs: f32,
    pub frame_count: usize,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

#[derive(Clone, Debug)]
pub struct SavedClipMeta {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub duration_secs: f32,
    pub bytes: u64,
    pub frames: usize,
}

struct BufferedFrame {
    data: Vec<u8>,
    timestamp_90k: u32,
    keyframe: bool,
    captured_at: Instant,
}

struct ClipRing {
    enabled: bool,
    max_seconds: u32,
    width: u32,
    height: u32,
    fps: u32,
    frames: VecDeque<BufferedFrame>,
    total_bytes: usize,
}

impl Default for ClipRing {
    fn default() -> Self {
        Self {
            enabled: false,
            max_seconds: 30,
            width: 0,
            height: 0,
            fps: 30,
            frames: VecDeque::new(),
            total_bytes: 0,
        }
    }
}

/// Hard RAM ceiling for the clip ring buffer (192 MiB) so long high-bitrate
/// streams never grow memory unboundedly.
const MAX_RING_BYTES: usize = 192 * 1024 * 1024;

fn ring() -> &'static Mutex<ClipRing> {
    static RING: OnceLock<Mutex<ClipRing>> = OnceLock::new();
    RING.get_or_init(Default::default)
}

/// Configure whether the rolling clip buffer is active and how many seconds to keep.
pub fn set_clip_buffer_config(config: ClipBufferConfig) {
    if let Ok(mut r) = ring().lock() {
        r.enabled = config.enabled;
        r.max_seconds = config.max_seconds.clamp(15, 120);
        if !r.enabled {
            r.frames.clear();
            r.total_bytes = 0;
        } else {
            prune(&mut r);
        }
    }
}

/// Current status of the rolling clip buffer.
pub fn clip_buffer_status() -> ClipBufferStatus {
    let Ok(r) = ring().lock() else {
        return ClipBufferStatus::default();
    };
    let buffered_secs = match (r.frames.front(), r.frames.back()) {
        (Some(a), Some(b)) => b.captured_at.saturating_duration_since(a.captured_at).as_secs_f32(),
        _ => 0.0,
    };
    ClipBufferStatus {
        enabled: r.enabled,
        buffered_secs,
        frame_count: r.frames.len(),
        width: r.width,
        height: r.height,
        fps: r.fps,
    }
}

/// Clear all buffered frames (e.g. when switching capture source).
pub fn clear_clip_buffer() {
    if let Ok(mut r) = ring().lock() {
        r.frames.clear();
        r.total_bytes = 0;
    }
}

/// Push one encoded H.264 Annex-B frame into the rolling clip buffer.
pub(crate) fn push_frame(
    width: u32,
    height: u32,
    fps: u32,
    data: &[u8],
    timestamp_90k: u32,
    keyframe: bool,
) {
    if data.is_empty() {
        return;
    }
    let Ok(mut r) = ring().lock() else { return };
    if !r.enabled {
        return;
    }
    if r.width != width || r.height != height {
        r.frames.clear();
        r.total_bytes = 0;
        r.width = width;
        r.height = height;
    }
    r.fps = fps.max(1);
    // Don't accumulate delta frames before the first IDR keyframe.
    if r.frames.is_empty() && !keyframe {
        return;
    }
    let owned = data.to_vec();
    r.total_bytes += owned.len();
    r.frames.push_back(BufferedFrame {
        data: owned,
        timestamp_90k,
        keyframe,
        captured_at: Instant::now(),
    });
    prune(&mut r);
}

fn prune(r: &mut ClipRing) {
    // Keep one extra GOP (~6 s) so trimming to `max_seconds` still lands on a keyframe.
    let keep = Duration::from_secs(u64::from(r.max_seconds) + 6);
    let now = r.frames.back().map(|f| f.captured_at).unwrap_or_else(Instant::now);

    while r.frames.len() > 2 {
        let too_old = r
            .frames
            .front()
            .is_some_and(|f| now.saturating_duration_since(f.captured_at) > keep);
        let too_big = r.total_bytes > MAX_RING_BYTES;
        if !too_old && !too_big {
            break;
        }
        // Drop up to the next keyframe so the ring always begins on a clean IDR.
        let next_key = r.frames.iter().skip(1).position(|f| f.keyframe).map(|p| p + 1);
        let drop_count = next_key.unwrap_or(1);
        for _ in 0..drop_count {
            if let Some(old) = r.frames.pop_front() {
                r.total_bytes = r.total_bytes.saturating_sub(old.data.len());
            }
        }
    }
}

/// Snapshot the last `max_seconds` from the ring buffer and write a standard `.mp4`.
pub fn save_clip(path: &Path, max_seconds: u32) -> Result<SavedClipMeta, String> {
    let (width, height, fps, snapshot): (u32, u32, u32, Vec<(Vec<u8>, u32, bool)>) = {
        let r = ring().lock().map_err(|_| "Clip buffer lock poisoned".to_string())?;
        if r.frames.is_empty() {
            return Err("No recent video frames buffered yet — stream a game or enable background clipping first.".into());
        }
        let newest = r.frames.back().unwrap().captured_at;
        let window = Duration::from_secs(u64::from(max_seconds.clamp(5, 120)));
        let cutoff = newest.checked_sub(window).unwrap_or(newest);

        // Find the latest keyframe at or before the cutoff, else the first keyframe.
        let mut start_idx = 0usize;
        for (i, f) in r.frames.iter().enumerate() {
            if f.keyframe {
                if f.captured_at <= cutoff {
                    start_idx = i;
                } else {
                    if i > 0 && start_idx == 0 && !r.frames[0].keyframe {
                        start_idx = i;
                    }
                    break;
                }
            }
        }

        let snap = r
            .frames
            .iter()
            .skip(start_idx)
            .map(|f| (f.data.clone(), f.timestamp_90k, f.keyframe))
            .collect();
        (r.width, r.height, r.fps.max(1), snap)
    };

    if snapshot.is_empty() {
        return Err("No frames available in the selected clip window.".into());
    }

    let default_dur = (90_000u32 / fps).max(1);
    let mut samples: Vec<Mp4Sample<'_>> = Vec::with_capacity(snapshot.len());
    let mut total_90k = 0u64;
    for i in 0..snapshot.len() {
        let dur = if i + 1 < snapshot.len() {
            let delta = snapshot[i + 1].1.wrapping_sub(snapshot[i].1);
            if delta > 0 && delta < 90_000 * 2 {
                delta
            } else {
                default_dur
            }
        } else {
            default_dur
        };
        total_90k += u64::from(dur);
        samples.push(Mp4Sample {
            annex_b: &snapshot[i].0,
            duration_90k: dur,
            keyframe: snapshot[i].2,
        });
    }

    let bytes = mp4::mux_h264(width, height, &samples).map_err(|e| e.to_string())?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Couldn't create clips folder: {e}"))?;
    }
    let tmp = path.with_extension("mp4.tmp");
    std::fs::write(&tmp, &bytes).map_err(|e| format!("Couldn't write clip: {e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("Couldn't finalize clip file: {e}"))?;

    Ok(SavedClipMeta {
        path: path.to_path_buf(),
        width,
        height,
        duration_secs: total_90k as f32 / 90_000.0,
        bytes: bytes.len() as u64,
        frames: samples.len(),
    })
}
