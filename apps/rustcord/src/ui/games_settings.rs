//! Settings → Games & Apps pages: Registered Games, Clips, and Game Overlay.
//! Matches Discord's official 2026 settings design with live previews,
//! keybind recorders, running-app registration, and a saved clips library.

use super::settings::{section, switch, toggle_row};
use crate::app::{RustCord, SettingsTab};
use crate::features::RegisteredGame;
use crate::game_detect::RunningApp;
use crate::hotkey::KeyCombo;
use crate::style::{icon, icon_font, overlay, Theme};
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Button, Color32, ComboBox, FontId, Frame, Layout, Margin,
    Rect, RichText, Sense, Stroke, TextEdit, Ui,
};
use std::time::{SystemTime, UNIX_EPOCH};

const BRAND: Color32 = Color32::from_rgb(0x58, 0x65, 0xf2);
const SPEAKING_GREEN: Color32 = Color32::from_rgb(0x23, 0xa5, 0x5a);
const DANGER_RED: Color32 = Color32::from_rgb(0xed, 0x42, 0x45);
const INFO_BLUE: Color32 = Color32::from_rgb(0x00, 0xa8, 0xfc);

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

fn format_relative_played(ts_secs: u64, now: u64) -> String {
    if ts_secs == 0 {
        return "Never played".into();
    }
    let diff = now.saturating_sub(ts_secs);
    if diff < 60 {
        "Last played just now".into()
    } else if diff < 3600 {
        let m = diff / 60;
        format!("Last played {} minute{} ago", m, if m == 1 { "" } else { "s" })
    } else if diff < 86_400 {
        let h = diff / 3600;
        format!("Last played {} hour{} ago", h, if h == 1 { "" } else { "s" })
    } else if diff < 172_800 {
        "Last played a day ago".into()
    } else {
        let d = diff / 86_400;
        format!("Last played {d} days ago")
    }
}

fn format_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

/// Draw Discord's official scalloped blurple Verified Game badge.
pub(crate) fn paint_verified_badge_at(ui: &Ui, rect: Rect) {
    if let Some(src) = super::settings_icons::icon("verified-game", BRAND) {
        egui::Image::new(src).paint_at(ui, rect);
    } else {
        ui.painter().circle_filled(rect.center(), rect.width() * 0.46, BRAND);
    }
    ui.painter().text(
        rect.center() + vec2(0.0, 0.4),
        Align2::CENTER_CENTER,
        icon::CHECK,
        icon_font(rect.width() * 0.56),
        Color32::WHITE,
    );
}

/// Allocate and draw Discord's official Verified Game badge with tooltip.
pub(crate) fn paint_verified_badge(ui: &mut Ui) {
    let (r, resp) = ui.allocate_exact_size(vec2(17.0, 17.0), Sense::hover());
    paint_verified_badge_at(ui, r);
    resp.on_hover_text("Verified game by Discord");
}

/// Draw a game's official Discord icon (rounded square), falling back to a
/// crisp gamepad tile when a custom/unverified game has no CDN icon.
pub(crate) fn paint_game_icon(ui: &Ui, rect: Rect, icon_url: Option<String>, rounding: f32) {
    if let Some(url) = icon_url {
        egui::Image::new(url).texture_options(super::SMOOTH).rounding(rounding).paint_at(ui, rect);
    } else {
        ui.painter().rect_filled(rect, rounding, overlay(0.12));
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            icon::GAME_CONTROLLER,
            icon_font(rect.width() * 0.52),
            Color32::from_rgb(205, 209, 218),
        );
    }
}

/// Thin horizontal rule inside a settings page.
fn thin_divider(ui: &mut Ui, t: &Theme) {
    ui.add_space(16.0);
    let y = ui.cursor().top();
    ui.painter().hline(ui.max_rect().x_range(), y, Stroke::new(1.0_f32, t.border_subtle));
    ui.add_space(16.0);
}

/// Discord-style stepped slider with labels above the rail (used for Max Users Displayed and Clip Quality).
fn stepped_slider(
    ui: &mut Ui,
    t: &Theme,
    id: &str,
    value: &mut u32,
    min: u32,
    max: u32,
    ticks: &[(u32, &str)],
) -> bool {
    let mut changed = false;
    let width = ui.available_width().max(180.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 44.0), Sense::click_and_drag());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);

    let pad = 8.0;
    let rail_l = rect.left() + pad;
    let rail_r = rect.right() - pad;
    let rail_w = (rail_r - rail_l).max(1.0);
    let rail_y = rect.top() + 30.0;

    if resp.dragged() || resp.clicked() {
        if let Some(p) = resp.interact_pointer_pos() {
            let frac = ((p.x - rail_l) / rail_w).clamp(0.0, 1.0);
            let next = (min as f32 + frac * (max - min) as f32).round() as u32;
            if next != *value {
                *value = next;
                changed = true;
            }
        }
    }

    let p = ui.painter();
    let frac = ((*value).clamp(min, max) - min) as f32 / (max - min).max(1) as f32;
    let thumb_x = rail_l + frac * rail_w;

    // Tick labels and vertical notch lines
    for &(tick_val, lbl) in ticks {
        let tf = (tick_val.clamp(min, max) - min) as f32 / (max - min).max(1) as f32;
        let tx = rail_l + tf * rail_w;
        p.vline(tx, (rail_y - 6.0)..=(rail_y + 6.0), Stroke::new(1.0_f32, t.border_subtle));
        let align = if tick_val == min {
            Align2::LEFT_BOTTOM
        } else if tick_val == max {
            Align2::RIGHT_BOTTOM
        } else {
            Align2::CENTER_BOTTOM
        };
        p.text(pos2(tx, rail_y - 10.0), align, lbl, FontId::proportional(11.5), t.text_muted);
    }

    // Track background & filled portion
    p.rect_filled(Rect::from_min_max(pos2(rail_l, rail_y - 2.0), pos2(rail_r, rail_y + 2.0)), 2.0, overlay(0.22));
    p.rect_filled(Rect::from_min_max(pos2(rail_l, rail_y - 2.0), pos2(thumb_x, rail_y + 2.0)), 2.0, BRAND);
    // Thumb circle
    p.circle_filled(pos2(thumb_x, rail_y), 7.5, Color32::WHITE);
    p.circle_stroke(pos2(thumb_x, rail_y), 7.5, Stroke::new(1.0_f32, Color32::from_black_alpha(60)));
    let _ = id;
    changed
}

