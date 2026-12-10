//! Borderless, always-on-top Game Overlay HUD for Discord (Phoenix).
//!
//! Works smoothly over borderless/windowed games on Windows, macOS, and Linux
//! using an auxiliary borderless always-on-top viewport. Press the configured
//! Overlay Lock keybind (default `SHIFT + \``) to unlock, drag, use Quick
//! Actions, or quick-reply to notifications; press again to lock click-through.

use crate::app::{RustCord, SettingsTab};
use crate::style::{icon, icon_font, overlay as ov_tint};
use discord::model::Id;
use eframe::egui::{
    self, pos2, vec2, Align, Color32, Frame, Layout, Margin, Rect, RichText,
    Sense, Stroke, TextEdit, ViewportCommand, ViewportId,
};
use std::time::{Duration, Instant};

const BRAND: Color32 = Color32::from_rgb(0x58, 0x65, 0xf2);
const SPEAKING_GREEN: Color32 = Color32::from_rgb(0x23, 0xa5, 0x5a);
const DANGER_RED: Color32 = Color32::from_rgb(0xed, 0x42, 0x45);
const NOTIF_TTL: Duration = Duration::from_secs(7);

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
    /// Manual preview toggle from Settings → Game Overlay or Ctrl+K.
    pub preview_open: bool,
    /// When unlocked, the HUD accepts clicks/drags; when locked, clicks pass through to the game.
    pub unlocked: bool,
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

enum OverlayAction {
    ToggleMute,
    ToggleDeafen,
    DisconnectVoice,
    SaveClip,
    ToggleLock,
    ClosePreview,
    OpenOverlaySettings,
    OpenGoLive,
    DismissNotif(u64),
    QuickReply { channel: Id, text: String },
    UpdatePos(f32, f32),
}

struct VoiceRowData {
    name: String,
    avatar: Option<String>,
    speaking: bool,
    muted: bool,
    deafened: bool,
}

impl RustCord {
    /// Active game (if any) that has both activity detection AND overlay enabled.
    pub fn active_overlay_game(&self) -> Option<&crate::game_detect::DetectedGame> {
        self.detected_games.iter().find(|g| {
            let reg = self.prefs.registered_games.iter().find(|r| r.exe.eq_ignore_ascii_case(&g.exe));
            reg.map_or(true, |r| r.enabled && r.overlay_enabled)
        })
    }

    /// Whether the floating Game Overlay HUD should be visible right now.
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

    /// Render the floating borderless Game Overlay viewport when active.
    pub fn render_game_overlay(&mut self, ctx: &egui::Context) {
        self.overlay.prune_expired();
        if !self.overlay_visible() {
            self.overlay.welcomed_key = None;
            return;
        }

        // Fire Welcome & Go Live notices once per overlay session/game.
        let session_key = self
            .active_overlay_game()
            .map(|g| format!("game:{}", g.exe))
            .unwrap_or_else(|| "preview".into());
        if self.overlay.welcomed_key.as_deref() != Some(session_key.as_str()) {
            self.overlay.welcomed_key = Some(session_key);
            if self.prefs.overlay.widget_notifications {
                if self.prefs.overlay.notif_welcome {
                    let key = self.prefs.overlay.lock_keybind.label();
                    self.overlay.push_notification(
                        "Discord (Phoenix) Overlay Active",
                        format!("Press {key} to unlock and interact with the overlay."),
                        BRAND,
                        None,
                    );
                }
                if self.prefs.overlay.notif_go_live && self.voice.is_some() && self.go_live.is_none() {
                    if let Some(g) = self.active_overlay_game() {
                        let gname = g.name.clone();
                        self.overlay.push_notification(
                            "Ready to Go Live",
                            format!("Stream {gname} to your voice channel from Quick Actions."),
                            SPEAKING_GREEN,
                            None,
                        );
                    }
                }
            }
        }

        // Snapshot voice channel members & state before borrowing inside the viewport closure.
        let ov = self.prefs.overlay.clone();
        let unlocked = self.overlay.unlocked;
        let preview_open = self.overlay.preview_open;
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
            .unwrap_or_else(|| "Voice Channel".into());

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
        } else if preview_open {
            let me_name = self
                .store
                .me
                .as_ref()
                .map(|u| u.display_name().to_string())
                .unwrap_or_else(|| "You".into());
            let me_av = self.store.me.as_ref().map(|u| u.avatar_or_default(64));
            let sample = [
                VoiceRowData { name: me_name, avatar: me_av, speaking: false, muted: false, deafened: false },
                VoiceRowData { name: "Alex".into(), avatar: None, speaking: true, muted: false, deafened: false },
                VoiceRowData { name: "Sam".into(), avatar: None, speaking: false, muted: true, deafened: false },
            ];
            for row in sample {
                if ov.display_users == 1 && !row.speaking {
                    continue;
                }
                voice_rows.push(row);
            }
        }
        if ov.max_users > 0 && voice_rows.len() > ov.max_users as usize {
            voice_rows.truncate(ov.max_users as usize);
        }

