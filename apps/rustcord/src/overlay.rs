//! Official Discord Overlay v3 style Game Overlay for Discord (Phoenix).
//!
//! - **Unlocked (`SHIFT + \``):** Full-monitor semi-transparent layout overlay
//!   with the top-right toolbar (`Widgets`, `Hide All`, `Reset Default Layout`,
//!   `Settings`, `Close`) and 6 independent draggable, pinnable widgets
//!   (`Quick Actions`, `Notifications`, `Voice`, `Activity`, `Video`, `Streams`).
//! - **Locked (in-game):** Only pinned widgets float independently at their
//!   saved screen coordinates as compact, click-through, non-activating HUDs.

use crate::app::{RustCord, SettingsTab};
use crate::features::WidgetLayout;
use crate::style::{icon, icon_font, overlay as ov_tint};
use discord::model::Id;
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Button, Color32, FontId, Frame, Layout, Margin, Rect,
    RichText, Sense, Stroke, TextEdit, Ui, ViewportCommand, ViewportId,
};
use std::time::{Duration, Instant};

const BRAND: Color32 = Color32::from_rgb(0x58, 0x65, 0xf2);
const SPEAKING_GREEN: Color32 = Color32::from_rgb(0x23, 0xa5, 0x5a);
const DANGER_RED: Color32 = Color32::from_rgb(0xed, 0x42, 0x45);
const NOTIF_TTL: Duration = Duration::from_secs(7);

const TITLE_CANVAS: &str = "Discord (Phoenix) Overlay Layout";
const TITLE_VOICE: &str = "Discord (Phoenix) Overlay - Voice";
const TITLE_ACTIONS: &str = "Discord (Phoenix) Overlay - Actions";
const TITLE_ACTIVITY: &str = "Discord (Phoenix) Overlay - Activity";
const TITLE_NOTIFS: &str = "Discord (Phoenix) Overlay - Notices";

#[derive(Clone, Debug)]
pub struct OverlayNotification {
    pub id: u64,
    pub title: String,
    pub body: String,
    pub accent: Color32,
    pub created_at: Instant,
    /// Optional channel for inline quick-reply (Messages notification).
    pub reply_channel: Option<Id>,
    pub reply_draft: String,
}

#[derive(Default)]
pub struct OverlayState {
    /// Manual preview toggle from Settings → Game Overlay or VC Activities button.
    pub preview_open: bool,
    /// When unlocked (`SHIFT + \``), shows the full-screen Discord Overlay v3 layout canvas.
    pub unlocked: bool,
    /// Whether the top-right `Widgets` dropdown menu is open inside the unlocked canvas.
    pub widgets_menu_open: bool,
    /// Tracks which game session already received the Welcome / Go Live notice.
    pub welcomed_key: Option<String>,
    /// Active overlay toast notifications.
    pub notifications: Vec<OverlayNotification>,
    next_notif_id: u64,
}

impl OverlayState {
    pub fn push_notification(
        &mut self,
        title: impl Into<String>,
        body: impl Into<String>,
        accent: Color32,
        reply_channel: Option<Id>,
    ) {
        self.next_notif_id += 1;
        self.notifications.push(OverlayNotification {
            id: self.next_notif_id,
            title: title.into(),
            body: body.into(),
            accent,
            created_at: Instant::now(),
            reply_channel,
            reply_draft: String::new(),
        });
        if self.notifications.len() > 3 {
            let drain = self.notifications.len() - 3;
            self.notifications.drain(0..drain);
        }
    }