/// Interactive keybind recorder matching Discord's Game Overlay & Clips keybind boxes.
fn keybind_box(
    ui: &mut Ui,
    t: &Theme,
    record_id: egui::Id,
    combo: &mut KeyCombo,
    default_combo: KeyCombo,
    show_reset: bool,
) -> bool {
    let mut changed = false;
    let mut recording = ui.ctx().data(|d| d.get_temp::<bool>(record_id)).unwrap_or(false);

    if recording {
        if ui.ctx().input(|i| i.key_pressed(egui::Key::Escape)) {
            recording = false;
        } else if let Some(new_combo) = KeyCombo::record_from_egui(ui.ctx()) {
            *combo = new_combo;
            recording = false;
            changed = true;
        }
        ui.ctx().request_repaint();
    }

    let stroke_color = if recording { DANGER_RED } else { t.border_subtle };
    Frame::none()
        .fill(t.bg_tertiary)
        .stroke(Stroke::new(1.0_f32, stroke_color))
        .rounding(6.0)
        .inner_margin(Margin::symmetric(10.0, 6.0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let txt = if recording { "Press a keybind...".to_string() } else { combo.label() };
                ui.label(
                    RichText::new(txt)
                        .font(crate::style::medium(13.0))
                        .color(if recording { DANGER_RED } else { t.header_primary }),
                );
                let btn_label = if recording { "Stop Recording" } else { "Edit Keybind" };
                let btn = ui
                    .add(
                        Button::new(RichText::new(btn_label).size(12.5).color(t.header_primary))
                            .fill(overlay(0.1))
                            .stroke(Stroke::new(1.0_f32, t.border_subtle))
                            .rounding(4.0),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                if btn.clicked() {
                    recording = !recording;
                }
                if show_reset && *combo != default_combo {
                    let reset = ui
                        .add(
                            Button::new(RichText::new("↺").size(13.0).color(t.text_muted))
                                .fill(Color32::TRANSPARENT),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(format!("Reset to {}", default_combo.label()));
                    if reset.clicked() {
                        *combo = default_combo;
                        recording = false;
                        changed = true;
                    }
                }
            });
        });

    ui.ctx().data_mut(|d| d.insert_temp(record_id, recording));
    changed
}