        let active_game = self.active_overlay_game().map(|g| {
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64;
            let mins = now_ms.saturating_sub(g.start_ms) / 60_000;
            (g.name.clone(), mins)
        });

        // Friends currently playing any game (for Activity widget / Game Activity notice).
        let mut friends_playing: Vec<(String, String)> = Vec::new();
        if ov.widget_activity {
            for r in self.store.relationships.values().filter(|r| r.kind == 1) {
                if let Some(p) = self.store.presences.get(&r.id) {
                    if let Some(act) = p.activities.iter().find(|a| a.kind == 0 && !a.name.is_empty()) {
                        let uname = self
                            .store
                            .users
                            .get(&r.id)
                            .map(|u| u.display_name().to_string())
                            .unwrap_or_else(|| "Friend".into());
                        friends_playing.push((uname, act.name.clone()));
                        if friends_playing.len() >= 3 {
                            break;
                        }
                    }
                }
            }
        }

        // Compute compact dynamic viewport size so the HUD hugs its active widgets tightly.
        let show_voice = ov.widget_voice && (!voice_rows.is_empty() || in_voice || preview_open);
        let show_actions = ov.widget_quick_actions && (unlocked || preview_open || in_voice);
        let show_activity = ov.widget_activity && (active_game.is_some() || !friends_playing.is_empty());
        let show_media = (ov.widget_streams && (is_streaming || watching_count > 0))
            || (ov.widget_video && cam_on);
        let show_notifs = ov.widget_notifications && !self.overlay.notifications.is_empty();

        let width = if unlocked || show_notifs { 320.0 } else { 256.0 };
        let row_h = if ov.avatar_large { 38.0 } else { 28.0 };
        let mut height = 18.0;
        if unlocked || preview_open {
            height += 32.0;
        }
        if show_voice {
            height += 34.0 + (voice_rows.len().max(1) as f32 * row_h);
        }
        if show_actions {
            height += 44.0;
        }
        if show_activity {
            height += 26.0
                + if active_game.is_some() { 22.0 } else { 0.0 }
                + (friends_playing.len() as f32 * 18.0);
        }
        if show_media {
            height += 32.0;
        }
        if show_notifs {
            for n in &self.overlay.notifications {
                height += if unlocked && n.reply_channel.is_some() { 94.0 } else { 64.0 };
            }
        }
        height = height.clamp(84.0, 620.0);

        // Passthrough when locked unless clickable regions + active notifications.
        let passthrough = !unlocked && !(ov.clickable_regions && show_notifs);

        let mut actions: Vec<OverlayAction> = Vec::new();
        let mut notifs = std::mem::take(&mut self.overlay.notifications);
        let vp_id = ViewportId::from_hash_of("discord_phoenix_game_overlay");
        let builder = egui::ViewportBuilder::default()
            .with_title("Discord (Phoenix) Overlay")
            .with_decorations(false)
            .with_always_on_top()
            .with_taskbar(false)
            .with_resizable(false)
            .with_position(pos2(ov.pos_x, ov.pos_y))
            .with_inner_size(vec2(width, height))
            .with_mouse_passthrough(passthrough);

        ctx.show_viewport_immediate(vp_id, builder, |vctx, _class| {
            // Keep size & passthrough synchronized as widgets change.
            vctx.send_viewport_cmd(ViewportCommand::InnerSize(vec2(width, height)));
            vctx.send_viewport_cmd(ViewportCommand::MousePassthrough(passthrough));

            // Save dragged window position when unlocked.
            if unlocked {
                if let Some(outer) = vctx.input(|i| i.viewport().outer_rect) {
                    if (outer.min.x - ov.pos_x).abs() > 2.0 || (outer.min.y - ov.pos_y).abs() > 2.0 {
                        actions.push(OverlayAction::UpdatePos(outer.min.x, outer.min.y));
                    }
                }
            }

            let bg = Color32::from_rgba_unmultiplied(18, 19, 23, if unlocked { 246 } else { 228 });
            let border = if unlocked {
                Stroke::new(1.5_f32, BRAND)
            } else {
                Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 24))
            };

