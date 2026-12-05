//! Discord's incoming server invite popup modal ("You've been invited to join …"),
//! triggered when opening a `discord.gg/<code>`, `discord.com/invite/<code>`, or
//! `discord://-/invite/<code>` link from a browser or OS protocol handler.

use crate::app::RustCord;
use crate::backend::Command;
use crate::features::AddServerRequest;
use crate::style::{icon, icon_font, medium, overlay, rgba, BOLD};
use discord::model::Id;
use eframe::egui::{self, pos2, vec2, Align, Align2, Color32, CursorIcon, FontFamily, FontId, Key, Layout, Rect, RichText, Rounding, Sense, Stroke};
use serde_json::Value;

const W: f32 = 440.0;
const BRAND: Color32 = Color32::from_rgb(0x58, 0x65, 0xf2);
const BRAND_HOVER: Color32 = Color32::from_rgb(0x47, 0x52, 0xc4);
const ONLINE_GREEN: Color32 = Color32::from_rgb(0x23, 0xa5, 0x5a);

#[derive(Clone, Debug)]
pub struct InvitePreview {
    pub guild_id: Option<Id>,
    pub guild_name: String,
    pub guild_icon: Option<String>,
    pub guild_splash: Option<String>,
    pub guild_description: Option<String>,
    pub channel_id: Option<Id>,
    pub channel_name: Option<String>,
    pub inviter: Option<String>,
    pub online_count: Option<u64>,
    pub member_count: Option<u64>,
}

impl InvitePreview {
    pub fn from_json(v: &Value) -> Self {
        let g = &v["guild"];
        let guild_id = Id::from_value(&g["id"]).or_else(|| Id::from_value(&v["guild_id"]));
        let guild_name = g["name"]
            .as_str()
            .or_else(|| v["channel"]["name"].as_str())
            .unwrap_or("Discord Server")
            .to_string();
        let guild_icon = g["icon"].as_str().filter(|s| !s.is_empty()).map(String::from);
        let guild_splash = g["splash"]
            .as_str()
            .or_else(|| g["banner"].as_str())
            .filter(|s| !s.is_empty())
            .map(String::from);
        let guild_description = g["description"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from);
        let channel_id = Id::from_value(&v["channel"]["id"]);
        let channel_name = v["channel"]["name"].as_str().filter(|s| !s.is_empty()).map(String::from);
        let inviter = v["inviter"]["global_name"]
            .as_str()
            .or_else(|| v["inviter"]["username"].as_str())
            .filter(|s| !s.is_empty())
            .map(String::from);
        let online_count = v["approximate_presence_count"].as_u64();
        let member_count = v["approximate_member_count"].as_u64();
        Self {
            guild_id,
            guild_name,
            guild_icon,
            guild_splash,
            guild_description,
            channel_id,
            channel_name,
            inviter,
            online_count,
            member_count,
        }
    }
}

pub struct InvitePopup {
    pub code: String,
    pub input: String,
    /// `None` while loading `GET /invites/{code}`.
    pub preview: Option<Result<InvitePreview, String>>,
    /// True while `POST /invites/{code}` is in flight.
    pub joining: bool,
    pub error: Option<String>,
}

fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(BOLD.into()))
}

fn format_count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn initials(name: &str) -> String {
    let mut out = String::new();
    for word in name.split_whitespace().take(3) {
        if let Some(c) = word.chars().next() {
            out.push(c);
        }
    }
    if out.is_empty() {
        "?".into()
    } else {
        out
    }
}

impl RustCord {
    /// Open the incoming server invite popup for `code` and fetch its preview.
    pub fn open_invite_popup(&mut self, code: String, input: String) {
        log::info!("deeplink: opening invite popup for {code}");
        self.invite_popup = Some(InvitePopup {
            code: code.clone(),
            input,
            preview: None,
            joining: false,
            error: None,
        });
        self.backend.send(Command::FetchInvite(code));
    }

    /// Answer to `Command::FetchInvite`.
    pub fn invite_preview_done(&mut self, code: String, result: Result<Value, String>) {
        if let Some(pop) = self.invite_popup.as_mut().filter(|p| p.code == code) {
            pop.preview = Some(result.map(|v| InvitePreview::from_json(&v)));
        }
    }

