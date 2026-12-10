//! Keys read system-wide (also while RustCord isn't the focused window):
//! Push-to-Talk's shortcut. Windows only; elsewhere nothing is ever pressed.
//!
//! While Push to Talk is on, a small thread looks at the key every 8 ms and
//! tells the voice engine whether to send; with it off the thread sleeps.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Once;

/// The Push-to-Talk key (a Windows virtual-key code); 0 = voice activity.
static PTT_KEY: AtomicU32 = AtomicU32::new(0);
static WATCHER: Once = Once::new();

/// How long you keep sending after letting go (Discord's default release delay).
const RELEASE_MS: u64 = 20;

#[cfg(windows)]
pub fn pressed(vk: u32) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    vk != 0 && unsafe { GetAsyncKeyState(vk as i32) } as u16 & 0x8000 != 0
}

#[cfg(not(windows))]
pub fn pressed(_: u32) -> bool {
    false
}

/// A key or extra mouse button that is down right now (for recording a
/// shortcut). The left and right mouse buttons don't count: they're how you
/// click the button that records.
pub fn any_pressed() -> Option<u32> {
    // 4 middle button, 5/6 side buttons, 8.. keyboard. The generic Shift /
    // Ctrl / Alt codes (0x10–0x12) are skipped for their left/right ones.
    (4..=254u32).filter(|vk| !matches!(vk, 7 | 0x10..=0x12)).find(|vk| pressed(*vk))
}

/// The middle mouse button's code.
pub const MIDDLE_BUTTON: u32 = 4;

/// Whether `vk` is the Push-to-Talk key right now.
pub fn is_push_to_talk(vk: u32) -> bool {
    vk != 0 && PTT_KEY.load(Ordering::Acquire) == vk
}

/// What to call a key in the settings.
pub fn name(vk: u32) -> String {
    match vk {
        0 => "None".into(),
        MIDDLE_BUTTON => "Middle Mouse".into(),
        5 => "Mouse 4".into(),
        6 => "Mouse 5".into(),
        0x08 => "Backspace".into(),
        0x09 => "Tab".into(),
        0x0d => "Enter".into(),
        0x13 => "Pause".into(),
        0x14 => "Caps Lock".into(),
        0x1b => "Esc".into(),
        0x20 => "Space".into(),
        0x21 => "Page Up".into(),
        0x22 => "Page Down".into(),
        0x23 => "End".into(),
        0x24 => "Home".into(),
        0x25 => "Left".into(),
        0x26 => "Up".into(),
        0x27 => "Right".into(),
        0x28 => "Down".into(),
        0x2d => "Insert".into(),
        0x2e => "Delete".into(),
        0x30..=0x39 | 0x41..=0x5a => char::from_u32(vk).map(String::from).unwrap_or_default(),
        0x60..=0x69 => format!("Numpad {}", vk - 0x60),
        0x6a => "Numpad *".into(),
        0x6b => "Numpad +".into(),
        0x6d => "Numpad -".into(),
        0x6e => "Numpad .".into(),
        0x6f => "Numpad /".into(),
        0x70..=0x87 => format!("F{}", vk - 0x6f),
        0x90 => "Num Lock".into(),
        0x91 => "Scroll Lock".into(),
        0xa0 => "Left Shift".into(),
        0xa1 => "Right Shift".into(),
        0xa2 => "Left Ctrl".into(),
        0xa3 => "Right Ctrl".into(),
        0xa4 => "Left Alt".into(),
        0xa5 => "Right Alt".into(),
        0xba => ";".into(),
        0xbb => "=".into(),
        0xbc => ",".into(),
        0xbd => "-".into(),
        0xbe => ".".into(),
        0xbf => "/".into(),
        0xc0 => "`".into(),
        0xdb => "[".into(),
        0xdc => "\\".into(),
        0xdd => "]".into(),
        0xde => "'".into(),
        other => format!("Key {other:#04x}"),
    }
}