    pub fn prune_expired(&mut self) {
        if self.unlocked {
            return;
        }
        self.notifications.retain(|n| n.created_at.elapsed() < NOTIF_TTL);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WidgetKind {
    QuickActions,
    Notifications,
    Voice,
    Activity,
    Video,
    Streams,
}

enum OverlayAction {
    ToggleMute,
    ToggleDeafen,
    ToggleCamera,
    OpenGoLive,
    DisconnectVoice,
    SaveClip,
    OpenSoundboard,
    LockOverlay,
    OpenOverlaySettings,
    ToggleWidgetsMenu,
    ToggleHideAll,
    ResetLayout,
    ToggleWidgetEnabled(WidgetKind),
    ToggleWidgetPinned(WidgetKind),
    MoveWidget(WidgetKind, f32, f32),
    InviteFriend(Id),
    DismissNotif(u64),
    QuickReply { channel: Id, text: String },
}

#[derive(Clone)]
struct VoiceRowData {
    name: String,
    avatar: Option<String>,
    speaking: bool,
    muted: bool,
    deafened: bool,
}

#[derive(Clone)]
struct FriendRow {
    id: Id,
    name: String,
    avatar: Option<String>,
    sub: String,
}

#[derive(Clone)]
struct GameSnap {
    name: String,
    icon_url: Option<String>,
    verified: bool,
    elapsed: String,
}

fn format_elapsed_mmss(start_ms: u64) -> String {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let total_secs = now_ms.saturating_sub(start_ms) / 1000;
    let h = total_secs / 3600;
    let m = (total_secs % 3600) / 60;
    let s = total_secs % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Draw a dashed rounded rectangle border (exact Discord Overlay v3 unlocked widget frame).
fn paint_dashed_rect(p: &egui::Painter, rect: Rect, stroke: Stroke) {
    let dash = 5.0;
    let gap = 4.0;
    let draw_edge = |a: egui::Pos2, b: egui::Pos2| {
        let delta = b - a;
        let len = delta.length();
        if len < 1.0 {
            return;
        }
        let dir = delta / len;
        let mut t = 0.0;
        while t < len {
            let t2 = (t + dash).min(len);
            p.line_segment([a + dir * t, a + dir * t2], stroke);
            t += dash + gap;
        }
    };
    let r = rect.shrink(1.0);
    draw_edge(r.left_top(), r.right_top());
    draw_edge(r.right_top(), r.right_bottom());
    draw_edge(r.right_bottom(), r.left_bottom());
    draw_edge(r.left_bottom(), r.left_top());
}

/// Draw the mini widget control strip (`Label   ⚙  📌  👁`) above/below a widget when unlocked.
fn paint_widget_controls(
    ui: &mut Ui,
    label: &str,
    pinned: bool,
    kind: WidgetKind,
    actions: &mut Vec<OverlayAction>,
) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(RichText::new(label).size(11.5).strong().color(Color32::from_rgb(225, 228, 236)));

        let gear = ui
            .add(Button::new(RichText::new(icon::SETTINGS).font(icon_font(11.5)).color(Color32::from_rgb(190, 195, 206))).fill(Color32::TRANSPARENT))
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Overlay Settings");
        if gear.clicked() {
            actions.push(OverlayAction::OpenOverlaySettings);
        }

        let pin_btn = ui
            .add(
                Button::new(
                    RichText::new(icon::PIN)
                        .font(icon_font(11.0))
                        .color(if pinned { Color32::WHITE } else { Color32::from_rgb(185, 190, 200) }),
                )
                .fill(if pinned { BRAND } else { ov_tint(0.14) })
                .rounding(10.0),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(if pinned { "Pinned (visible in-game while locked)" } else { "Pin widget to stay visible in-game" });
        if pin_btn.clicked() {
            actions.push(OverlayAction::ToggleWidgetPinned(kind));
        }

        let hide_btn = ui
            .add(Button::new(RichText::new(icon::EYE_SLASH).font(icon_font(11.5)).color(Color32::from_rgb(185, 190, 200))).fill(Color32::TRANSPARENT))
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Hide widget");
        if hide_btn.clicked() {
            actions.push(OverlayAction::ToggleWidgetEnabled(kind));
        }
    });
}

/// Paint the official Discord Overlay v3 Quick Actions pill bar (Mute, Deafen, Camera,
/// Share Screen, Soundboard, Clip, Disconnect).
#[allow(clippy::too_many_arguments)]
fn paint_quick_actions_bar(
    ui: &mut Ui,
    in_voice: bool,
    self_mute: bool,
    self_deaf: bool,
    cam_on: bool,
    is_streaming: bool,
    clips_enabled: bool,
    clip_key: &str,
    actions: &mut Vec<OverlayAction>,
) {
    Frame::none()
        .fill(Color32::from_rgb(18, 19, 24))
        .stroke(Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 26)))
        .rounding(10.0)
        .inner_margin(Margin::symmetric(8.0, 6.0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;

                // 1. Mute
                let mute_fill = if self_mute { DANGER_RED.gamma_multiply(0.28) } else { ov_tint(0.10) };
                let mute_fg = if self_mute { DANGER_RED } else { Color32::WHITE };
                if ui
                    .add(
                        Button::new(RichText::new(if self_mute { icon::MIC_OFF } else { icon::MIC }).font(icon_font(15.0)).color(mute_fg))
                            .fill(mute_fill)
                            .min_size(vec2(34.0, 30.0))
                            .rounding(6.0),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(if self_mute { "Unmute" } else { "Mute" })
                    .clicked()
                {
                    actions.push(OverlayAction::ToggleMute);
                }

                // 2. Deafen
                let deaf_fill = if self_deaf { DANGER_RED.gamma_multiply(0.28) } else { ov_tint(0.10) };
                let deaf_fg = if self_deaf { DANGER_RED } else { Color32::WHITE };
                if ui
                    .add(
                        Button::new(RichText::new(if self_deaf { icon::DEAFENED } else { icon::HEADPHONES }).font(icon_font(15.0)).color(deaf_fg))
                            .fill(deaf_fill)
                            .min_size(vec2(34.0, 30.0))
                            .rounding(6.0),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(if self_deaf { "Undeafen" } else { "Deafen" })
                    .clicked()
                {
                    actions.push(OverlayAction::ToggleDeafen);
                }

                // 3. Camera
                let cam_fill = if cam_on { SPEAKING_GREEN } else { ov_tint(0.10) };
                if ui
                    .add(
                        Button::new(RichText::new(crate::camera::CAMERA).font(icon_font(15.0)).color(Color32::WHITE))
                            .fill(cam_fill)
                            .min_size(vec2(34.0, 30.0))
                            .rounding(6.0),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(if cam_on { "Turn Off Camera" } else { "Turn On Camera" })
                    .clicked()
                {
                    actions.push(OverlayAction::ToggleCamera);
                }

                // 4. Screen Share / Go Live
                let live_fill = if is_streaming { SPEAKING_GREEN } else { ov_tint(0.10) };
                if ui
                    .add(
                        Button::new(RichText::new(crate::golive::SCREEN).font(icon_font(15.0)).color(Color32::WHITE))
                            .fill(live_fill)
                            .min_size(vec2(34.0, 30.0))
                            .rounding(6.0),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(if is_streaming { "Stop Streaming" } else { "Go Live / Share Screen" })
                    .clicked()
                {
                    actions.push(OverlayAction::OpenGoLive);
                }

                // 5. Soundboard
                if ui
                    .add(
                        Button::new(RichText::new(crate::ui::soundboard::SOUNDBOARD).font(icon_font(15.0)).color(Color32::WHITE))
                            .fill(ov_tint(0.10))
                            .min_size(vec2(34.0, 30.0))
                            .rounding(6.0),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text("Soundboard")
                    .clicked()
                {
                    actions.push(OverlayAction::OpenSoundboard);
                }

                // 6. Save Clip
                let clip_fill = if clips_enabled { BRAND } else { ov_tint(0.10) };
                if ui
                    .add(
                        Button::new(RichText::new("Clip").size(12.0).strong().color(Color32::WHITE))
                            .fill(clip_fill)
                            .min_size(vec2(42.0, 30.0))
                            .rounding(6.0),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(format!("Save Clip ({clip_key})"))
                    .clicked()
                {
                    actions.push(OverlayAction::SaveClip);
                }

                // 7. Disconnect
                let dc_fill = if in_voice { DANGER_RED } else { ov_tint(0.08) };
                if ui
                    .add_enabled(
                        in_voice,
                        Button::new(RichText::new(icon::LEAVE).font(icon_font(15.0)).color(Color32::WHITE))
                            .fill(dc_fill)
                            .min_size(vec2(34.0, 30.0))
                            .rounding(6.0),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text("Disconnect")
                    .clicked()
                {
                    actions.push(OverlayAction::DisconnectVoice);
                }
            });
        });
}

/// Paint the official Discord Overlay v3 Voice participants list.
fn paint_voice_rows(
    ui: &mut Ui,
    rows: &[VoiceRowData],
    avatar_large: bool,
    display_names: u8,
    channel_name: &str,
) {
    let av_sz = if avatar_large { 30.0 } else { 20.0 };
    if rows.is_empty() {
        ui.vertical_centered(|ui| {
            ui.add_space(12.0);
            ui.label(RichText::new(icon::VOICE).font(icon_font(20.0)).color(Color32::from_rgb(150, 155, 168)));
            ui.add_space(12.0);
        });
        return;
    }
    for row in rows {
        ui.horizontal(|ui| {
            let (av_rect, _) = ui.allocate_exact_size(vec2(av_sz + 4.0, av_sz + 4.0), Sense::hover());
            let c = av_rect.center();
            if row.speaking {
                ui.painter().circle_stroke(c, av_sz * 0.5 + 2.0, Stroke::new(2.0_f32, SPEAKING_GREEN));
            }
            crate::ui::paint_avatar(ui, Rect::from_center_size(c, vec2(av_sz, av_sz)), row.avatar.clone(), &row.name);

            let show_name = match display_names {
                0 => true,
                1 => row.speaking,
                _ => false,
            };
            if show_name {
                Frame::none()
                    .fill(Color32::from_rgb(24, 25, 31))
                    .rounding(10.0)
                    .inner_margin(Margin::symmetric(9.0, 3.0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            ui.label(
                                RichText::new(&row.name)
                                    .size(if avatar_large { 13.0 } else { 11.5 })
                                    .color(if row.speaking { Color32::WHITE } else { Color32::from_rgb(210, 214, 222) }),
                            );
                            if row.deafened {
                                ui.label(RichText::new(icon::DEAFENED).font(icon_font(12.0)).color(DANGER_RED));
                            } else if row.muted {
                                ui.label(RichText::new(icon::MIC_OFF).font(icon_font(12.0)).color(DANGER_RED));
                            }
                        });
                    });
            }
        });
        ui.add_space(3.0);
    }
    if !channel_name.is_empty() {
        Frame::none()
            .fill(Color32::from_rgb(26, 28, 34))
            .rounding(10.0)
            .inner_margin(Margin::symmetric(8.0, 2.0))
            .show(ui, |ui| {
                ui.label(RichText::new(channel_name).size(11.0).color(Color32::from_rgb(185, 190, 200)));
            });
    }
}

/// Paint the official Discord Overlay v3 Activity widget ("Playing Minecraft 3:32" + friends).
fn paint_activity_card(
    ui: &mut Ui,
    game: Option<&GameSnap>,
    friends: &[FriendRow],
    actions: &mut Vec<OverlayAction>,
) {
    Frame::none()
        .fill(Color32::from_rgb(20, 21, 27))
        .stroke(Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 22)))
        .rounding(10.0)
        .inner_margin(Margin::same(12.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Playing").size(11.5).strong().color(Color32::from_rgb(175, 180, 192)));
            ui.add_space(6.0);
            if let Some(g) = game {
                ui.horizontal(|ui| {
                    let (ir, _) = ui.allocate_exact_size(vec2(38.0, 38.0), Sense::hover());
                    if let Some(url) = &g.icon_url {
                        egui::Image::new(url.clone()).rounding(6.0).paint_at(ui, ir);
                    } else {
                        ui.painter().rect_filled(ir, 6.0, ov_tint(0.14));
                        ui.painter().text(ir.center(), Align2::CENTER_CENTER, icon::GAME_CONTROLLER, icon_font(18.0), Color32::WHITE);
                    }
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            ui.label(RichText::new(&g.name).size(13.5).strong().color(Color32::WHITE));
                            if g.verified {
                                let (br, _) = ui.allocate_exact_size(vec2(15.0, 15.0), Sense::hover());
                                crate::ui::games_settings::paint_verified_badge_at(ui, br);
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            ui.label(RichText::new(icon::GAME_CONTROLLER).font(icon_font(11.0)).color(SPEAKING_GREEN));
                            ui.label(RichText::new(&g.elapsed).size(11.5).color(SPEAKING_GREEN));
                        });
                    });
                });
            } else {
                ui.label(RichText::new("No game detected").size(12.5).color(Color32::from_rgb(155, 160, 172)));
            }

            if !friends.is_empty() {
                ui.add_space(8.0);
                let y = ui.cursor().top();
                ui.painter().hline(ui.max_rect().x_range(), y, Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 16)));
                ui.add_space(8.0);
                for f in friends {
                    ui.horizontal(|ui| {
                        let (av_r, _) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::hover());
                        crate::ui::paint_avatar(ui, av_r, f.avatar.clone(), &f.name);
                        ui.vertical(|ui| {
                            ui.label(RichText::new(&f.name).size(12.0).strong().color(Color32::WHITE));
                            ui.label(RichText::new(&f.sub).size(10.5).color(Color32::from_rgb(155, 160, 172)));
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(Button::new(RichText::new("▸").size(12.0).color(Color32::WHITE)).fill(ov_tint(0.10)).rounding(4.0))
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text("Message / Invite friend")
                                .clicked()
                            {
                                actions.push(OverlayAction::InviteFriend(f.id));
                            }
                        });
                    });
                    ui.add_space(5.0);
                }
            }
        });
}