    /// Render the incoming server invite popup modal if open.
    pub fn invite_popup_ui(&mut self, ctx: &egui::Context) {
        // If a captcha is up for joining this server, let the captcha dialog take focus.
        if self.captcha.as_ref().is_some_and(|c| c.server.is_some()) {
            return;
        }
        let Some(mut pop) = self.invite_popup.take() else { return };
        let t = self.theme.clone();

        let mut close = ctx.input(|i| i.key_pressed(Key::Escape)) && !pop.joining;
        let mut accept = false;
        let mut go_guild: Option<(Id, Option<Id>)> = None;

        let already_in = pop
            .preview
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .and_then(|p| p.guild_id)
            .filter(|g| self.store.guilds.contains_key(g));

        let clicked_off = super::guild_pages::modal_frame(ctx, &t, "invite_popup", W, |ui| {
            // Optional splash/banner banner across the top.
            if let Some(Ok(p)) = &pop.preview {
                if let (Some(gid), Some(splash)) = (p.guild_id, p.guild_splash.as_deref()) {
                    let (r, _) = ui.allocate_exact_size(vec2(W, 108.0), Sense::hover());
                    ui.painter().rect_filled(r, Rounding { nw: 12.0, ne: 12.0, sw: 0.0, se: 0.0 }, t.bg_secondary);
                    let url = format!("https://cdn.discordapp.com/splashes/{}/{splash}.jpg?size=512", gid.0);
                    egui::Image::new(url)
                        .rounding(Rounding { nw: 12.0, ne: 12.0, sw: 0.0, se: 0.0 })
                        .paint_at(ui, r);
                }
            }

            // Close button in the top-right corner of the modal.
            let modal_rect = ui.max_rect();
            let close_r = Rect::from_min_size(pos2(modal_rect.right() - 40.0, modal_rect.top() + 8.0), vec2(32.0, 32.0));
            let cr = ui.interact(close_r, egui::Id::new("invite_popup_close"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
            if cr.hovered() {
                ui.painter().rect_filled(close_r, 8.0, overlay(0.14));
            }
            ui.painter().text(
                close_r.center(),
                Align2::CENTER_CENTER,
                icon::CLOSE,
                icon_font(14.0),
                if cr.hovered() { t.header_primary } else { t.interactive_normal },
            );
            if cr.clicked() && !pop.joining {
                close = true;
            }

            egui::Frame::none().inner_margin(egui::Margin::symmetric(24.0, 22.0)).show(ui, |ui| {
                ui.set_width(W - 48.0);
                match &pop.preview {
                    None => {
                        ui.vertical_centered(|ui| {
                            ui.add_space(24.0);
                            ui.spinner();
                            ui.add_space(12.0);
                            ui.label(RichText::new("Loading server invite\u{2026}").font(medium(15.0)).color(t.text_normal));
                            ui.add_space(4.0);
                            ui.label(RichText::new(&pop.input).size(12.5).color(t.text_muted));
                            ui.add_space(20.0);
                        });
                    }
                    Some(Err(err)) => {
                        ui.vertical_centered(|ui| {
                            ui.add_space(12.0);
                            ui.label(RichText::new("Invite Invalid").font(bold(22.0)).color(t.header_primary));
                            ui.add_space(8.0);
                            ui.add(egui::Label::new(RichText::new(err).size(14.0).color(t.text_muted)).wrap());
                            ui.add_space(20.0);
                            let btn = ui.add_sized(
                                vec2(W - 48.0, 40.0),
                                egui::Button::new(RichText::new("Continue to Discord (Phoenix)").font(medium(15.0)).color(Color32::WHITE))
                                    .fill(BRAND)
                                    .rounding(8.0),
                            );
                            if btn.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                                close = true;
                            }
                        });
                    }
                    Some(Ok(p)) => {
                        ui.vertical_centered(|ui| {
                            // Server icon (68x68 rounded squircle).
                            let (icon_r, _) = ui.allocate_exact_size(vec2(68.0, 68.0), Sense::hover());
                            ui.painter().rect_filled(icon_r, 18.0, t.bg_secondary);
                            if let (Some(gid), Some(hash)) = (p.guild_id, p.guild_icon.as_deref()) {
                                let ext = if hash.starts_with("a_") { "png" } else { "png" };
                                let url = format!("https://cdn.discordapp.com/icons/{}/{hash}.{ext}?size=128", gid.0);
                                egui::Image::new(url).rounding(18.0).paint_at(ui, icon_r);
                            } else {
                                ui.painter().text(
                                    icon_r.center(),
                                    Align2::CENTER_CENTER,
                                    initials(&p.guild_name),
                                    bold(22.0),
                                    t.header_primary,
                                );
                            }
                            ui.painter().rect_stroke(icon_r, 18.0, Stroke::new(1.0_f32, rgba(255, 255, 255, 24)));

                            ui.add_space(12.0);
                            let subtitle = match &p.inviter {
                                Some(who) => format!("{who} invited you to join"),
                                None => "You've been invited to join".to_string(),
                            };
                            ui.label(RichText::new(subtitle).size(14.0).color(t.text_muted));
                            ui.add_space(4.0);
                            ui.add(egui::Label::new(RichText::new(&p.guild_name).font(bold(22.0)).color(t.header_primary)).wrap());

                            if p.online_count.is_some() || p.member_count.is_some() {
                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                        let mut items = Vec::new();
                                        if let Some(online) = p.online_count {
                                            items.push((ONLINE_GREEN, format!("{} Online", format_count(online))));
                                        }
                                        if let Some(total) = p.member_count {
                                            items.push((t.text_muted, format!("{} Members", format_count(total))));
                                        }
                                        // Center the pill row horizontally.
                                        let est_w: f32 = items.iter().map(|(_, s)| 14.0 + s.len() as f32 * 7.2).sum::<f32>()
                                            + (items.len().saturating_sub(1) as f32 * 16.0);
                                        let pad = ((W - 48.0 - est_w) / 2.0).max(0.0);
                                        ui.add_space(pad);
                                        for (idx, (dot, text)) in items.iter().enumerate() {
                                            if idx > 0 {
                                                ui.add_space(14.0);
                                            }
                                            let (dr, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                                            ui.painter().circle_filled(dr.center(), 4.0, *dot);
                                            ui.label(RichText::new(text).size(13.0).color(t.text_normal));
                                        }
                                    });
                                });
                            }

                            if let Some(desc) = &p.guild_description {
                                ui.add_space(10.0);
                                ui.add(egui::Label::new(RichText::new(desc).size(13.5).color(t.text_muted)).wrap());
                            }

                            if let Some(ch) = &p.channel_name {
                                ui.add_space(6.0);
                                ui.label(RichText::new(format!("Channel: #{ch}")).size(12.5).color(t.text_muted));
                            }

                            if let Some(err) = &pop.error {
                                ui.add_space(10.0);
                                ui.add(egui::Label::new(RichText::new(err).size(13.0).color(t.danger)).wrap());
                            }

                            ui.add_space(20.0);
                            if let Some(gid) = already_in {
                                let label = "You're already in this server — Go to Server";
                                let (r, resp) = ui.allocate_exact_size(vec2(W - 48.0, 42.0), Sense::click());
                                let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                                ui.painter().rect_filled(r, 8.0, if resp.hovered() { BRAND_HOVER } else { BRAND });
                                ui.painter().text(r.center(), Align2::CENTER_CENTER, label, medium(15.0), Color32::WHITE);
                                if resp.clicked() {
                                    go_guild = Some((gid, p.channel_id));
                                }
                            } else {
                                let label = if pop.joining { "Joining\u{2026}" } else { "Accept Invite" };
                                let (r, resp) = ui.allocate_exact_size(
                                    vec2(W - 48.0, 42.0),
                                    if pop.joining { Sense::hover() } else { Sense::click() },
                                );
                                let resp = if pop.joining { resp } else { resp.on_hover_cursor(CursorIcon::PointingHand) };
                                let fill = if pop.joining {
                                    BRAND.gamma_multiply(0.6)
                                } else if resp.hovered() {
                                    BRAND_HOVER
                                } else {
                                    BRAND
                                };
                                ui.painter().rect_filled(r, 8.0, fill);
                                ui.painter().text(r.center(), Align2::CENTER_CENTER, label, medium(15.0), Color32::WHITE);
                                if resp.clicked() && !pop.joining {
                                    accept = true;
                                }
                            }

                            ui.add_space(8.0);
                            let dismiss = ui
                                .add(
                                    egui::Label::new(RichText::new("No Thanks").size(13.5).color(t.text_muted))
                                        .selectable(false)
                                        .sense(Sense::click()),
                                )
                                .on_hover_cursor(CursorIcon::PointingHand);
                            if dismiss.clicked() && !pop.joining {
                                close = true;
                            }
                        });
                    }
                }
            });
        });

        if clicked_off && !pop.joining {
            close = true;
        }

        if let Some((gid, ch)) = go_guild {
            self.settings_open = false;
            self.select_guild(Some(gid));
            if let Some(c) = ch.filter(|c| self.store.channels.contains_key(c)) {
                self.select_channel(Some(c));
            }
            return;
        }

        if accept {
            pop.joining = true;
            pop.error = None;
            let request = AddServerRequest::Join {
                code: pop.code.clone(),
                input: pop.input.clone(),
                session: self.gateway_session.clone(),
            };
            self.backend.send(Command::AddServer { request, captcha: None });
        }

        if !close {
            self.invite_popup = Some(pop);
        }
    }
}