/// Voice & Video → Input Mode: `Some(key)` sends your microphone only while
/// that key is held; `None` goes back to voice activity.
pub fn set_push_to_talk(key: Option<u32>) {
    let key = key.filter(|k| *k != 0);
    let before = PTT_KEY.swap(key.unwrap_or(0), Ordering::AcqRel);
    if key.is_none() {
        voice::set_push_to_talk(None);
        return;
    }
    // (Called again with the same key, e.g. while a volume slider moves: a
    // held key must stay held.)
    if before == 0 {
        voice::set_push_to_talk(Some(false));
    }
    WATCHER.call_once(|| {
        let _ = std::thread::Builder::new().name("rustcord-ptt".into()).spawn(|| {
            let mut released_at: Option<std::time::Instant> = None;
            let mut sending = false;
            loop {
                let vk = PTT_KEY.load(Ordering::Acquire);
                if vk == 0 {
                    sending = false;
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    continue;
                }
                let want = if pressed(vk) {
                    released_at = None;
                    true
                } else {
                    let since = *released_at.get_or_insert_with(std::time::Instant::now);
                    sending && since.elapsed() < std::time::Duration::from_millis(RELEASE_MS)
                };
                if want != sending {
                    sending = want;
                    // (Checked again: the mode may have changed while RustCord looked.)
                    if PTT_KEY.load(Ordering::Acquire) != 0 {
                        voice::set_push_to_talk(Some(sending));
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(8));
            }
        });
    });
}

// ============================================================================
// Modifier + key global shortcuts (Game Overlay lock toggle, Clips capture)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct KeyCombo {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// Windows virtual-key code (e.g. `0xC0` for `` ` ``, `0x43` for `C`). `0` = unbound.
    pub vk: u32,
}

impl Default for KeyCombo {
    fn default() -> Self {
        Self { ctrl: false, alt: false, shift: false, vk: 0 }
    }
}

impl KeyCombo {
    /// Discord's default Game Overlay lock toggle: `SHIFT + \``.
    pub const fn default_overlay() -> Self {
        Self { ctrl: false, alt: false, shift: true, vk: 0xC0 }
    }

    /// Discord's default Clips keybind: `ALT + C`.
    pub const fn default_clip() -> Self {
        Self { ctrl: false, alt: true, shift: false, vk: 0x43 }
    }

    pub fn is_bound(self) -> bool {
        self.vk != 0
    }

    pub fn pack(self) -> u32 {
        (self.vk & 0xFFFF)
            | (u32::from(self.ctrl) << 16)
            | (u32::from(self.alt) << 17)
            | (u32::from(self.shift) << 18)
    }

    pub fn unpack(bits: u32) -> Self {
        Self {
            vk: bits & 0xFFFF,
            ctrl: (bits & (1 << 16)) != 0,
            alt: (bits & (1 << 17)) != 0,
            shift: (bits & (1 << 18)) != 0,
        }
    }

    /// Human-readable label matching Discord's keybind pill (`SHIFT + \``, `ALT + C`).
    pub fn label(self) -> String {
        if self.vk == 0 {
            return "No Keybind Set".into();
        }
        let mut parts: Vec<String> = Vec::with_capacity(4);
        if self.ctrl {
            parts.push("CTRL".into());
        }
        if self.alt {
            parts.push("ALT".into());
        }
        if self.shift {
            parts.push("SHIFT".into());
        }
        parts.push(name(self.vk).to_ascii_uppercase());
        parts.join(" + ")
    }

    /// True if all modifiers and the primary key are currently held (Windows global).
    pub fn is_down_global(self) -> bool {
        if self.vk == 0 {
            return false;
        }
        let ctrl_down = pressed(0xA2) || pressed(0xA3);
        let alt_down = pressed(0xA4) || pressed(0xA5);
        let shift_down = pressed(0xA0) || pressed(0xA1);
        ctrl_down == self.ctrl && alt_down == self.alt && shift_down == self.shift && pressed(self.vk)
    }