impl RustCord {
    /// Active game (if any) that has both activity detection AND overlay enabled.
    pub fn active_overlay_game(&self) -> Option<&crate::game_detect::DetectedGame> {
        self.detected_games.iter().find(|g| {
            let reg = self.prefs.registered_games.iter().find(|r| r.exe.eq_ignore_ascii_case(&g.exe));
            reg.map_or(true, |r| r.enabled && r.overlay_enabled)
        })
    }

    /// Whether any Game Overlay surface should be visible right now.
    pub fn overlay_visible(&self) -> bool {
        if !self.prefs.overlay.enabled {
            return false;
        }
        self.overlay.preview_open || self.overlay.unlocked || self.active_overlay_game().is_some()
    }

    /// Push a message notification into the Game Overlay when Messages notices are enabled.
    pub fn notify_overlay_message(&mut self, author: &str, preview: &str, channel: Id) {
        if !self.overlay_visible()
            || !self.prefs.overlay.widget_notifications
            || !self.prefs.overlay.notif_messages
        {
            return;
        }
        let body = if preview.chars().count() > 90 {
            let cut: String = preview.chars().take(87).collect();
            format!("{cut}...")
        } else {
            preview.to_string()
        };
        self.overlay.push_notification(author.to_string(), body, BRAND, Some(channel));
    }