/// Settings dropdown row (label + description on the left, ComboBox on the right).
fn dropdown_row(
    ui: &mut Ui,
    t: &Theme,
    id: &str,
    title: &str,
    desc: &str,
    selected_text: &str,
    options: &[(u32, &str)],
    current: &mut u32,
) -> bool {
    let mut changed = false;
    ui.horizontal_top(|ui| {
        let w = (ui.available_width() - 210.0).max(160.0);
        ui.vertical(|ui| {
            ui.set_width(w);
            ui.label(RichText::new(title).font(crate::style::medium(15.5)).color(t.header_primary));
            if !desc.is_empty() {
                ui.add_space(2.0);
                ui.add(egui::Label::new(RichText::new(desc).size(13.5).color(t.text_muted)).wrap());
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ComboBox::from_id_salt(id)
                .width(184.0)
                .selected_text(selected_text)
                .show_ui(ui, |ui| {
                    for &(val, label) in options {
                        if ui.selectable_value(current, val, label).changed() {
                            changed = true;
                        }
                    }
                });
        });
    });
    ui.add_space(16.0);
    changed
}

impl RustCord {
    // =========================================================================
    // Settings → Games & Apps → Registered Games
    // =========================================================================
    pub(super) fn registered_games_tab(&mut self, ui: &mut Ui, t: &Theme) {
        section(ui, t, 0, "Current Game");

        let picker_open_id = egui::Id::new("rg_add_picker_open");
        let apps_cache_id = egui::Id::new("rg_running_apps_cache");
        let selected_app_id = egui::Id::new("rg_selected_app_idx");
        let custom_name_id = egui::Id::new("rg_custom_game_name");
        let custom_exe_id = egui::Id::new("rg_custom_game_exe");

        let mut picker_open: bool = ui.data(|d| d.get_temp(picker_open_id)).unwrap_or(false);
        let mut save_needed = false;

        if let Some(active) = self.detected_games.first().cloned() {
            let mins = {
                let now_ms = now_secs() * 1000;
                now_ms.saturating_sub(active.start_ms) / 60_000
            };
            let elapsed = if mins == 0 { "Just started".into() } else { format!("Playing for {mins} minute{}", if mins == 1 { "" } else { "s" }) };
            Frame::none()
                .fill(SPEAKING_GREEN.gamma_multiply(0.18))
                .stroke(Stroke::new(1.0_f32, SPEAKING_GREEN.gamma_multiply(0.55)))
                .rounding(8.0)
                .inner_margin(Margin::same(16.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let (icon_r, _) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::hover());
                        paint_game_icon(ui, icon_r, active.icon_url(), 8.0);
                        ui.add_space(6.0);
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                ui.label(RichText::new(&active.name).font(crate::style::medium(16.0)).color(t.header_primary));
                                if active.verified {
                                    paint_verified_badge(ui);
                                }
                            });
                            let sub = if active.verified {
                                format!("{elapsed} · Verified game")
                            } else {
                                format!("{elapsed} · {}", active.exe)
                            };
                            ui.label(RichText::new(sub).size(13.0).color(t.text_muted));
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let add_btn = ui
                                .add(Button::new(RichText::new("Add another").size(12.5).color(t.text_link)).fill(Color32::TRANSPARENT))
                                .on_hover_cursor(egui::CursorIcon::PointingHand);
                            if add_btn.clicked() {
                                picker_open = !picker_open;
                                if picker_open {
                                    let apps = crate::game_detect::list_running_apps();
                                    ui.data_mut(|d| d.insert_temp(apps_cache_id, apps));
                                }
                            }
                        });
                    });
                });
        } else {
            Frame::none()
                .fill(overlay(0.04))
                .stroke(Stroke::new(1.0_f32, t.border_subtle))
                .rounding(8.0)
                .inner_margin(Margin::same(18.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new("No game detected").font(crate::style::medium(16.0)).color(t.header_primary));
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.label(RichText::new("Not seeing your game? ").size(13.5).color(t.text_muted));
                        let add_link = ui
                            .add(
                                egui::Label::new(RichText::new("Add it!").size(13.5).color(t.text_link))
                                    .selectable(false)
                                    .sense(Sense::click()),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand);
                        if add_link.clicked() {
                            picker_open = !picker_open;
                            if picker_open {
                                let apps = crate::game_detect::list_running_apps();
                                ui.data_mut(|d| d.insert_temp(apps_cache_id, apps));
                            }
                        }
                    });
                });
        }

        // Inline "Add it!" running-app picker
        if picker_open {
            ui.add_space(10.0);
            let mut apps: Vec<RunningApp> = ui.data(|d| d.get_temp(apps_cache_id)).unwrap_or_else(crate::game_detect::list_running_apps);
            let mut sel_idx: usize = ui.data(|d| d.get_temp(selected_app_id)).unwrap_or(0);
            let mut custom_name: String = ui.data(|d| d.get_temp(custom_name_id)).unwrap_or_default();
            let mut custom_exe: String = ui.data(|d| d.get_temp(custom_exe_id)).unwrap_or_default();

            Frame::none()
                .fill(overlay(0.05))
                .stroke(Stroke::new(1.0_f32, BRAND.gamma_multiply(0.5)))
                .rounding(8.0)
                .inner_margin(Margin::same(14.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Add a running app or custom executable").font(crate::style::medium(14.5)).color(t.header_primary));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("Refresh").clicked() {
                                apps = crate::game_detect::list_running_apps();
                                sel_idx = 0;
                            }
                        });
                    });
                    ui.add_space(8.0);
                    if !apps.is_empty() {
                        sel_idx = sel_idx.min(apps.len() - 1);
                        let current_lbl = format!("{} ({})", apps[sel_idx].title, apps[sel_idx].exe);
                        ui.horizontal(|ui| {
                            ComboBox::from_id_salt("rg_running_app_combo")
                                .width((ui.available_width() - 120.0).max(200.0))
                                .selected_text(current_lbl)
                                .show_ui(ui, |ui| {
                                    for (i, app) in apps.iter().enumerate() {
                                        if ui.selectable_value(&mut sel_idx, i, format!("{} ({})", app.title, app.exe)).clicked() {
                                            custom_name = app.title.clone();
                                            custom_exe = app.exe.clone();
                                        }
                                    }
                                });
                            let add_btn = ui
                                .add(Button::new(RichText::new("Add Game").color(Color32::WHITE)).fill(BRAND).rounding(4.0))
                                .on_hover_cursor(egui::CursorIcon::PointingHand);
                            if add_btn.clicked() {
                                let picked = &apps[sel_idx];
                                let exe = if custom_exe.trim().is_empty() { picked.exe.clone() } else { crate::game_detect::normalize_path(&custom_exe) };
                                let name = if custom_name.trim().is_empty() { picked.title.clone() } else { custom_name.trim().to_string() };
                                if !exe.is_empty() && !name.is_empty() {
                                    self.upsert_registered_game(exe, name, None, None, false, now_secs());
                                    save_needed = true;
                                    picker_open = false;
                                    custom_name.clear();
                                    custom_exe.clear();
                                }
                            }
                        });
                        ui.add_space(8.0);
                    }
                    ui.horizontal(|ui| {
                        ui.add(TextEdit::singleline(&mut custom_name).hint_text("Display name (e.g. Minecraft)").desired_width(220.0));
                        ui.add(TextEdit::singleline(&mut custom_exe).hint_text("Executable (e.g. game.exe)").desired_width(200.0));
                        let add_manual = ui
                            .add(Button::new(RichText::new("Add Custom").color(Color32::WHITE)).fill(overlay(0.16)).rounding(4.0))
                            .on_hover_cursor(egui::CursorIcon::PointingHand);
                        if add_manual.clicked() && !custom_name.trim().is_empty() && !custom_exe.trim().is_empty() {
                            let exe = crate::game_detect::normalize_path(&custom_exe);
                            self.upsert_registered_game(exe, custom_name.trim().to_string(), None, None, false, now_secs());
                            save_needed = true;
                            picker_open = false;
                            custom_name.clear();
                            custom_exe.clear();
                        }
                    });
                });

            ui.data_mut(|d| {
                d.insert_temp(apps_cache_id, apps);
                d.insert_temp(selected_app_id, sel_idx);
                d.insert_temp(custom_name_id, custom_name);
                d.insert_temp(custom_exe_id, custom_exe);
            });
        }
        ui.data_mut(|d| d.insert_temp(picker_open_id, picker_open));

        // ---- Added Games ----
        section(ui, t, 1, "Added Games");
        ui.label(
            RichText::new("Some information about games (such as genre or cover art) is provided by Discord's detectable games database.")
                .size(13.5)
                .color(t.text_muted),
        );
        ui.add_space(16.0);

        let now = now_secs();
        let active_exes: Vec<String> = self.detected_games.iter().map(|g| g.exe.to_ascii_lowercase()).collect();

        if self.prefs.registered_games.is_empty() {
            Frame::none()
                .fill(overlay(0.03))
                .stroke(Stroke::new(1.0_f32, t.border_subtle))
                .rounding(8.0)
                .inner_margin(Margin::same(16.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new("Games you play are automatically added here, or click \"Add it!\" above to register any running app.")
                            .size(13.5)
                            .color(t.text_muted),
                    );
                });
        } else {
            let mut order: Vec<usize> = (0..self.prefs.registered_games.len()).collect();
            order.sort_by(|&a, &b| {
                let ga = &self.prefs.registered_games[a];
                let gb = &self.prefs.registered_games[b];
                let a_live = active_exes.contains(&ga.exe.to_ascii_lowercase());
                let b_live = active_exes.contains(&gb.exe.to_ascii_lowercase());
                b_live.cmp(&a_live).then_with(|| gb.last_played_secs.cmp(&ga.last_played_secs))
            });

            let mut remove_idx: Option<usize> = None;
            for (pos, idx) in order.into_iter().enumerate() {
                if pos > 0 {
                    let y = ui.cursor().top();
                    ui.painter().hline(ui.max_rect().x_range(), y, Stroke::new(1.0_f32, t.border_subtle));
                    ui.add_space(12.0);
                }
                let fallback_icon_url = self.prefs.registered_games[idx].icon_url().or_else(|| {
                    self.prefs.registered_games[idx]
                        .app_id
                        .as_deref()
                        .and_then(|s| s.parse::<u64>().ok())
                        .and_then(|id| self.apps.get(&discord::model::Id(id)))
                        .and_then(|a| a.icon_url())
                });
                let game = &mut self.prefs.registered_games[idx];
                let is_playing = active_exes.contains(&game.exe.to_ascii_lowercase());

                ui.horizontal(|ui| {
                    let (icon_r, _) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::hover());
                    paint_game_icon(ui, icon_r, fallback_icon_url, 6.0);
                    ui.add_space(6.0);
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(RichText::new(&game.name).font(crate::style::medium(15.5)).color(t.header_primary));
                            if game.verified {
                                paint_verified_badge(ui);
                            }
                        });
                        let status_txt = if is_playing {
                            "Now playing".to_string()
                        } else {
                            format_relative_played(game.last_played_secs, now)
                        };
                        ui.label(
                            RichText::new(status_txt)
                                .size(13.0)
                                .color(if is_playing { SPEAKING_GREEN } else { t.text_muted }),
                        );
                    });

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        if switch(ui, t, &mut game.enabled).changed() {
                            save_needed = true;
                        }
                        let ov_btn = ui
                            .add(
                                Button::new(
                                    RichText::new(if game.overlay_enabled { "Overlay: On" } else { "Overlay: Off" })
                                        .size(11.5)
                                        .color(if game.overlay_enabled { Color32::WHITE } else { t.text_muted }),
                                )
                                .fill(if game.overlay_enabled { BRAND.gamma_multiply(0.35) } else { overlay(0.06) })
                                .stroke(Stroke::new(1.0_f32, if game.overlay_enabled { BRAND } else { t.border_subtle }))
                                .rounding(5.0),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text("Toggle Game Overlay for this game");
                        if ov_btn.clicked() {
                            game.overlay_enabled = !game.overlay_enabled;
                            save_needed = true;
                        }
                        let del_btn = ui
                            .add(Button::new(RichText::new("×").size(15.0).color(t.text_muted)).fill(Color32::TRANSPARENT))
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text("Remove game");
                        if del_btn.clicked() {
                            remove_idx = Some(idx);
                        }
                    });
                });
                ui.add_space(12.0);
            }
            if let Some(idx) = remove_idx {
                self.prefs.registered_games.remove(idx);
                save_needed = true;
            }
        }

        if save_needed {
            self.sync_custom_games();
            self.sync_rpc_presence();
            self.save_prefs();
        }

        // ---- Related Settings ----
        ui.add_space(16.0);
        ui.label(RichText::new("Related Settings").font(crate::style::medium(13.0)).color(t.text_muted));
        ui.add_space(8.0);
        let card_resp = Frame::none()
            .fill(overlay(0.04))
            .stroke(Stroke::new(1.0_f32, t.border_subtle))
            .rounding(8.0)
            .inner_margin(Margin::same(14.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let (ic_r, _) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::hover());
                    ui.painter().rect_filled(ic_r, 8.0, overlay(0.08));
                    if let Some(src) = super::settings_icons::icon("activity", t.header_primary) {
                        egui::Image::new(src).paint_at(ui, Rect::from_center_size(ic_r.center(), vec2(20.0, 20.0)));
                    }
                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        ui.label(RichText::new("Activity Privacy").font(crate::style::medium(15.0)).color(t.header_primary));
                        ui.label(RichText::new("Control who sees activity information from games and connected apps I use.").size(13.0).color(t.text_muted));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(icon::CHEVRON_SMALL_RIGHT).font(icon_font(16.0)).color(t.text_muted));
                    });
                });
            })
            .response
            .interact(Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if card_resp.clicked() {
            self.settings_tab = SettingsTab::ActivityPrivacy;
        }
    }

    // =========================================================================
    // Settings → Games & Apps → Clips
    // =========================================================================
    pub(super) fn clips_tab(&mut self, ui: &mut Ui, t: &Theme) {
        let mut changed = false;

        section(ui, t, 0, "Clipping");
        ui.label(
            RichText::new("Clip any fun or amazing gaming moments by saving them directly to your computer.")
                .size(14.0)
                .color(t.text_muted),
        );
        ui.add_space(12.0);

        Frame::none()
            .fill(overlay(0.04))
            .stroke(Stroke::new(1.0_f32, t.border_subtle))
            .rounding(10.0)
            .inner_margin(Margin::same(16.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                if let Some(on) = toggle_row(
                    ui,
                    t,
                    "Enable Clipping",
                    "Enables you to capture clips while you're streaming (or in the background on Windows) by using the clipping keybind.",
                    self.prefs.clips.enabled,
                ) {
                    self.prefs.clips.enabled = on;
                    changed = true;
                }
                let y = ui.cursor().top() - 4.0;
                ui.painter().hline(ui.max_rect().x_range(), y, Stroke::new(1.0_f32, t.border_subtle));
                ui.add_space(10.0);

                ui.horizontal_top(|ui| {
                    let w = (ui.available_width() - 250.0).max(160.0);
                    ui.vertical(|ui| {
                        ui.set_width(w);
                        ui.label(RichText::new("Clipping Keybind").font(crate::style::medium(15.5)).color(t.header_primary));
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new("Set up your keybind to capture clips. The default is ALT + C.")
                                .size(13.5)
                                .color(t.text_muted),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if keybind_box(
                            ui,
                            t,
                            egui::Id::new("clips_keybind_rec"),
                            &mut self.prefs.clips.keybind,
                            KeyCombo::default_clip(),
                            true,
                        ) {
                            crate::hotkey::set_clip_combo(self.prefs.clips.keybind);
                            changed = true;
                        }
                    });
                });
            });

        // ---- Capture Settings ----
        section(ui, t, 1, "Capture Settings");

        let len_lbl = match self.prefs.clips.length_secs {
            15 => "15 Seconds",
            60 => "1 Minute",
            120 => "2 Minutes",
            _ => "30 Seconds",
        };
        if dropdown_row(
            ui,
            t,
            "clip_len_combo",
            "Clip Length",
            "By default, clips are 30 seconds long.",
            len_lbl,
            &[(15, "15 Seconds"), (30, "30 Seconds"), (60, "1 Minute"), (120, "2 Minutes")],
            &mut self.prefs.clips.length_secs,
        ) {
            changed = true;
        }

        let fps_lbl = match self.prefs.clips.fps {
            15 => "15 FPS",
            30 => "30 FPS",
            _ => "60 FPS",
        };
        if dropdown_row(
            ui,
            t,
            "clip_fps_combo",
            "Clip Frame Rate",
            "This is the maximum frame rate your clips will be recorded at.",
            fps_lbl,
            &[(15, "15 FPS"), (30, "30 FPS"), (60, "60 FPS")],
            &mut self.prefs.clips.fps,
        ) {
            changed = true;
        }

        let res_lbl = match self.prefs.clips.resolution {
            720 => "720p",
            1440 => "1440p",
            0 => "Source",
            _ => "1080p",
        };
        if dropdown_row(
            ui,
            t,
            "clip_res_combo",
            "Clip Resolution",
            "This is the maximum resolution your clips will be recorded in.",
            res_lbl,
            &[(720, "720p"), (1080, "1080p"), (1440, "1440p"), (0, "Source")],
            &mut self.prefs.clips.resolution,
        ) {
            changed = true;
        }

        ui.label(RichText::new("Clip Quality").font(crate::style::medium(15.5)).color(t.header_primary));
        ui.label(
            RichText::new("This is the quality your clips will be recorded at. Higher-quality results in larger file sizes.")
                .size(13.5)
                .color(t.text_muted),
        );
        ui.add_space(6.0);
        if stepped_slider(
            ui,
            t,
            "clip_quality_slider",
            &mut self.prefs.clips.quality_pct,
            10,
            100,
            &[(10, "10%"), (25, "25%"), (50, "50%"), (75, "75%"), (100, "100%")],
        ) {
            changed = true;
        }
        ui.add_space(12.0);

        // Info banner matching Screenshot 4
        Frame::none()
            .fill(INFO_BLUE.gamma_multiply(0.08))
            .stroke(Stroke::new(1.0_f32, INFO_BLUE.gamma_multiply(0.45)))
            .rounding(6.0)
            .inner_margin(Margin::symmetric(12.0, 10.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let (ic_r, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                    ui.painter().circle_filled(ic_r.center(), 8.5, INFO_BLUE);
                    ui.painter().text(ic_r.center(), Align2::CENTER_CENTER, "i", FontId::proportional(12.0), Color32::WHITE);
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Please note that clips are currently captured at the same quality as your stream when streaming.")
                            .size(13.5)
                            .color(t.header_primary),
                    );
                });
            });
        ui.add_space(16.0);

        if let Some(on) = toggle_row(
            ui,
            t,
            "Enable Reminders",
            "After a clip is captured, show a reminder for new clips.",
            self.prefs.clips.reminders,
        ) {
            self.prefs.clips.reminders = on;
            changed = true;
        }

        // ---- Storage ----
        section(ui, t, 2, "Storage");
        ui.label(RichText::new("Storage Location").font(crate::style::medium(15.5)).color(t.header_primary));
        ui.label(RichText::new("Choose where to store your clips.").size(13.5).color(t.text_muted));
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let mut path_ro = self.prefs.clips.storage_dir.clone();
            ui.add_enabled(
                false,
                TextEdit::singleline(&mut path_ro).desired_width((ui.available_width() - 220.0).max(200.0)),
            );
            let edit_btn = ui
                .add(
                    Button::new(RichText::new("Edit Location").color(t.header_primary))
                        .fill(overlay(0.1))
                        .stroke(Stroke::new(1.0_f32, t.border_subtle))
                        .rounding(4.0),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if edit_btn.clicked() {
                if let Some(picked) = rfd::FileDialog::new()
                    .set_directory(&self.prefs.clips.storage_dir)
                    .pick_folder()
                {
                    self.prefs.clips.storage_dir = picked.to_string_lossy().into_owned();
                    self.clips.refresh_library(&self.prefs.clips.storage_dir, true);
                    changed = true;
                }
            }
            let open_btn = ui
                .add(Button::new(RichText::new("Open Folder").color(t.header_primary)).fill(overlay(0.08)).rounding(4.0))
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if open_btn.clicked() {
                let p = std::path::PathBuf::from(&self.prefs.clips.storage_dir);
                let _ = std::fs::create_dir_all(&p);
                crate::clips::open_in_os(&p);
            }
        });

        // ---- Saved Clips Library ----
        section(ui, t, 3, "Saved Clips");
        let buf = voice::clip_buffer_status();
        let mut save_now = false;
        Frame::none()
            .fill(overlay(0.04))
            .stroke(Stroke::new(1.0_f32, t.border_subtle))
            .rounding(8.0)
            .inner_margin(Margin::same(14.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let status_text = if self.clips.is_saving() {
                        "Saving clip to MP4...".to_string()
                    } else if !self.prefs.clips.enabled {
                        "Clipping is off. Enable Clipping above to buffer gameplay and streams.".into()
                    } else if buf.frame_count > 0 {
                        format!(
                            "Rolling buffer active: {:.1}s buffered ({}×{} @ {} FPS)",
                            buf.buffered_secs, buf.width, buf.height, buf.fps
                        )
                    } else if let Some(err) = self.clips.recorder_error() {
                        err.to_string()
                    } else if self.clips.is_background_capturing() {
                        "Background capture starting...".into()
                    } else {
                        "Waiting for stream or screen frames...".into()
                    };
                    ui.label(RichText::new(status_text).size(13.5).color(t.text_muted));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let btn = ui
                            .add_enabled(
                                self.prefs.clips.enabled && buf.frame_count > 0 && !self.clips.is_saving(),
                                Button::new(RichText::new("Save Clip Now").color(Color32::WHITE)).fill(BRAND).rounding(4.0),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand);
                        if btn.clicked() {
                            save_now = true;
                        }
                    });
                });
            });
        if save_now {
            let ctx = ui.ctx().clone();
            self.trigger_save_clip(&ctx);
        }

        ui.add_space(12.0);
        self.clips.refresh_library(&self.prefs.clips.storage_dir, false);
        let clips_snapshot = self.clips.library.clone();
        if clips_snapshot.is_empty() {
            ui.label(RichText::new("No saved clips in your storage folder yet.").size(13.5).color(t.text_muted));
        } else {
            let mut delete_path: Option<std::path::PathBuf> = None;
            let mut share_path: Option<std::path::PathBuf> = None;
            for clip in &clips_snapshot {
                Frame::none()
                    .fill(overlay(0.03))
                    .stroke(Stroke::new(1.0_f32, t.border_subtle))
                    .rounding(6.0)
                    .inner_margin(Margin::symmetric(12.0, 10.0))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(RichText::new(&clip.filename).font(crate::style::medium(14.0)).color(t.header_primary));
                                ui.label(RichText::new(format_size(clip.size_bytes)).size(12.0).color(t.text_muted));
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.add(Button::new(RichText::new("Delete").size(12.0).color(DANGER_RED)).fill(Color32::TRANSPARENT)).clicked() {
                                    delete_path = Some(clip.path.clone());
                                }
                                if self.current_channel.is_some() {
                                    if ui.add(Button::new(RichText::new("Share to Chat").size(12.0).color(Color32::WHITE)).fill(BRAND).rounding(4.0)).clicked() {
                                        share_path = Some(clip.path.clone());
                                    }
                                }
                                if ui.add(Button::new(RichText::new("Open").size(12.0).color(t.header_primary)).fill(overlay(0.1)).rounding(4.0)).clicked() {
                                    crate::clips::open_in_os(&clip.path);
                                }
                            });
                        });
                    });
                ui.add_space(6.0);
            }
            if let Some(p) = delete_path {
                let _ = std::fs::remove_file(&p);
                self.clips.refresh_library(&self.prefs.clips.storage_dir, true);
            }
            if let Some(p) = share_path {
                if let Some(ch) = self.current_channel {
                    self.add_upload_paths(ch, vec![p]);
                    self.settings_open = false;
                    self.toast("Clip attached to your current channel!", false);
                }
            }
        }

        if changed {
            self.save_prefs();
        }
    }

    // =========================================================================
    // Settings → Games & Apps → Game Overlay
    // =========================================================================
    pub(super) fn game_overlay_tab(&mut self, ui: &mut Ui, t: &Theme) {
        let mut changed = false;

        section(ui, t, 0, "Game Overlay");

        // Top 3 Discord 2026 cards: Enable Overlay, Enable Legacy Overlay, Report a Problem
        Frame::none()
            .fill(overlay(0.04))
            .stroke(Stroke::new(1.0_f32, t.border_subtle))
            .rounding(10.0)
            .inner_margin(Margin::same(16.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_top(|ui| {
                    let w = (ui.available_width() - 80.0).max(160.0);
                    ui.vertical(|ui| {
                        ui.set_width(w);
                        ui.label(RichText::new("Enable Overlay").font(crate::style::medium(15.5)).color(t.header_primary));
                        ui.label(
                            RichText::new("Lighter, faster and more customisable. Requires Borderless display setting.")
                                .size(13.5)
                                .color(t.text_muted),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(icon::CHEVRON_SMALL_RIGHT).font(icon_font(15.0)).color(t.text_muted));
                        if switch(ui, t, &mut self.prefs.overlay.enabled).changed() {
                            if !self.prefs.overlay.enabled {
                                self.overlay.preview_open = false;
                                self.overlay.unlocked = false;
                            }
                            changed = true;
                        }
                    });
                });
            });
        ui.add_space(10.0);

        Frame::none()
            .fill(overlay(0.04))
            .stroke(Stroke::new(1.0_f32, t.border_subtle))
            .rounding(10.0)
            .inner_margin(Margin::same(16.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_top(|ui| {
                    let w = (ui.available_width() - 80.0).max(160.0);
                    ui.vertical(|ui| {
                        ui.set_width(w);
                        ui.label(RichText::new("Enable Legacy Overlay").font(crate::style::medium(15.5)).color(t.header_primary));
                        ui.label(RichText::new("Legacy Overlay available for all supported games.").size(13.5).color(t.text_muted));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(icon::CHEVRON_SMALL_RIGHT).font(icon_font(15.0)).color(t.text_muted));
                        if switch(ui, t, &mut self.prefs.overlay.legacy_enabled).changed() {
                            changed = true;
                        }
                    });
                });
            });
        ui.add_space(10.0);

        Frame::none()
            .fill(overlay(0.04))
            .stroke(Stroke::new(1.0_f32, t.border_subtle))
            .rounding(10.0)
            .inner_margin(Margin::same(16.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("Report a Problem").font(crate::style::medium(15.5)).color(t.header_primary));
                        ui.label(RichText::new("If Overlay isn't working as expected, let us know so we can fix it.").size(13.5).color(t.text_muted));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let report_btn = ui
                            .add(Button::new(RichText::new("Report").color(Color32::WHITE)).fill(BRAND).min_size(vec2(82.0, 32.0)).rounding(6.0))
                            .on_hover_cursor(egui::CursorIcon::PointingHand);
                        if report_btn.clicked() {
                            ui.ctx().open_url(egui::OpenUrl::new_tab("https://github.com/henrylokcw/Discord-Phoenix/issues"));
                        }
                    });
                });
            });
        ui.add_space(12.0);

        // Live Overlay layout editor & quick controls
        let lock_key_str = self.prefs.overlay.lock_keybind.label();
        ui.horizontal(|ui| {
            let edit_lbl = if self.overlay.unlocked {
                "Lock In-Game Overlay".to_string()
            } else {
                format!("Open In-Game Widgets ({lock_key_str})")
            };
            let edit_btn = ui
                .add_enabled(
                    self.prefs.overlay.enabled,
                    Button::new(RichText::new(edit_lbl).color(Color32::WHITE))
                        .fill(if self.overlay.unlocked { DANGER_RED } else { BRAND })
                        .rounding(6.0),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if edit_btn.clicked() {
                if self.overlay.unlocked {
                    self.overlay.unlocked = false;
                    self.overlay.widgets_menu_open = false;
                } else {
                    self.overlay.preview_open = true;
                    self.overlay.unlocked = true;
                }
            }

            let reset_btn = ui
                .add(
                    Button::new(RichText::new("↺ Reset Default Layout").color(t.header_primary))
                        .fill(overlay(0.1))
                        .stroke(Stroke::new(1.0_f32, t.border_subtle))
                        .rounding(6.0),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if reset_btn.clicked() {
                self.prefs.overlay.reset_default_layout();
                changed = true;
                self.toast("Overlay widget layout reset to default.", false);
            }

            let hide_lbl = if self.prefs.overlay.hide_all { "Show All Widgets" } else { "Hide All" };
            let hide_btn = ui
                .add(
                    Button::new(RichText::new(hide_lbl).color(t.header_primary))
                        .fill(overlay(0.08))
                        .rounding(6.0),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if hide_btn.clicked() {
                self.prefs.overlay.hide_all = !self.prefs.overlay.hide_all;
                changed = true;
            }
        });

        thin_divider(ui, t);

        // Toggle Overlay Lock keybind + clickable regions
        ui.horizontal(|ui| {
            ui.label(RichText::new("Toggle Overlay Lock").font(crate::style::medium(15.5)).color(t.header_primary));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if keybind_box(
                    ui,
                    t,
                    egui::Id::new("overlay_keybind_rec"),
                    &mut self.prefs.overlay.lock_keybind,
                    KeyCombo::default_overlay(),
                    true,
                ) {
                    crate::hotkey::set_overlay_combo(self.prefs.overlay.lock_keybind);
                    changed = true;
                }
            });
        });
        ui.add_space(16.0);

        if let Some(on) = toggle_row(
            ui,
            t,
            "Enable overlay clickable regions",
            "Allows areas of the overlay (i.e. notifications) to be clickable while the overlay is locked.",
            self.prefs.overlay.clickable_regions,
        ) {
            self.prefs.overlay.clickable_regions = on;
            changed = true;
        }

        // ---- Widgets ----
        section(ui, t, 1, "Widgets");
        ui.label(
            RichText::new("Choose what shows up in your overlay and pin widgets to stay visible while locked.")
                .size(13.5)
                .color(t.text_muted),
        );
        ui.add_space(12.0);

        for (title, desc, enabled_slot, pin_slot) in [
            ("Voice", "Who's talking in your call", &mut self.prefs.overlay.widget_voice, &mut self.prefs.overlay.layout_voice.pinned),
            ("Quick Actions", "Mute, deafen, camera, screen share, clips and more", &mut self.prefs.overlay.widget_quick_actions, &mut self.prefs.overlay.layout_quick_actions.pinned),
            ("Notifications", "Messages, calls and invites", &mut self.prefs.overlay.widget_notifications, &mut self.prefs.overlay.layout_notifications.pinned),
            ("Activity", "What you and your friends are playing", &mut self.prefs.overlay.widget_activity, &mut self.prefs.overlay.layout_activity.pinned),
            ("Video", "Cameras in your call", &mut self.prefs.overlay.widget_video, &mut self.prefs.overlay.layout_video.pinned),
            ("Streams", "Streams in your call", &mut self.prefs.overlay.widget_streams, &mut self.prefs.overlay.layout_streams.pinned),
        ] {
            ui.horizontal_top(|ui| {
                let w = (ui.available_width() - 140.0).max(160.0);
                ui.vertical(|ui| {
                    ui.set_width(w);
                    ui.label(RichText::new(title).font(crate::style::medium(16.0)).color(t.header_primary));
                    ui.add_space(2.0);
                    ui.add(egui::Label::new(RichText::new(desc).size(14.0).color(t.text_muted)).wrap());
                });
                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    if switch(ui, t, enabled_slot).changed() {
                        changed = true;
                    }
                    let pin_btn = ui
                        .add_enabled(
                            *enabled_slot,
                            Button::new(
                                RichText::new(if *pin_slot { "Pinned" } else { "Pin" })
                                    .size(11.5)
                                    .color(if *pin_slot { Color32::WHITE } else { t.text_muted }),
                            )
                            .fill(if *pin_slot { BRAND.gamma_multiply(0.45) } else { overlay(0.08) })
                            .stroke(Stroke::new(1.0_f32, if *pin_slot { BRAND } else { t.border_subtle }))
                            .rounding(5.0),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text("Keep this widget visible in-game when overlay is locked");
                    if pin_btn.clicked() {
                        *pin_slot = !*pin_slot;
                        changed = true;
                    }
                });
            });
            ui.add_space(16.0);
        }

        // ---- Voice Widget ----
        section(ui, t, 2, "Voice Widget");

        // Live interactive preview box (matching Screenshot 2!)
        self.paint_voice_widget_preview(ui, t);
        ui.add_space(18.0);

        let mut av_mode = u32::from(self.prefs.overlay.avatar_large);
        if dropdown_row(
            ui,
            t,
            "ov_avatar_size",
            "Avatar Size",
            "",
            if av_mode == 1 { "Large" } else { "Small" },
            &[(1, "Large"), (0, "Small")],
            &mut av_mode,
        ) {
            self.prefs.overlay.avatar_large = av_mode == 1;
            changed = true;
        }

        let mut dn_mode = u32::from(self.prefs.overlay.display_names);
        let dn_lbl = match dn_mode {
            1 => "Only While Speaking",
            2 => "Never",
            _ => "Always",
        };
        if dropdown_row(
            ui,
            t,
            "ov_display_names",
            "Display Names",
            "",
            dn_lbl,
            &[(0, "Always"), (1, "Only While Speaking"), (2, "Never")],
            &mut dn_mode,
        ) {
            self.prefs.overlay.display_names = dn_mode as u8;
            changed = true;
        }

        let mut du_mode = u32::from(self.prefs.overlay.display_users);
        let du_lbl = if du_mode == 1 { "Only While Speaking" } else { "Always" };
        if dropdown_row(
            ui,
            t,
            "ov_display_users",
            "Display Users",
            "",
            du_lbl,
            &[(0, "Always"), (1, "Only While Speaking")],
            &mut du_mode,
        ) {
            self.prefs.overlay.display_users = du_mode as u8;
            changed = true;
        }

        ui.label(RichText::new("Max Users Displayed").font(crate::style::medium(15.5)).color(t.header_primary));
        ui.add_space(6.0);
        let mut max_u = u32::from(self.prefs.overlay.max_users);
        if stepped_slider(
            ui,
            t,
            "ov_max_users",
            &mut max_u,
            0,
            25,
            &[(0, "Off"), (5, "5"), (10, "10"), (15, "15"), (20, "20"), (25, "25")],
        ) {
            self.prefs.overlay.max_users = max_u as u8;
            changed = true;
        }

        // ---- Notifications ----
        section(ui, t, 3, "Notifications");
        for (title, desc, slot) in [
            ("Messages", "For each text message notification, shows a notice that you can reply to.", &mut self.prefs.overlay.notif_messages),
            ("Welcome", "Shows a notice every time the overlay opens to let you know that the overlay is now active.", &mut self.prefs.overlay.notif_welcome),
            ("Go Live", "Lets you know when you are able to stream a game when the overlay first opens.", &mut self.prefs.overlay.notif_go_live),
            ("Game Activity", "Shows friends who are currently playing or have recently played the game you're currently playing.", &mut self.prefs.overlay.notif_game_activity),
            ("Now Playing", "Notifies you when a friend starts playing the game you're currently playing.", &mut self.prefs.overlay.notif_now_playing),
        ] {
            if let Some(on) = toggle_row(ui, t, title, desc, *slot) {
                *slot = on;
                changed = true;
            }
        }

        if changed {
            self.save_prefs();
        }
    }

    /// Live Voice Widget preview card matching Screenshot 2.
    fn paint_voice_widget_preview(&self, ui: &mut Ui, t: &Theme) {
        let ov = &self.prefs.overlay;
        let me_name = self
            .store
            .me
            .as_ref()
            .map(|u| u.display_name().to_string())
            .unwrap_or_else(|| "You".into());
        let me_avatar = self.store.me.as_ref().map(|u| u.avatar_or_default(64));

        // (name, avatar, speaking, muted, deafened)
        let samples = [
            (me_name, me_avatar, false, false, false),
            ("Acetaminophen".into(), None, false, true, false),
            ("Kovanth".into(), None, true, false, false),
            ("Scynder".into(), None, false, false, true),
        ];
        let mut shown: Vec<_> = samples
            .iter()
            .filter(|(_, _, speaking, _, _)| ov.display_users == 0 || *speaking)
            .collect();
        if ov.max_users > 0 && shown.len() > ov.max_users as usize {
            shown.truncate(ov.max_users as usize);
        }

        Frame::none()
            .fill(Color32::from_rgb(15, 16, 20))
            .stroke(Stroke::new(1.0_f32, t.border_subtle))
            .rounding(10.0)
            .inner_margin(Margin::symmetric(24.0, 22.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    Frame::none()
                        .fill(Color32::from_rgba_unmultiplied(24, 25, 30, 210))
                        .stroke(Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 28)))
                        .rounding(8.0)
                        .inner_margin(Margin::same(14.0))
                        .show(ui, |ui| {
                            ui.set_width(210.0);
                            let av_sz = if ov.avatar_large { 30.0 } else { 20.0 };
                            for (name, av, speaking, muted, deafened) in &shown {
                                ui.horizontal(|ui| {
                                    let (av_r, _) = ui.allocate_exact_size(vec2(av_sz + 4.0, av_sz + 4.0), Sense::hover());
                                    if *speaking {
                                        ui.painter().circle_stroke(av_r.center(), av_sz * 0.5 + 2.0, Stroke::new(2.0_f32, SPEAKING_GREEN));
                                    }
                                    super::paint_avatar(ui, Rect::from_center_size(av_r.center(), vec2(av_sz, av_sz)), av.clone(), name);

                                    let show_name = match ov.display_names {
                                        0 => true,
                                        1 => *speaking,
                                        _ => false,
                                    };
                                    if show_name {
                                        Frame::none()
                                            .fill(Color32::from_rgb(28, 30, 36))
                                            .rounding(10.0)
                                            .inner_margin(Margin::symmetric(9.0, 3.0))
                                            .show(ui, |ui| {
                                                ui.horizontal(|ui| {
                                                    ui.spacing_mut().item_spacing.x = 5.0;
                                                    ui.label(
                                                        RichText::new(name)
                                                            .size(if ov.avatar_large { 12.5 } else { 11.0 })
                                                            .color(if *speaking { Color32::WHITE } else { Color32::from_rgb(200, 204, 214) }),
                                                    );
                                                    if *deafened {
                                                        ui.label(RichText::new(icon::DEAFENED).font(icon_font(12.0)).color(t.text_muted));
                                                    } else if *muted {
                                                        ui.label(RichText::new(icon::MIC_OFF).font(icon_font(12.0)).color(t.text_muted));
                                                    }
                                                });
                                            });
                                    }
                                });
                                ui.add_space(4.0);
                            }
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                Frame::none()
                                    .fill(Color32::from_rgb(28, 30, 36))
                                    .stroke(Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 22)))
                                    .rounding(12.0)
                                    .inner_margin(Margin::symmetric(10.0, 3.0))
                                    .show(ui, |ui| {
                                        ui.label(RichText::new("Voice Channel").size(11.5).strong().color(Color32::WHITE));
                                    });
                                let (pin_r, _) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::hover());
                                ui.painter().circle_filled(pin_r.center(), 11.0, BRAND.gamma_multiply(0.28));
                                ui.painter().circle_stroke(pin_r.center(), 11.0, Stroke::new(1.0_f32, BRAND));
                                ui.painter().text(pin_r.center(), Align2::CENTER_CENTER, icon::PIN, icon_font(11.0), Color32::WHITE);
                            });
                        });
                });
            });
    }

    /// Add or update an entry in `prefs.registered_games` by executable key.
    pub fn upsert_registered_game(
        &mut self,
        exe: String,
        name: String,
        app_id: Option<String>,
        icon: Option<String>,
        verified: bool,
        last_played_secs: u64,
    ) {
        if let Some(existing) = self
            .prefs
            .registered_games
            .iter_mut()
            .find(|g| g.exe.eq_ignore_ascii_case(&exe) || (app_id.is_some() && g.app_id == app_id))
        {
            if !name.is_empty() && existing.verified == verified {
                existing.name = name;
            }
            if app_id.is_some() {
                existing.app_id = app_id;
            }
            if icon.is_some() {
                existing.icon = icon;
            }
            existing.verified |= verified;
            if last_played_secs > existing.last_played_secs {
                existing.last_played_secs = last_played_secs;
            }
        } else {
            self.prefs.registered_games.push(RegisteredGame {
                exe,
                name,
                app_id,
                icon,
                verified,
                last_played_secs,
                enabled: true,
                overlay_enabled: true,
            });
        }
    }

    /// Push all user-registered custom games to the live `game_detect` scanner.
    pub fn sync_custom_games(&self) {
        let rules = self
            .prefs
            .registered_games
            .iter()
            .filter(|g| !g.verified && !g.exe.is_empty())
            .map(|g| crate::game_detect::CustomGameRule { exe: g.exe.clone(), name: g.name.clone() })
            .collect();
        crate::game_detect::set_custom_games(rules);
    }
}