    /// Check if this combo was just pressed inside egui (cross-platform fallback
    /// for Linux/macOS and when Discord (Phoenix) is focused).
    pub fn pressed_in_egui(self, ctx: &eframe::egui::Context) -> bool {
        let Some(key) = vk_to_egui(self.vk) else { return false };
        ctx.input(|i| {
            i.modifiers.ctrl == self.ctrl
                && i.modifiers.alt == self.alt
                && i.modifiers.shift == self.shift
                && i.key_pressed(key)
        })
    }

    /// Record a new keybind from egui keyboard input (works on Windows, macOS, and Linux).
    pub fn record_from_egui(ctx: &eframe::egui::Context) -> Option<Self> {
        ctx.input(|i| {
            for ev in &i.events {
                if let eframe::egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. } = ev {
                    if *key == eframe::egui::Key::Escape {
                        continue;
                    }
                    if let Some(vk) = egui_to_vk(*key) {
                        return Some(Self {
                            ctrl: modifiers.ctrl || modifiers.mac_cmd,
                            alt: modifiers.alt,
                            shift: modifiers.shift,
                            vk,
                        });
                    }
                }
            }
            None
        })
    }
}

fn vk_to_egui(vk: u32) -> Option<eframe::egui::Key> {
    use eframe::egui::Key;
    Some(match vk {
        0x30 => Key::Num0,
        0x31 => Key::Num1,
        0x32 => Key::Num2,
        0x33 => Key::Num3,
        0x34 => Key::Num4,
        0x35 => Key::Num5,
        0x36 => Key::Num6,
        0x37 => Key::Num7,
        0x38 => Key::Num8,
        0x39 => Key::Num9,
        0x41 => Key::A,
        0x42 => Key::B,
        0x43 => Key::C,
        0x44 => Key::D,
        0x45 => Key::E,
        0x46 => Key::F,
        0x47 => Key::G,
        0x48 => Key::H,
        0x49 => Key::I,
        0x4A => Key::J,
        0x4B => Key::K,
        0x4C => Key::L,
        0x4D => Key::M,
        0x4E => Key::N,
        0x4F => Key::O,
        0x50 => Key::P,
        0x51 => Key::Q,
        0x52 => Key::R,
        0x53 => Key::S,
        0x54 => Key::T,
        0x55 => Key::U,
        0x56 => Key::V,
        0x57 => Key::W,
        0x58 => Key::X,
        0x59 => Key::Y,
        0x5A => Key::Z,
        0x70 => Key::F1,
        0x71 => Key::F2,
        0x72 => Key::F3,
        0x73 => Key::F4,
        0x74 => Key::F5,
        0x75 => Key::F6,
        0x76 => Key::F7,
        0x77 => Key::F8,
        0x78 => Key::F9,
        0x79 => Key::F10,
        0x7A => Key::F11,
        0x7B => Key::F12,
        0xC0 => Key::Backtick,
        0x20 => Key::Space,
        0x09 => Key::Tab,
        0x0D => Key::Enter,
        0x2D => Key::Insert,
        0x2E => Key::Delete,
        0x24 => Key::Home,
        0x23 => Key::End,
        0x21 => Key::PageUp,
        0x22 => Key::PageDown,
        0xBA => Key::Semicolon,
        0xBB => Key::Equals,
        0xBC => Key::Comma,
        0xBD => Key::Minus,
        0xBE => Key::Period,
        0xBF => Key::Slash,
        0xDB => Key::OpenBracket,
        0xDC => Key::Backslash,
        0xDD => Key::CloseBracket,
        0xDE => Key::Quote,
        _ => return None,
    })
}