    /// Render the official Discord Overlay v3 system:
    /// - Full-screen interactive widgets canvas when unlocked (`SHIFT + \``)
    /// - Separate compact click-through pinned widgets when locked in-game.
    pub fn render_game_overlay(&mut self, ctx: &egui::Context) {
        self.overlay.prune_expired();
        if !self.overlay_visible() {
            self.overlay.welcomed_key = None;
            self.overlay.widgets_menu_open = false;
            return;
        }

        // Fire Welcome & Go Live notices once per game session.
        let session_key = self
            .active_overlay_game()
            .map(|g| format!("game:{}", g.exe))
            .unwrap_or_else(|| "preview".into());
        if self.overlay.welcomed_key.as_deref() != Some(session_key.as_str()) {
            self.overlay.welcomed_key = Some(session_key);
            if self.prefs.overlay.widget_notifications && self.prefs.overlay.notif_welcome {
                let key = self.prefs.overlay.lock_keybind.label();
                self.overlay.push_notification(
                    "Use Discord from the overlay while playing",
                    format!("Press {key} to show widgets and controls."),
                    BRAND,
                    None,
                );
            }
        }

        // Snapshot live state for rendering inside viewport closures.
        let ov = self.prefs.overlay.clone();
        let unlocked = self.overlay.unlocked;
        let preview_open = self.overlay.preview_open;
        let widgets_menu_open = self.overlay.widgets_menu_open;
        let in_voice = self.voice.is_some();
        let self_mute = self.self_mute;
        let self_deaf = self.self_deaf;
        let is_streaming = self.go_live.is_some();
        let cam_on = self.camera.on.is_some();
        let watching_count = self.watching.len();
        let clips_enabled = self.prefs.clips.enabled;
        let clip_key_label = self.prefs.clips.keybind.label();
        let lock_key_label = ov.lock_keybind.label();

        let voice_channel_name = self
            .voice
            .as_ref()
            .and_then(|v| self.store.channels.get(&v.channel))
            .map(|c| self.store.label(c))
            .unwrap_or_default();

        let mut voice_rows: Vec<VoiceRowData> = Vec::new();
        if let Some(v) = &self.voice {
            let mut ids: Vec<Id> = self.store.voice.get(&v.channel).cloned().unwrap_or_default();
            if let Some(me) = self.store.me_id() {
                if !ids.contains(&me) {
                    ids.insert(0, me);
                }
            }
            for uid in ids {
                let u = self.store.users.get(&uid);
                let name = u.map(|u| u.display_name().to_string()).unwrap_or_else(|| format!("User {}", uid.0));
                let avatar = u.map(|u| u.avatar_or_default(64));
                let vf = self.store.voice_flags.get(&uid);
                let muted = vf.is_some_and(|s| s.muted || s.server_muted)
                    || (self.store.me_id() == Some(uid) && self.self_mute);
                let deafened = vf.is_some_and(|s| s.deafened || s.server_deaf)
                    || (self.store.me_id() == Some(uid) && self.self_deaf);
                let speaking = v.speaking.contains(&uid.0);
                if ov.display_users == 1 && !speaking {
                    continue;
                }
                voice_rows.push(VoiceRowData { name, avatar, speaking, muted, deafened });
            }
        }
        if ov.max_users > 0 && voice_rows.len() > ov.max_users as usize {
            voice_rows.truncate(ov.max_users as usize);
        }

        let game_snap = self.active_overlay_game().map(|g| GameSnap {
            name: g.name.clone(),
            icon_url: g.icon_url(),
            verified: g.verified,
            elapsed: format_elapsed_mmss(g.start_ms),
        });

        let mut friends_rows: Vec<FriendRow> = Vec::new();
        for r in self.store.relationships.values().filter(|r| r.kind == 1) {
            let Some(u) = self.store.users.get(&r.id) else { continue };
            let pres = self.store.presences.get(&r.id);
            let playing = pres
                .and_then(|p| p.activities.iter().find(|a| a.kind == 0 && !a.name.is_empty()))
                .map(|a| format!("Playing {}", a.name));
            let online = pres.is_some_and(|p| p.status != "offline");
            if let Some(sub) = playing.or_else(|| online.then(|| "Online".to_string())) {
                friends_rows.push(FriendRow {
                    id: u.id,
                    name: u.display_name().to_string(),
                    avatar: Some(u.avatar_or_default(64)),
                    sub,
                });
                if friends_rows.len() >= 3 {
                    break;
                }
            }
        }

        // Convert physical monitor size to logical egui points.
        let ppp = ctx.pixels_per_point().max(1.0);
        let (phys_w, phys_h) = crate::tray::primary_monitor_size();
        let mon_w = (phys_w / ppp).max(800.0);
        let mon_h = (phys_h / ppp).max(600.0);

        let mut actions: Vec<OverlayAction> = Vec::new();
        let mut notifs = std::mem::take(&mut self.overlay.notifications);

        if unlocked {
            // ================================================================
            // UNLOCKED MODE (SHIFT + `): Full-screen Discord Overlay v3 canvas
            // ================================================================
            let vp_id = ViewportId::from_hash_of("discord_phoenix_overlay_canvas");
            let builder = egui::ViewportBuilder::default()
                .with_title(TITLE_CANVAS)
                .with_decorations(false)
                .with_always_on_top()
                .with_taskbar(false)
                .with_resizable(false)
                .with_position(pos2(0.0, 0.0))
                .with_inner_size(vec2(mon_w, mon_h))
                .with_mouse_passthrough(false);

            ctx.show_viewport_immediate(vp_id, builder, |vctx, _class| {
                vctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos2(0.0, 0.0)));
                vctx.send_viewport_cmd(ViewportCommand::InnerSize(vec2(mon_w, mon_h)));
                crate::tray::style_overlay_window(TITLE_CANVAS, 214, false, false);

                if vctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                    actions.push(OverlayAction::LockOverlay);
                }

                egui::CentralPanel::default()
                    .frame(Frame::none().fill(Color32::from_rgb(10, 11, 15)))
                    .show(vctx, |ui| {
                        let screen = ui.max_rect();

                        // Helper to place a draggable widget at normalized `(layout.x, layout.y)`.
                        let place_widget = |ui: &mut Ui,
                                            id_salt: &str,
                                            kind: WidgetKind,
                                            layout: WidgetLayout,
                                            w: f32,
                                            h: f32,
                                            actions: &mut Vec<OverlayAction>,
                                            draw: &mut dyn FnMut(&mut Ui, &mut Vec<OverlayAction>)| {
                            let px = (layout.x * screen.width()).clamp(8.0, (screen.width() - w - 8.0).max(8.0));
                            let py = (layout.y * screen.height()).clamp(8.0, (screen.height() - h - 8.0).max(8.0));
                            let rect = Rect::from_min_size(pos2(screen.left() + px, screen.top() + py), vec2(w, h));
                            let drag = ui.interact(rect, egui::Id::new(("ov_drag", id_salt)), Sense::drag());
                            if drag.dragged() {
                                let d = drag.drag_delta();
                                let nx = ((px + d.x) / screen.width().max(1.0)).clamp(0.0, 0.94);
                                let ny = ((py + d.y) / screen.height().max(1.0)).clamp(0.0, 0.92);
                                actions.push(OverlayAction::MoveWidget(kind, nx, ny));
                            }
                            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(Layout::top_down(Align::Min)));
                            draw(&mut child, actions);
                        };

                        // ---- Top-Right Official Discord Overlay Toolbar ----
                        let tb_rect = Rect::from_min_size(pos2(screen.right() - 420.0, screen.top() + 10.0), vec2(408.0, 56.0));
                        let mut tb_ui = ui.new_child(egui::UiBuilder::new().max_rect(tb_rect).layout(Layout::top_down(Align::Max)));
                        tb_ui.horizontal(|ui| {
                            Frame::none()
                                .fill(Color32::from_rgb(18, 19, 24))
                                .stroke(Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 24)))
                                .rounding(8.0)
                                .inner_margin(Margin::symmetric(8.0, 5.0))
                                .show(ui, |ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    let w_btn = ui
                                        .add(
                                            Button::new(RichText::new("⊞ Widgets").size(12.0).strong().color(Color32::WHITE))
                                                .fill(if widgets_menu_open { BRAND } else { ov_tint(0.10) })
                                                .rounding(5.0),
                                        )
                                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                                    if w_btn.clicked() {
                                        actions.push(OverlayAction::ToggleWidgetsMenu);
                                    }

                                    let hide_lbl = if ov.hide_all { "Show All" } else { "Hide All" };
                                    if ui
                                        .add(Button::new(RichText::new(hide_lbl).size(12.0).color(Color32::WHITE)).fill(ov_tint(0.10)).rounding(5.0))
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .clicked()
                                    {
                                        actions.push(OverlayAction::ToggleHideAll);
                                    }

                                    if ui
                                        .add(Button::new(RichText::new("↺ Reset Default Layout").size(12.0).color(Color32::WHITE)).fill(ov_tint(0.10)).rounding(5.0))
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .clicked()
                                    {
                                        actions.push(OverlayAction::ResetLayout);
                                    }

                                    if ui
                                        .add(Button::new(RichText::new(icon::SETTINGS).font(icon_font(14.0)).color(Color32::WHITE)).fill(ov_tint(0.10)).rounding(5.0))
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .on_hover_text("Game Overlay Settings")
                                        .clicked()
                                    {
                                        actions.push(OverlayAction::OpenOverlaySettings);
                                    }

                                    if ui
                                        .add(Button::new(RichText::new(icon::CLOSE).font(icon_font(13.0)).color(Color32::WHITE)).fill(ov_tint(0.14)).rounding(5.0))
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .on_hover_text(format!("Lock Overlay ({lock_key_label})"))
                                        .clicked()
                                    {
                                        actions.push(OverlayAction::LockOverlay);
                                    }
                                });
                        });
                        tb_ui.label(RichText::new(format!("{lock_key_label}  ·  Drag any widget to reposition")).size(10.5).color(Color32::from_rgb(160, 165, 178)));

                        // ---- Widgets Dropdown Menu (when `⊞ Widgets` is clicked) ----
                        if widgets_menu_open {
                            let menu_rect = Rect::from_min_size(pos2(screen.right() - 420.0, screen.top() + 52.0), vec2(250.0, 238.0));
                            let mut mui = ui.new_child(egui::UiBuilder::new().max_rect(menu_rect).layout(Layout::top_down(Align::Min)));
                            Frame::none()
                                .fill(Color32::from_rgb(20, 21, 27))
                                .stroke(Stroke::new(1.0_f32, BRAND.gamma_multiply(0.6)))
                                .rounding(8.0)
                                .inner_margin(Margin::same(10.0))
                                .show(&mut mui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.label(RichText::new("IN-GAME WIDGETS").size(10.5).strong().color(Color32::from_rgb(155, 160, 172)));
                                    ui.add_space(6.0);
                                    for (name, enabled, pinned, kind) in [
                                        ("Voice", ov.widget_voice, ov.layout_voice.pinned, WidgetKind::Voice),
                                        ("Quick Actions", ov.widget_quick_actions, ov.layout_quick_actions.pinned, WidgetKind::QuickActions),
                                        ("Notifications", ov.widget_notifications, ov.layout_notifications.pinned, WidgetKind::Notifications),
                                        ("Activity", ov.widget_activity, ov.layout_activity.pinned, WidgetKind::Activity),
                                        ("Video", ov.widget_video, ov.layout_video.pinned, WidgetKind::Video),
                                        ("Streams", ov.widget_streams, ov.layout_streams.pinned, WidgetKind::Streams),
                                    ] {
                                        ui.horizontal(|ui| {
                                            let mut on = enabled;
                                            if ui.checkbox(&mut on, RichText::new(name).size(13.0).color(Color32::WHITE)).changed() {
                                                actions.push(OverlayAction::ToggleWidgetEnabled(kind));
                                            }
                                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                                let pb = ui
                                                    .add(
                                                        Button::new(RichText::new(if pinned { "Pinned" } else { "Pin" }).size(11.0).color(Color32::WHITE))
                                                            .fill(if pinned { BRAND } else { ov_tint(0.12) })
                                                            .rounding(4.0),
                                                    )
                                                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                                                if pb.clicked() {
                                                    actions.push(OverlayAction::ToggleWidgetPinned(kind));
                                                }
                                            });
                                        });
                                        ui.add_space(3.0);
                                    }
                                });
                        }

                        if !ov.hide_all {
                            // 1. Quick Actions Widget (Top-Center)
                            if ov.widget_quick_actions {
                                place_widget(ui, "quick_actions", WidgetKind::QuickActions, ov.layout_quick_actions, 344.0, 82.0, &mut actions, &mut |ui, acts| {
                                    let box_r = Rect::from_min_size(ui.cursor().min, vec2(340.0, 48.0));
                                    paint_dashed_rect(ui.painter(), box_r.expand(3.0), Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 65)));
                                    paint_quick_actions_bar(ui, in_voice, self_mute, self_deaf, cam_on, is_streaming, clips_enabled, &clip_key_label, acts);
                                    ui.add_space(6.0);
                                    paint_widget_controls(ui, "Quick Actions", ov.layout_quick_actions.pinned, WidgetKind::QuickActions, acts);
                                });
                            }

                            // 2. Notifications Widget (Top-Left)
                            if ov.widget_notifications {
                                place_widget(ui, "notifications", WidgetKind::Notifications, ov.layout_notifications, 286.0, 310.0, &mut actions, &mut |ui, acts| {
                                    Frame::none()
                                        .fill(Color32::from_rgb(20, 21, 27))
                                        .stroke(Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 24)))
                                        .rounding(10.0)
                                        .inner_margin(Margin::same(12.0))
                                        .show(ui, |ui| {
                                            ui.set_width(ui.available_width());
                                            ui.horizontal(|ui| {
                                                let (ir, _) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::hover());
                                                if let Some(url) = game_snap.as_ref().and_then(|g| g.icon_url.clone()) {
                                                    egui::Image::new(url).rounding(6.0).paint_at(ui, ir);
                                                } else {
                                                    ui.painter().rect_filled(ir, 6.0, BRAND);
                                                    ui.painter().text(ir.center(), Align2::CENTER_CENTER, icon::GAME_CONTROLLER, icon_font(15.0), Color32::WHITE);
                                                }
                                                ui.vertical(|ui| {
                                                    ui.label(RichText::new("Use Discord from the overlay while playing").size(12.0).strong().color(Color32::WHITE));
                                                    ui.label(RichText::new(format!("Press {lock_key_label} to show")).size(10.5).color(Color32::from_rgb(160, 165, 178)));
                                                });
                                            });
                                            ui.add_space(6.0);
                                            if ui
                                                .add(Button::new(RichText::new(if is_streaming { "Stop Live" } else { "Go Live" }).size(12.0).strong().color(Color32::WHITE)).fill(if is_streaming { DANGER_RED } else { SPEAKING_GREEN }).rounding(6.0))
                                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                .clicked()
                                            {
                                                acts.push(OverlayAction::OpenGoLive);
                                            }
                                            if !friends_rows.is_empty() {
                                                ui.add_space(10.0);
                                                ui.label(RichText::new("Invite friends to play").size(11.0).strong().color(Color32::from_rgb(160, 165, 178)));
                                                ui.add_space(4.0);
                                                for f in &friends_rows {
                                                    ui.horizontal(|ui| {
                                                        let (av_r, _) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::hover());
                                                        crate::ui::paint_avatar(ui, av_r, f.avatar.clone(), &f.name);
                                                        ui.vertical(|ui| {
                                                            ui.label(RichText::new(&f.name).size(12.0).strong().color(Color32::WHITE));
                                                            ui.label(RichText::new(&f.sub).size(10.5).color(Color32::from_rgb(155, 160, 172)));
                                                        });
                                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                                            if ui.add(Button::new(RichText::new("▸").size(11.5).color(Color32::WHITE)).fill(ov_tint(0.10)).rounding(4.0)).clicked() {
                                                                acts.push(OverlayAction::InviteFriend(f.id));
                                                            }
                                                        });
                                                    });
                                                    ui.add_space(3.0);
                                                }
                                            }
                                        });
                                    for n in &mut notifs {
                                        ui.add_space(4.0);
                                        Frame::none()
                                            .fill(Color32::from_rgb(22, 24, 30))
                                            .stroke(Stroke::new(1.0_f32, n.accent.gamma_multiply(0.65)))
                                            .rounding(8.0)
                                            .inner_margin(Margin::same(8.0))
                                            .show(ui, |ui| {
                                                ui.set_width(ui.available_width());
                                                ui.horizontal(|ui| {
                                                    ui.label(RichText::new(&n.title).size(12.0).strong().color(Color32::WHITE));
                                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                                        if ui.small_button("×").clicked() {
                                                            acts.push(OverlayAction::DismissNotif(n.id));
                                                        }
                                                    });
                                                });
                                                ui.label(RichText::new(&n.body).size(11.0).color(Color32::from_rgb(190, 194, 204)));
                                                if let Some(ch) = n.reply_channel {
                                                    ui.add_space(4.0);
                                                    ui.horizontal(|ui| {
                                                        let resp = ui.add(TextEdit::singleline(&mut n.reply_draft).hint_text("Quick reply...").desired_width(ui.available_width() - 50.0));
                                                        let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                                        if (ui.small_button("Send").clicked() || enter) && !n.reply_draft.trim().is_empty() {
                                                            let text = std::mem::take(&mut n.reply_draft);
                                                            acts.push(OverlayAction::QuickReply { channel: ch, text });
                                                            acts.push(OverlayAction::DismissNotif(n.id));
                                                        }
                                                    });
                                                }
                                            });
                                    }
                                    ui.add_space(4.0);
                                    paint_widget_controls(ui, "Notifications", ov.layout_notifications.pinned, WidgetKind::Notifications, acts);
                                });
                            }

                            // 3. Voice Widget (Middle-Left)
                            if ov.widget_voice {
                                let vh = (72.0 + voice_rows.len() as f32 * if ov.avatar_large { 36.0 } else { 26.0 }).clamp(96.0, 320.0);
                                place_widget(ui, "voice", WidgetKind::Voice, ov.layout_voice, 224.0, vh, &mut actions, &mut |ui, acts| {
                                    let box_r = Rect::from_min_size(ui.cursor().min, vec2(220.0, (vh - 28.0).max(58.0)));
                                    ui.painter().rect_filled(box_r, 10.0, Color32::from_rgba_unmultiplied(16, 17, 22, 185));
                                    paint_dashed_rect(ui.painter(), box_r, Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 65)));
                                    let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(box_r.shrink(8.0)).layout(Layout::top_down(Align::Min)));
                                    paint_voice_rows(&mut inner, &voice_rows, ov.avatar_large, ov.display_names, &voice_channel_name);
                                    ui.advance_cursor_after_rect(box_r);
                                    ui.add_space(4.0);
                                    paint_widget_controls(ui, "Voice", ov.layout_voice.pinned, WidgetKind::Voice, acts);
                                });
                            }

                            // 4. Activity Widget (Middle-Right)
                            if ov.widget_activity {
                                place_widget(ui, "activity", WidgetKind::Activity, ov.layout_activity, 248.0, 260.0, &mut actions, &mut |ui, acts| {
                                    paint_activity_card(ui, game_snap.as_ref(), &friends_rows, acts);
                                    ui.add_space(4.0);
                                    paint_widget_controls(ui, "Activity", ov.layout_activity.pinned, WidgetKind::Activity, acts);
                                });
                            }

                            // 5. Video Widget (Bottom-Left)
                            if ov.widget_video {
                                place_widget(ui, "video", WidgetKind::Video, ov.layout_video, 260.0, 148.0, &mut actions, &mut |ui, acts| {
                                    paint_widget_controls(ui, "Video", ov.layout_video.pinned, WidgetKind::Video, acts);
                                    ui.add_space(4.0);
                                    let box_r = Rect::from_min_size(ui.cursor().min, vec2(256.0, 114.0));
                                    ui.painter().rect_filled(box_r, 10.0, Color32::from_rgba_unmultiplied(16, 17, 22, 185));
                                    paint_dashed_rect(ui.painter(), box_r, Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 65)));
                                    ui.painter().text(
                                        box_r.center(),
                                        Align2::CENTER_CENTER,
                                        if cam_on { "Camera Active" } else { crate::camera::CAMERA },
                                        if cam_on { FontId::proportional(13.0) } else { icon_font(22.0) },
                                        if cam_on { SPEAKING_GREEN } else { Color32::from_rgb(150, 155, 168) },
                                    );
                                });
                            }

                            // 6. Streams Widget (Bottom-Right)
                            if ov.widget_streams {
                                place_widget(ui, "streams", WidgetKind::Streams, ov.layout_streams, 280.0, 164.0, &mut actions, &mut |ui, acts| {
                                    paint_widget_controls(ui, "Streams", ov.layout_streams.pinned, WidgetKind::Streams, acts);
                                    ui.add_space(4.0);
                                    let box_r = Rect::from_min_size(ui.cursor().min, vec2(276.0, 130.0));
                                    ui.painter().rect_filled(box_r, 10.0, Color32::from_rgba_unmultiplied(16, 17, 22, 185));
                                    paint_dashed_rect(ui.painter(), box_r, Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 65)));
                                    let txt = if is_streaming {
                                        "LIVE · Streaming Your Screen".to_string()
                                    } else if watching_count > 0 {
                                        format!("Watching {watching_count} stream{}", if watching_count == 1 { "" } else { "s" })
                                    } else {
                                        crate::golive::SCREEN.to_string()
                                    };
                                    let is_glyph = !is_streaming && watching_count == 0;
                                    ui.painter().text(
                                        box_r.center(),
                                        Align2::CENTER_CENTER,
                                        txt,
                                        if is_glyph { icon_font(22.0) } else { FontId::proportional(13.0) },
                                        if is_streaming { DANGER_RED } else { Color32::from_rgb(165, 170, 182) },
                                    );
                                });
                            }
                        }
                    });
            });
        } else if !ov.hide_all {
            // ================================================================
            // LOCKED MODE (In-Game): Independent click-through pinned widgets
            // ================================================================

            // 1. Pinned Voice Widget
            if ov.widget_voice && ov.layout_voice.pinned && (!voice_rows.is_empty() || preview_open) {
                let w = 224.0;
                let row_h = if ov.avatar_large { 36.0 } else { 26.0 };
                let h = (38.0 + voice_rows.len().max(1) as f32 * row_h).clamp(64.0, 320.0);
                let x = (ov.layout_voice.x * mon_w).clamp(8.0, (mon_w - w - 8.0).max(8.0));
                let y = (ov.layout_voice.y * mon_h).clamp(8.0, (mon_h - h - 8.0).max(8.0));
                let builder = egui::ViewportBuilder::default()
                    .with_title(TITLE_VOICE)
                    .with_decorations(false)
                    .with_always_on_top()
                    .with_taskbar(false)
                    .with_resizable(false)
                    .with_position(pos2(x, y))
                    .with_inner_size(vec2(w, h))
                    .with_mouse_passthrough(true);
                ctx.show_viewport_immediate(ViewportId::from_hash_of("phoenix_ov_voice"), builder, |vctx, _| {
                    vctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos2(x, y)));
                    vctx.send_viewport_cmd(ViewportCommand::InnerSize(vec2(w, h)));
                    vctx.send_viewport_cmd(ViewportCommand::MousePassthrough(true));
                    crate::tray::style_overlay_window(TITLE_VOICE, 224, true, true);
                    egui::CentralPanel::default()
                        .frame(Frame::none().fill(Color32::from_rgb(16, 17, 22)).rounding(10.0).inner_margin(Margin::same(8.0)))
                        .show(vctx, |ui| {
                            paint_voice_rows(ui, &voice_rows, ov.avatar_large, ov.display_names, &voice_channel_name);
                        });
                });
            }

            // 2. Pinned Quick Actions
            if ov.widget_quick_actions && ov.layout_quick_actions.pinned {
                let (w, h) = (340.0, 46.0);
                let x = (ov.layout_quick_actions.x * mon_w).clamp(8.0, (mon_w - w - 8.0).max(8.0));
                let y = (ov.layout_quick_actions.y * mon_h).clamp(8.0, (mon_h - h - 8.0).max(8.0));
                let passthrough = !ov.clickable_regions;
                let builder = egui::ViewportBuilder::default()
                    .with_title(TITLE_ACTIONS)
                    .with_decorations(false)
                    .with_always_on_top()
                    .with_taskbar(false)
                    .with_resizable(false)
                    .with_position(pos2(x, y))
                    .with_inner_size(vec2(w, h))
                    .with_mouse_passthrough(passthrough);
                ctx.show_viewport_immediate(ViewportId::from_hash_of("phoenix_ov_actions"), builder, |vctx, _| {
                    vctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos2(x, y)));
                    vctx.send_viewport_cmd(ViewportCommand::InnerSize(vec2(w, h)));
                    vctx.send_viewport_cmd(ViewportCommand::MousePassthrough(passthrough));
                    crate::tray::style_overlay_window(TITLE_ACTIONS, 232, passthrough, true);
                    egui::CentralPanel::default().frame(Frame::none().fill(Color32::from_rgb(18, 19, 24))).show(vctx, |ui| {
                        paint_quick_actions_bar(ui, in_voice, self_mute, self_deaf, cam_on, is_streaming, clips_enabled, &clip_key_label, &mut actions);
                    });
                });
            }

            // 3. Pinned Activity Widget
            if ov.widget_activity && ov.layout_activity.pinned && game_snap.is_some() {
                let (w, h) = (244.0, if friends_rows.is_empty() { 86.0 } else { 114.0 + friends_rows.len() as f32 * 36.0 });
                let x = (ov.layout_activity.x * mon_w).clamp(8.0, (mon_w - w - 8.0).max(8.0));
                let y = (ov.layout_activity.y * mon_h).clamp(8.0, (mon_h - h - 8.0).max(8.0));
                let builder = egui::ViewportBuilder::default()
                    .with_title(TITLE_ACTIVITY)
                    .with_decorations(false)
                    .with_always_on_top()
                    .with_taskbar(false)
                    .with_resizable(false)
                    .with_position(pos2(x, y))
                    .with_inner_size(vec2(w, h))
                    .with_mouse_passthrough(true);
                ctx.show_viewport_immediate(ViewportId::from_hash_of("phoenix_ov_activity"), builder, |vctx, _| {
                    vctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos2(x, y)));
                    vctx.send_viewport_cmd(ViewportCommand::InnerSize(vec2(w, h)));
                    vctx.send_viewport_cmd(ViewportCommand::MousePassthrough(true));
                    crate::tray::style_overlay_window(TITLE_ACTIVITY, 224, true, true);
                    egui::CentralPanel::default().frame(Frame::none().fill(Color32::from_rgb(20, 21, 27))).show(vctx, |ui| {
                        paint_activity_card(ui, game_snap.as_ref(), &friends_rows, &mut actions);
                    });
                });
            }

            // 4. Active Notification Toasts (auto-hide after 7s)
            if ov.widget_notifications && ov.layout_notifications.pinned && !notifs.is_empty() {
                let w = 292.0;
                let h = (notifs.len() as f32 * 68.0 + 12.0).clamp(72.0, 240.0);
                let x = (ov.layout_notifications.x * mon_w).clamp(8.0, (mon_w - w - 8.0).max(8.0));
                let y = (ov.layout_notifications.y * mon_h).clamp(8.0, (mon_h - h - 8.0).max(8.0));
                let passthrough = !ov.clickable_regions;
                let builder = egui::ViewportBuilder::default()
                    .with_title(TITLE_NOTIFS)
                    .with_decorations(false)
                    .with_always_on_top()
                    .with_taskbar(false)
                    .with_resizable(false)
                    .with_position(pos2(x, y))
                    .with_inner_size(vec2(w, h))
                    .with_mouse_passthrough(passthrough);
                ctx.show_viewport_immediate(ViewportId::from_hash_of("phoenix_ov_notifs"), builder, |vctx, _| {
                    vctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos2(x, y)));
                    vctx.send_viewport_cmd(ViewportCommand::InnerSize(vec2(w, h)));
                    vctx.send_viewport_cmd(ViewportCommand::MousePassthrough(passthrough));
                    crate::tray::style_overlay_window(TITLE_NOTIFS, 236, passthrough, true);
                    egui::CentralPanel::default()
                        .frame(Frame::none().fill(Color32::from_rgb(18, 19, 24)).rounding(10.0).inner_margin(Margin::same(6.0)))
                        .show(vctx, |ui| {
                            for n in &notifs {
                                Frame::none()
                                    .fill(Color32::from_rgb(24, 26, 33))
                                    .stroke(Stroke::new(1.0_f32, n.accent.gamma_multiply(0.7)))
                                    .rounding(8.0)
                                    .inner_margin(Margin::same(8.0))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.horizontal(|ui| {
                                            ui.label(RichText::new(&n.title).size(12.0).strong().color(Color32::WHITE));
                                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                                if ui.small_button("×").clicked() {
                                                    actions.push(OverlayAction::DismissNotif(n.id));
                                                }
                                            });
                                        });
                                        ui.label(RichText::new(&n.body).size(11.5).color(Color32::from_rgb(194, 198, 208)));
                                    });
                                ui.add_space(4.0);
                            }
                        });
                });
            }
        }

        self.overlay.notifications = notifs;

        // Execute deferred actions safely on `&mut RustCord`.
        let mut prefs_dirty = false;
        for act in actions {
            match act {
                OverlayAction::ToggleMute => self.toggle_self_mute(),
                OverlayAction::ToggleDeafen => self.toggle_self_deaf(),
                OverlayAction::ToggleCamera => self.toggle_camera(),
                OverlayAction::OpenGoLive => {
                    if self.go_live.is_some() {
                        self.stop_go_live();
                    } else {
                        self.overlay.unlocked = false;
                        self.open_share_picker();
                        crate::tray::bring_to_front(self.hwnd);
                    }
                }
                OverlayAction::DisconnectVoice => self.leave_voice(),
                OverlayAction::SaveClip => self.trigger_save_clip(ctx),
                OverlayAction::OpenSoundboard => {
                    self.overlay.unlocked = false;
                    crate::tray::bring_to_front(self.hwnd);
                    self.toast("Open the Soundboard from the Voice Connected panel.", false);
                }
                OverlayAction::LockOverlay => {
                    self.overlay.unlocked = false;
                    self.overlay.widgets_menu_open = false;
                }
                OverlayAction::OpenOverlaySettings => {
                    self.overlay.unlocked = false;
                    self.overlay.widgets_menu_open = false;
                    self.settings_tab = SettingsTab::GameOverlay;
                    self.settings_open = true;
                    crate::tray::bring_to_front(self.hwnd);
                }
                OverlayAction::ToggleWidgetsMenu => {
                    self.overlay.widgets_menu_open = !self.overlay.widgets_menu_open;
                }
                OverlayAction::ToggleHideAll => {
                    self.prefs.overlay.hide_all = !self.prefs.overlay.hide_all;
                    prefs_dirty = true;
                }
                OverlayAction::ResetLayout => {
                    self.prefs.overlay.reset_default_layout();
                    prefs_dirty = true;
                }
                OverlayAction::ToggleWidgetEnabled(kind) => {
                    let o = &mut self.prefs.overlay;
                    match kind {
                        WidgetKind::QuickActions => o.widget_quick_actions = !o.widget_quick_actions,
                        WidgetKind::Notifications => o.widget_notifications = !o.widget_notifications,
                        WidgetKind::Voice => o.widget_voice = !o.widget_voice,
                        WidgetKind::Activity => o.widget_activity = !o.widget_activity,
                        WidgetKind::Video => o.widget_video = !o.widget_video,
                        WidgetKind::Streams => o.widget_streams = !o.widget_streams,
                    }
                    prefs_dirty = true;
                }
                OverlayAction::ToggleWidgetPinned(kind) => {
                    let o = &mut self.prefs.overlay;
                    match kind {
                        WidgetKind::QuickActions => o.layout_quick_actions.pinned = !o.layout_quick_actions.pinned,
                        WidgetKind::Notifications => o.layout_notifications.pinned = !o.layout_notifications.pinned,
                        WidgetKind::Voice => o.layout_voice.pinned = !o.layout_voice.pinned,
                        WidgetKind::Activity => o.layout_activity.pinned = !o.layout_activity.pinned,
                        WidgetKind::Video => o.layout_video.pinned = !o.layout_video.pinned,
                        WidgetKind::Streams => o.layout_streams.pinned = !o.layout_streams.pinned,
                    }
                    prefs_dirty = true;
                }
                OverlayAction::MoveWidget(kind, nx, ny) => {
                    let o = &mut self.prefs.overlay;
                    let slot = match kind {
                        WidgetKind::QuickActions => &mut o.layout_quick_actions,
                        WidgetKind::Notifications => &mut o.layout_notifications,
                        WidgetKind::Voice => &mut o.layout_voice,
                        WidgetKind::Activity => &mut o.layout_activity,
                        WidgetKind::Video => &mut o.layout_video,
                        WidgetKind::Streams => &mut o.layout_streams,
                    };
                    slot.x = nx;
                    slot.y = ny;
                    prefs_dirty = true;
                }
                OverlayAction::InviteFriend(uid) => {
                    self.overlay.unlocked = false;
                    self.open_dm_with(uid, String::new());
                    crate::tray::bring_to_front(self.hwnd);
                }
                OverlayAction::DismissNotif(id) => {
                    self.overlay.notifications.retain(|n| n.id != id);
                }
                OverlayAction::QuickReply { channel, text } => {
                    self.send_message(channel, text);
                }
            }
        }
        if prefs_dirty {
            self.save_prefs();
        }
    }
}