            egui::CentralPanel::default()
                .frame(Frame::none().fill(bg).stroke(border).rounding(10.0).inner_margin(Margin::same(10.0)))
                .show(vctx, |ui| {
                    // Top bar when unlocked or previewing (draggable handle + Lock / Close).
                    if unlocked || preview_open {
                        ui.horizontal(|ui| {
                            let drag_resp = ui.interact(
                                Rect::from_min_size(ui.cursor().min, vec2(ui.available_width() - 56.0, 22.0)),
                                egui::Id::new("overlay_drag_bar"),
                                Sense::drag(),
                            );
                            if drag_resp.drag_started() {
                                vctx.send_viewport_cmd(ViewportCommand::StartDrag);
                            }
                            let badge_txt = if unlocked { "OVERLAY UNLOCKED" } else { "OVERLAY PREVIEW" };
                            ui.label(
                                RichText::new(badge_txt)
                                    .size(10.5)
                                    .strong()
                                    .color(if unlocked { BRAND } else { Color32::from_rgb(180, 184, 194) }),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if preview_open {
                                    let close_btn = ui
                                        .add(egui::Button::new(RichText::new("×").size(14.0).color(Color32::WHITE)).fill(Color32::TRANSPARENT))
                                        .on_hover_text("Hide Preview");
                                    if close_btn.clicked() {
                                        actions.push(OverlayAction::ClosePreview);
                                    }
                                }
                                let lock_lbl = if unlocked { "Lock" } else { "Unlock" };
                                let lock_btn = ui
                                    .add(
                                        egui::Button::new(RichText::new(lock_lbl).size(11.0).color(Color32::WHITE))
                                            .fill(if unlocked { BRAND } else { ov_tint(0.12) })
                                            .rounding(4.0),
                                    )
                                    .on_hover_text(format!("Toggle Overlay Lock ({lock_key_label})"));
                                if lock_btn.clicked() {
                                    actions.push(OverlayAction::ToggleLock);
                                }
                            });
                        });
                        ui.add_space(4.0);
                    }

                    // 1. Voice Widget
                    if show_voice {
                        let av_sz = if ov.avatar_large { 30.0 } else { 20.0 };
                        for row in &voice_rows {
                            ui.horizontal(|ui| {
                                let (av_rect, _) = ui.allocate_exact_size(vec2(av_sz + 4.0, av_sz + 4.0), Sense::hover());
                                let c = av_rect.center();
                                let r = av_sz * 0.5;
                                if row.speaking {
                                    ui.painter().circle_stroke(c, r + 2.0, Stroke::new(2.0_f32, SPEAKING_GREEN));
                                }
                                let inner = Rect::from_center_size(c, vec2(av_sz, av_sz));
                                crate::ui::paint_avatar(ui, inner, row.avatar.clone(), &row.name);

                                let show_name = match ov.display_names {
                                    0 => true,
                                    1 => row.speaking,
                                    _ => false,
                                };
                                if show_name {
                                    Frame::none()
                                        .fill(Color32::from_rgba_unmultiplied(30, 31, 36, 220))
                                        .rounding(6.0)
                                        .inner_margin(Margin::symmetric(8.0, 3.0))
                                        .show(ui, |ui| {
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x = 5.0;
                                                ui.label(
                                                    RichText::new(&row.name)
                                                        .size(if ov.avatar_large { 13.0 } else { 11.5 })
                                                        .color(if row.speaking { Color32::WHITE } else { Color32::from_rgb(205, 209, 218) }),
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
                            ui.add_space(2.0);
                        }
                        ui.horizontal(|ui| {
                            Frame::none()
                                .fill(Color32::from_rgba_unmultiplied(34, 36, 42, 220))
                                .rounding(10.0)
                                .inner_margin(Margin::symmetric(8.0, 2.0))
                                .show(ui, |ui| {
                                    ui.label(RichText::new(&voice_channel_name).size(11.0).color(Color32::from_rgb(190, 194, 204)));
                                });
                            if !unlocked {
                                ui.label(RichText::new(format!("{lock_key_label}")).size(10.0).color(Color32::from_rgb(130, 134, 145)));
                            }
                        });
                        ui.add_space(6.0);
                    }

                    // 2. Quick Actions Widget
                    if show_actions {
                        Frame::none()
                            .fill(Color32::from_rgba_unmultiplied(28, 30, 36, 225))
                            .rounding(8.0)
                            .inner_margin(Margin::symmetric(8.0, 5.0))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    if in_voice {
                                        let mute_btn = ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new(if self_mute { icon::MIC_OFF } else { icon::MIC })
                                                        .font(icon_font(14.0))
                                                        .color(if self_mute { DANGER_RED } else { Color32::WHITE }),
                                                )
                                                .fill(if self_mute { DANGER_RED.gamma_multiply(0.2) } else { ov_tint(0.08) })
                                                .rounding(6.0),
                                            )
                                            .on_hover_text(if self_mute { "Unmute" } else { "Mute" });
                                        if mute_btn.clicked() {
                                            actions.push(OverlayAction::ToggleMute);
                                        }

                                        let deaf_btn = ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new(if self_deaf { icon::DEAFENED } else { icon::HEADPHONES })
                                                        .font(icon_font(14.0))
                                                        .color(if self_deaf { DANGER_RED } else { Color32::WHITE }),
                                                )
                                                .fill(if self_deaf { DANGER_RED.gamma_multiply(0.2) } else { ov_tint(0.08) })
                                                .rounding(6.0),
                                            )
                                            .on_hover_text(if self_deaf { "Undeafen" } else { "Deafen" });
                                        if deaf_btn.clicked() {
                                            actions.push(OverlayAction::ToggleDeafen);
                                        }

                                        let live_btn = ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new(crate::golive::SCREEN)
                                                        .font(icon_font(14.0))
                                                        .color(if is_streaming { SPEAKING_GREEN } else { Color32::WHITE }),
                                                )
                                                .fill(if is_streaming { SPEAKING_GREEN.gamma_multiply(0.2) } else { ov_tint(0.08) })
                                                .rounding(6.0),
                                            )
                                            .on_hover_text("Go Live");
                                        if live_btn.clicked() {
                                            actions.push(OverlayAction::OpenGoLive);
                                        }

                                        let dc_btn = ui
                                            .add(
                                                egui::Button::new(RichText::new(icon::LEAVE).font(icon_font(14.0)).color(Color32::WHITE))
                                                    .fill(DANGER_RED)
                                                    .rounding(6.0),
                                            )
                                            .on_hover_text("Disconnect");
                                        if dc_btn.clicked() {
                                            actions.push(OverlayAction::DisconnectVoice);
                                        }
                                    }

                                    let clip_btn = ui
                                        .add(
                                            egui::Button::new(RichText::new("Clip").size(11.5).strong().color(Color32::WHITE))
                                                .fill(if clips_enabled { BRAND } else { ov_tint(0.1) })
                                                .rounding(6.0),
                                        )
                                        .on_hover_text(format!("Save Clip ({clip_key_label})"));
                                    if clip_btn.clicked() {
                                        actions.push(OverlayAction::SaveClip);
                                    }

                                    let cfg_btn = ui
                                        .add(
                                            egui::Button::new(RichText::new(icon::SETTINGS).font(icon_font(13.0)).color(Color32::from_rgb(200, 204, 214)))
                                                .fill(ov_tint(0.08))
                                                .rounding(6.0),
                                        )
                                        .on_hover_text("Overlay Settings");
                                    if cfg_btn.clicked() {
                                        actions.push(OverlayAction::OpenOverlaySettings);
                                    }
                                });
                            });
                        ui.add_space(6.0);
                    }

                    // 3. Activity Widget
                    if show_activity {
                        Frame::none()
                            .fill(Color32::from_rgba_unmultiplied(28, 30, 36, 210))
                            .rounding(8.0)
                            .inner_margin(Margin::symmetric(8.0, 5.0))
                            .show(ui, |ui| {
                                if let Some((gname, mins)) = &active_game {
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new("Playing").size(11.0).color(SPEAKING_GREEN).strong());
                                        ui.label(RichText::new(gname).size(11.5).color(Color32::WHITE).strong());
                                        if *mins > 0 {
                                            ui.label(RichText::new(format!("{mins}m")).size(10.5).color(Color32::from_rgb(150, 155, 166)));
                                        }
                                    });
                                }
                                for (fname, fgame) in &friends_playing {
                                    ui.label(
                                        RichText::new(format!("{fname} · {fgame}"))
                                            .size(11.0)
                                            .color(Color32::from_rgb(180, 185, 196)),
                                    );
                                }
                            });
                        ui.add_space(6.0);
                    }

                    // 4. Video / Streams Indicator
                    if show_media {
                        ui.horizontal(|ui| {
                            if ov.widget_streams && is_streaming {
                                Frame::none().fill(DANGER_RED).rounding(4.0).inner_margin(Margin::symmetric(6.0, 2.0)).show(ui, |ui| {
                                    ui.label(RichText::new("LIVE").size(10.5).strong().color(Color32::WHITE));
                                });
                            }
                            if ov.widget_streams && watching_count > 0 {
                                ui.label(
                                    RichText::new(format!("Watching {watching_count} stream{}", if watching_count == 1 { "" } else { "s" }))
                                        .size(11.0)
                                        .color(Color32::from_rgb(200, 205, 215)),
                                );
                            }
                            if ov.widget_video && cam_on {
                                ui.label(RichText::new("Camera On").size(11.0).color(SPEAKING_GREEN));
                            }
                        });
                        ui.add_space(4.0);
                    }

                    // 5. Notifications Widget
                    if show_notifs {
                        for n in &mut notifs {
                            Frame::none()
                                .fill(Color32::from_rgba_unmultiplied(30, 32, 38, 240))
                                .stroke(Stroke::new(1.0_f32, n.accent.gamma_multiply(0.6)))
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
                                    ui.label(RichText::new(&n.body).size(11.5).color(Color32::from_rgb(196, 200, 210)));
                                    if unlocked {
                                        if let Some(ch) = n.reply_channel {
                                            ui.add_space(4.0);
                                            ui.horizontal(|ui| {
                                                let resp = ui.add(
                                                    TextEdit::singleline(&mut n.reply_draft)
                                                        .hint_text("Quick reply...")
                                                        .desired_width(ui.available_width() - 52.0),
                                                );
                                                let send_enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                                if (ui.small_button("Send").clicked() || send_enter) && !n.reply_draft.trim().is_empty() {
                                                    let text = std::mem::take(&mut n.reply_draft);
                                                    actions.push(OverlayAction::QuickReply { channel: ch, text });
                                                    actions.push(OverlayAction::DismissNotif(n.id));
                                                }
                                            });
                                        }
                                    }
                                });
                            ui.add_space(4.0);
                        }
                    }
                });
        });

        self.overlay.notifications = notifs;

        // Execute deferred actions on RustCord safely outside the viewport closure.
        let mut pos_changed = false;
        for act in actions {
            match act {
                OverlayAction::ToggleMute => self.toggle_self_mute(),
                OverlayAction::ToggleDeafen => self.toggle_self_deaf(),
                OverlayAction::DisconnectVoice => self.leave_voice(),
                OverlayAction::SaveClip => self.trigger_save_clip(ctx),
                OverlayAction::ToggleLock => {
                    self.overlay.unlocked = !self.overlay.unlocked;
                }
                OverlayAction::ClosePreview => {
                    self.overlay.preview_open = false;
                    self.overlay.unlocked = false;
                }
                OverlayAction::OpenOverlaySettings => {
                    self.settings_tab = SettingsTab::GameOverlay;
                    self.settings_open = true;
                    crate::tray::bring_to_front(self.hwnd);
                }
                OverlayAction::OpenGoLive => {
                    self.open_share_picker();
                    crate::tray::bring_to_front(self.hwnd);
                }
                OverlayAction::DismissNotif(id) => {
                    self.overlay.notifications.retain(|n| n.id != id);
                }
                OverlayAction::QuickReply { channel, text } => {
                    self.send_message(channel, text);
                }
                OverlayAction::UpdatePos(x, y) => {
                    self.prefs.overlay.pos_x = x;
                    self.prefs.overlay.pos_y = y;
                    pos_changed = true;
                }
            }
        }
        if pos_changed {
            self.save_prefs();
        }
    }
}