fn egui_to_vk(key: eframe::egui::Key) -> Option<u32> {
    use eframe::egui::Key;
    Some(match key {
        Key::Num0 => 0x30,
        Key::Num1 => 0x31,
        Key::Num2 => 0x32,
        Key::Num3 => 0x33,
        Key::Num4 => 0x34,
        Key::Num5 => 0x35,
        Key::Num6 => 0x36,
        Key::Num7 => 0x37,
        Key::Num8 => 0x38,
        Key::Num9 => 0x39,
        Key::A => 0x41,
        Key::B => 0x42,
        Key::C => 0x43,
        Key::D => 0x44,
        Key::E => 0x45,
        Key::F => 0x46,
        Key::G => 0x47,
        Key::H => 0x48,
        Key::I => 0x49,
        Key::J => 0x4A,
        Key::K => 0x4B,
        Key::L => 0x4C,
        Key::M => 0x4D,
        Key::N => 0x4E,
        Key::O => 0x4F,
        Key::P => 0x50,
        Key::Q => 0x51,
        Key::R => 0x52,
        Key::S => 0x53,
        Key::T => 0x54,
        Key::U => 0x55,
        Key::V => 0x56,
        Key::W => 0x57,
        Key::X => 0x58,
        Key::Y => 0x59,
        Key::Z => 0x5A,
        Key::F1 => 0x70,
        Key::F2 => 0x71,
        Key::F3 => 0x72,
        Key::F4 => 0x73,
        Key::F5 => 0x74,
        Key::F6 => 0x75,
        Key::F7 => 0x76,
        Key::F8 => 0x77,
        Key::F9 => 0x78,
        Key::F10 => 0x79,
        Key::F11 => 0x7A,
        Key::F12 => 0x7B,
        Key::Backtick => 0xC0,
        Key::Space => 0x20,
        Key::Tab => 0x09,
        Key::Enter => 0x0D,
        Key::Insert => 0x2D,
        Key::Delete => 0x2E,
        Key::Home => 0x24,
        Key::End => 0x23,
        Key::PageUp => 0x21,
        Key::PageDown => 0x22,
        Key::Semicolon => 0xBA,
        Key::Equals => 0xBB,
        Key::Comma => 0xBC,
        Key::Minus => 0xBD,
        Key::Period => 0xBE,
        Key::Slash => 0xBF,
        Key::OpenBracket => 0xDB,
        Key::Backslash => 0xDC,
        Key::CloseBracket => 0xDD,
        Key::Quote => 0xDE,
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlobalShortcut {
    ToggleOverlayLock,
    SaveClip,
}

static OVERLAY_COMBO: AtomicU32 = AtomicU32::new(0);
static CLIP_COMBO: AtomicU32 = AtomicU32::new(0);

pub fn set_overlay_combo(combo: KeyCombo) {
    OVERLAY_COMBO.store(combo.pack(), Ordering::Release);
}

pub fn set_clip_combo(combo: KeyCombo) {
    CLIP_COMBO.store(combo.pack(), Ordering::Release);
}

/// Start polling global shortcuts (`SHIFT + \`` for Overlay Lock, `ALT + C`
/// for Clips) on Windows so they work even while inside a game.
pub fn start_global_shortcuts(ctx: eframe::egui::Context) -> std::sync::mpsc::Receiver<GlobalShortcut> {
    let (tx, rx) = std::sync::mpsc::channel();
    #[cfg(windows)]
    {
        let _ = std::thread::Builder::new()
            .name("phoenix-shortcuts".into())
            .spawn(move || {
                let mut prev_overlay = false;
                let mut prev_clip = false;
                loop {
                    let ov = KeyCombo::unpack(OVERLAY_COMBO.load(Ordering::Acquire));
                    let cl = KeyCombo::unpack(CLIP_COMBO.load(Ordering::Acquire));
                    if !ov.is_bound() && !cl.is_bound() {
                        prev_overlay = false;
                        prev_clip = false;
                        std::thread::sleep(std::time::Duration::from_millis(200));
                        continue;
                    }
                    let ov_down = ov.is_down_global();
                    if ov_down && !prev_overlay {
                        let _ = tx.send(GlobalShortcut::ToggleOverlayLock);
                        ctx.request_repaint();
                    }
                    prev_overlay = ov_down;

                    let cl_down = cl.is_down_global();
                    if cl_down && !prev_clip {
                        let _ = tx.send(GlobalShortcut::SaveClip);
                        ctx.request_repaint();
                    }
                    prev_clip = cl_down;

                    std::thread::sleep(std::time::Duration::from_millis(16));
                }
            });
    }
    #[cfg(not(windows))]
    {
        let _ = (tx, ctx);
    }
    rx
}
