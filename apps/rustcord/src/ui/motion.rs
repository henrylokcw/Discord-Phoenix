//! Phoenix Motion engine: spring physics, smooth value transitions, view
//! cross-fades, and opening/closing motion for everything that floats (popouts,
//! menus, tooltips, dialogs, and dimmed backdrops).
//!
//! Designed to bring Discord's official Rust/GPUI ("Project Phoenix") smooth,
//! velocity-preserving motion to every interactive surface while costing ~0%
//! CPU when idle and fully respecting Settings → Accessibility → Reduced Motion.

use eframe::egui::{
    self,
    emath::TSTransform,
    epaint::{shape_transform::adjust_colors, ClippedShape},
    layers::ShapeIdx,
    Color32, LayerId, Order, Rect, Vec2,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Settings → Accessibility → "Open and close animations".
pub static ENABLED: AtomicBool = AtomicBool::new(true);

/// A layer with more shapes than this isn't copied for a closing animation
/// (a whole settings page): it opens with motion and closes at once.
const MAX_KEPT: usize = 3000;

/// How a floating layer arrives and leaves.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Motion {
    /// Chosen from the layer: a backdrop fades, a tooltip or menu fades in
    /// growing slightly with a subtle upward glide.
    Auto,
    /// Discord's popout: slides smoothly into place with subtle fade & lift.
    Slide(Vec2),
    /// Discord's modal: fades in with a crisp spring-eased scale.
    Modal,
    /// Always on screen (a floating panel, a drag ghost): left alone.
    Still,
}

/// The numbers behind a [`Motion`].
struct Spec {
    secs_in: f32,
    secs_out: f32,
    /// Size it grows from (and, for modals, shrinks back to).
    scale: f32,
    slide: Vec2,
    fade_in: bool,
    shrink_out: bool,
    spring_in: bool,
}

impl Spec {
    fn of(motion: Motion, order: Order, rect: Rect, screen: Rect) -> Self {
        let plain = Self {
            secs_in: 0.16,
            secs_out: 0.11,
            scale: 0.95,
            slide: egui::vec2(0.0, 4.0),
            fade_in: true,
            shrink_out: false,
            spring_in: false,
        };
        match motion {
            Motion::Slide(slide) => Self {
                secs_in: 0.20,
                secs_out: 0.12,
                scale: 0.97,
                slide,
                fade_in: true,
                shrink_out: false,
                spring_in: false,
            },
            Motion::Modal => Self {
                secs_in: 0.22,
                secs_out: 0.15,
                scale: 0.90,
                slide: egui::vec2(0.0, 6.0),
                fade_in: true,
                shrink_out: true,
                spring_in: true,
            },
            // A backdrop (or a page as big as the window): pure smooth fade.
            _ if rect.width() >= screen.width() * 0.9 && rect.height() >= screen.height() * 0.9 => Self {
                secs_in: 0.18,
                secs_out: 0.14,
                scale: 1.0,
                slide: Vec2::ZERO,
                fade_in: true,
                shrink_out: false,
                spring_in: false,
            },
            _ if order == Order::Tooltip => Self {
                secs_in: 0.12,
                secs_out: 0.08,
                scale: 0.96,
                slide: egui::vec2(0.0, 3.0),
                fade_in: true,
                shrink_out: false,
                spring_in: false,
            },
            _ => plain,
        }
    }

    fn ease(&self, x: f32, arriving: bool) -> f32 {
        if arriving && self.spring_in {
            phoenix_spring_ease(x)
        } else {
            phoenix_ease_out(x)
        }
    }

    /// The layer `e` of the way in (1 = in place): its transform and opacity.
    fn at(&self, e: f32, rect: Rect, arriving: bool) -> (TSTransform, f32) {
        let scale = if arriving || self.shrink_out { self.scale + (1.0 - self.scale) * e } else { 1.0 };
        let slide = if arriving { self.slide * (1.0 - e) } else { self.slide * 0.5 * (1.0 - e) };
        let alpha = if arriving && !self.fade_in { 1.0 } else { e.clamp(0.0, 1.0) };
        (TSTransform::new(rect.center().to_vec2() * (1.0 - scale) + slide, scale), alpha)
    }
}

/// CSS `ease-out`: cubic-bezier(0, 0, 0.58, 1).
#[allow(dead_code)]
pub fn ease_out(x: f32) -> f32 {
    cubic_bezier(x, 0.0, 0.0, 0.58, 1.0)
}

/// Phoenix smooth deceleration curve: cubic-bezier(0.16, 1, 0.3, 1).
/// Fast initial response with a silky long landing, matching native GPU UI.
pub fn phoenix_ease_out(x: f32) -> f32 {
    cubic_bezier(x, 0.16, 1.0, 0.3, 1.0)
}

/// Subtle under-damped spring curve for modals (slight ~1.5% organic settle).
pub fn phoenix_spring_ease(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    if x >= 1.0 {
        return 1.0;
    }
    if x <= 0.0 {
        return 0.0;
    }
    // Analytic under-damped spring: 1 - e^(-6.5t) * (cos(5.2t) + 0.55*sin(5.2t))
    // Normalized so f(1) == 1.0 cleanly.
    let raw = |t: f32| 1.0 - (-6.5 * t).exp() * ((5.2 * t).cos() + 0.55 * (5.2 * t).sin());
    let end = raw(1.0);
    raw(x) / end
}

fn cubic_bezier(x: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    let bez = |t: f32, a: f32, b: f32| 3.0 * (1.0 - t) * (1.0 - t) * t * a + 3.0 * (1.0 - t) * t * t * b + t * t * t;
    let (mut lo, mut hi, mut t) = (0.0, 1.0, x);
    for _ in 0..16 {
        let cx = bez(t, x1, x2);
        if (cx - x).abs() < 1e-4 {
            break;
        }
        if cx < x {
            lo = t;
        } else {
            hi = t;
        }
        t = (lo + hi) / 2.0;
    }
    bez(t, y1, y2)
}

// ---- Frame-rate-independent Phoenix Spring & Smooth Value System ------------

#[derive(Clone, Copy)]
struct SpringTrack {
    value: f32,
    velocity: f32,
    last_time: f64,
    last_pass: u64,
}

#[derive(Clone, Copy)]
struct SmoothTrack {
    value: f32,
    last_time: f64,
    last_pass: u64,
}

#[derive(Clone, Copy)]
struct ViewSwitch {
    key: u64,
    since: f64,
}

struct Open {
    motion: Motion,
    key: u64,
    since: f64,
    rect: Rect,
    /// Its shapes as last painted, for the way out.
    last: Vec<ClippedShape>,
    pass: u64,
}

struct Ghost {
    layer: LayerId,
    motion: Motion,
    rect: Rect,
    since: f64,
    shapes: Vec<ClippedShape>,
}

#[derive(Default)]
struct State {
    open: HashMap<LayerId, Open>,
    ghosts: Vec<Ghost>,
    /// This frame's [`tag`]s.
    tags: HashMap<LayerId, (Motion, u64)>,
    springs: HashMap<egui::Id, SpringTrack>,
    smooths: HashMap<egui::Id, SmoothTrack>,
    switches: HashMap<egui::Id, ViewSwitch>,
    last_gc: f64,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

pub fn enabled() -> bool {
    ENABLED.load(Relaxed) && !super::REDUCED_MOTION.load(Relaxed)
}

/// Velocity-preserving damped spring solver (sub-stepped for stability at any
/// refresh rate from 30 Hz to 360 Hz). Returns the current animated value and
/// requests a repaint only while the spring is still in motion.
pub fn spring_with(ctx: &egui::Context, id: egui::Id, target: f32, stiffness: f32, damping: f32) -> f32 {
    if !enabled() {
        STATE.with(|s| s.borrow_mut().springs.remove(&id));
        return target;
    }
    let now = ctx.input(|i| i.time);
    let pass = ctx.cumulative_pass_nr();
    let (val, moving) = STATE.with(|s| {
        let mut s = s.borrow_mut();
        let entry = s.springs.entry(id).or_insert(SpringTrack {
            value: target,
            velocity: 0.0,
            last_time: now,
            last_pass: pass,
        });
        if entry.last_pass == pass {
            let active = (entry.value - target).abs() > 0.002 || entry.velocity.abs() > 0.02;
            return (entry.value, active);
        }
        let dt = ((now - entry.last_time) as f32).clamp(0.0, 0.05);
        entry.last_time = now;
        entry.last_pass = pass;

        if dt > 0.0 {
            // Sub-step at <= 4 ms for unconditional spring stability.
            let steps = ((dt / 0.004).ceil() as u32).clamp(1, 16);
            let h = dt / steps as f32;
            for _ in 0..steps {
                let accel = -stiffness * (entry.value - target) - damping * entry.velocity;
                entry.velocity += accel * h;
                entry.value += entry.velocity * h;
            }
        }
        // Settle cleanly onto the exact target once imperceptibly close.
        let tol = (target.abs().max(1.0) * 0.0015).max(0.002);
        if (entry.value - target).abs() < tol && entry.velocity.abs() < tol * 8.0 {
            entry.value = target;
            entry.velocity = 0.0;
            (target, false)
        } else {
            (entry.value, true)
        }
    });
    if moving {
        ctx.request_repaint();
    }
    val
}

/// Snappy Phoenix UI spring (crisp, responsive, virtually zero overshoot).
pub fn spring(ctx: &egui::Context, id: egui::Id, target: f32) -> f32 {
    spring_with(ctx, id, target, 380.0, 32.0)
}

/// Gently expressive Phoenix spring for rail pills, hover pops, and badges.
pub fn spring_bouncy(ctx: &egui::Context, id: egui::Id, target: f32) -> f32 {
    spring_with(ctx, id, target, 420.0, 26.0)
}

/// Critically-damped smooth drawer spring for side panels (member list,
/// DM profile, search panel): silky glide with zero overshoot.
pub fn spring_panel(ctx: &egui::Context, id: egui::Id, target: f32) -> f32 {
    spring_with(ctx, id, target, 320.0, 36.0)
}

/// Frame-rate-independent exponential smoothing (`1 - exp(-speed * dt)`),
/// ideal for hover color fades, icon brightness, and subtle opacity glides.
pub fn smooth(ctx: &egui::Context, id: egui::Id, target: f32, speed: f32) -> f32 {
    if !enabled() {
        STATE.with(|s| s.borrow_mut().smooths.remove(&id));
        return target;
    }
    let now = ctx.input(|i| i.time);
    let pass = ctx.cumulative_pass_nr();
    let (val, moving) = STATE.with(|s| {
        let mut s = s.borrow_mut();
        let entry = s.smooths.entry(id).or_insert(SmoothTrack {
            value: target,
            last_time: now,
            last_pass: pass,
        });
        if entry.last_pass == pass {
            return (entry.value, (entry.value - target).abs() > 0.003);
        }
        let dt = ((now - entry.last_time) as f32).clamp(0.0, 0.05);
        entry.last_time = now;
        entry.last_pass = pass;
        if dt > 0.0 {
            let alpha = 1.0 - (-speed * dt).exp();
            entry.value += (target - entry.value) * alpha;
        }
        if (entry.value - target).abs() < 0.003 {
            entry.value = target;
            (target, false)
        } else {
            (entry.value, true)
        }
    });
    if moving {
        ctx.request_repaint();
    }
    val
}

/// Alpha-aware RGBA color interpolation for smooth hover/selection transitions.
pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0 {
        return a;
    }
    if t >= 1.0 {
        return b;
    }
    let mix = |x: u8, y: u8| ((x as f32) + ((y as f32) - (x as f32)) * t).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgba_premultiplied(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()), mix(a.a(), b.a()))
}

/// Tracks switches of `key` (such as channel ID or server ID) and returns a
/// smooth `0.0..=1.0` Phoenix eased progress over `duration` seconds.
pub fn view_transition(ctx: &egui::Context, id: egui::Id, key: u64, duration: f32) -> f32 {
    if !enabled() || duration <= 0.0 {
        return 1.0;
    }
    let now = ctx.input(|i| i.time);
    let progress = STATE.with(|s| {
        let mut s = s.borrow_mut();
        match s.switches.get_mut(&id) {
            Some(sw) => {
                if sw.key != key {
                    sw.key = key;
                    sw.since = now;
                }
                ((now - sw.since) as f32 / duration).clamp(0.0, 1.0)
            }
            None => {
                // First appearance: start settled so initial load doesn't flash.
                s.switches.insert(id, ViewSwitch { key, since: now - duration as f64 - 1.0 });
                1.0
            }
        }
    });
    if progress < 1.0 {
        ctx.request_repaint();
        phoenix_ease_out(progress)
    } else {
        1.0
    }
}

/// Say how the layer `ui` paints into moves (each frame it's shown). When
/// `key` changes, it arrives again: a popout reused for someone else.
pub fn tag(ui: &egui::Ui, motion: Motion, key: u64) {
    if enabled() {
        let layer = ui.layer_id();
        STATE.with(|s| s.borrow_mut().tags.insert(layer, (motion, key)));
    }
}

fn fade(shape: &mut egui::Shape, alpha: f32) {
    if alpha < 1.0 {
        adjust_colors(shape, move |c| *c = faded(*c, alpha));
    }
}

/// `c` at `alpha` of its strength. Text laid out without a colour carries
/// egui's placeholder, which is swapped for the shape's own (already faded)
/// colour when drawn: changing it would paint the marker itself, in green.
fn faded(c: Color32, alpha: f32) -> Color32 {
    if c == Color32::PLACEHOLDER {
        c
    } else {
        c.gamma_multiply(alpha)
    }
}

/// Run once per frame, after everything is drawn.
pub fn end_frame(ctx: &egui::Context) {
    if !enabled() {
        STATE.with(|s| {
            let mut s = s.borrow_mut();
            if !s.open.is_empty() || !s.ghosts.is_empty() || !s.tags.is_empty() || !s.springs.is_empty() || !s.smooths.is_empty() {
                *s = State::default();
            }
        });
        return;
    }
    let (now, screen, pass) = (ctx.input(|i| i.time), ctx.screen_rect(), ctx.cumulative_pass_nr());
    // Periodically prune idle tracks older than 30 s so long sessions stay lean.
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        if now - s.last_gc > 30.0 {
            s.last_gc = now;
            s.springs.retain(|_, v| now - v.last_time < 30.0);
            s.smooths.retain(|_, v| now - v.last_time < 30.0);
        }
    });
    // Floating layers drawn this frame or the last, with where they are.
    // (Layers something else is already moving, a drag ghost, are left out.)
    let floating: Vec<(LayerId, Option<Rect>)> = ctx.memory(|m| {
        m.areas()
            .visible_layer_ids()
            .into_iter()
            .filter(|l| matches!(l.order, Order::Middle | Order::Foreground | Order::Tooltip) && !m.layer_transforms.contains_key(l))
            .map(|l| (l, m.area_rect(l.id)))
            .collect()
    });
    let moving = STATE.with(|s| {
        let mut s = s.borrow_mut();
        let s = &mut *s;
        if floating.is_empty() && s.open.is_empty() && s.ghosts.is_empty() {
            s.tags.clear();
            return false;
        }
        let mut moving = false;
        ctx.graphics_mut(|g| {
            for (layer, rect) in floating {
                let Some(list) = g.get_mut(layer).filter(|l| !l.is_empty()) else { continue };
                let (motion, key) = s.tags.get(&layer).copied().unwrap_or((Motion::Auto, 0));
                if motion == Motion::Still {
                    s.open.remove(&layer);
                    continue;
                }
                let rect = rect.unwrap_or(screen);
                let open = s.open.entry(layer).or_insert_with(|| Open { motion, key, since: now, rect, last: Vec::new(), pass });
                if open.key != key {
                    open.since = now;
                }
                (open.motion, open.key, open.rect, open.pass) = (motion, key, rect, pass);
                s.ghosts.retain(|gh| gh.layer != layer);
                let count = list.next_idx().0;
                open.last.clear();
                if count <= MAX_KEPT {
                    open.last.extend(list.all_entries().cloned());
                }
                let spec = Spec::of(motion, layer.order, rect, screen);
                let x = ((now - open.since) as f32 / spec.secs_in).clamp(0.0, 1.0);
                if x < 1.0 {
                    let (transform, alpha) = spec.at(spec.ease(x, true), rect, true);
                    for i in 0..count {
                        list.mutate_shape(ShapeIdx(i), |c| fade(&mut c.shape, alpha));
                    }
                    list.transform(transform);
                    moving = true;
                }
            }
            // The ones that weren't drawn this frame: on their way out.
            let gone: Vec<LayerId> = s.open.iter().filter(|(_, o)| o.pass != pass).map(|(l, _)| *l).collect();
            for layer in gone {
                if let Some(o) = s.open.remove(&layer).filter(|o| !o.last.is_empty()) {
                    s.ghosts.push(Ghost { layer, motion: o.motion, rect: o.rect, since: now, shapes: o.last });
                }
            }
            s.ghosts.retain(|gh| {
                let spec = Spec::of(gh.motion, gh.layer.order, gh.rect, screen);
                let x = ((now - gh.since) as f32 / spec.secs_out).clamp(0.0, 1.0);
                if x >= 1.0 {
                    return false;
                }
                let (transform, alpha) = spec.at(1.0 - spec.ease(x, false), gh.rect, false);
                let list = g.entry(gh.layer);
                for c in &gh.shapes {
                    let mut shape = c.shape.clone();
                    fade(&mut shape, alpha);
                    shape.transform(transform);
                    list.add(transform.mul_rect(c.clip_rect), shape);
                }
                moving = true;
                true
            });
        });
        s.tags.clear();
        moving
    });
    if moving {
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ease_out_matches_css() {
        assert_eq!(ease_out(0.0), 0.0);
        assert_eq!(ease_out(1.0), 1.0);
        // cubic-bezier(0, 0, 0.58, 1) at x = 0.5 is 0.6845 (Chrome).
        assert!((ease_out(0.5) - 0.6845).abs() < 0.005, "{}", ease_out(0.5));
        assert!(ease_out(0.25) < ease_out(0.5) && ease_out(0.5) < ease_out(0.75));
    }

    #[test]
    fn phoenix_curves_start_and_finish_cleanly() {
        assert_eq!(phoenix_ease_out(0.0), 0.0);
        assert_eq!(phoenix_ease_out(1.0), 1.0);
        assert!(phoenix_ease_out(0.3) > ease_out(0.3));
        assert_eq!(phoenix_spring_ease(0.0), 0.0);
        assert_eq!(phoenix_spring_ease(1.0), 1.0);
    }

    #[test]
    fn fading_keeps_uncoloured_text_uncoloured() {
        let ctx = egui::Context::default();
        let mut galley = None;
        let _ = ctx.run(Default::default(), |ctx| {
            galley = Some(ctx.fonts(|f| f.layout_no_wrap("Activity".into(), egui::FontId::default(), Color32::PLACEHOLDER)));
        });
        let mut shape = egui::Shape::galley(egui::Pos2::ZERO, galley.unwrap(), Color32::WHITE);
        fade(&mut shape, 0.5);
        let egui::Shape::Text(text) = &shape else { panic!("a text shape") };
        assert_eq!(text.fallback_color, Color32::WHITE.gamma_multiply(0.5));
        let glyphs: Vec<Color32> = text.galley.rows.iter().flat_map(|r| r.visuals.mesh.vertices.iter().map(|v| v.color)).collect();
        assert!(!glyphs.is_empty() && glyphs.iter().all(|c| *c == Color32::PLACEHOLDER), "{:?}", glyphs.first());
    }

    #[test]
    fn popout_slides_smoothly() {
        let rect = Rect::from_min_size(egui::pos2(100.0, 100.0), egui::vec2(300.0, 400.0));
        let spec = Spec::of(Motion::Slide(egui::vec2(10.0, 0.0)), Order::Foreground, rect, Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0)));
        let (t, _) = spec.at(1.0, rect, true);
        assert_eq!(t, TSTransform::IDENTITY);
    }

    #[test]
    fn modal_grows_from_its_centre() {
        let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let rect = Rect::from_center_size(screen.center(), egui::vec2(600.0, 400.0));
        let spec = Spec::of(Motion::Modal, Order::Foreground, rect, screen);
        let (t, alpha) = spec.at(0.0, rect, true);
        assert_eq!((t.scaling, alpha), (0.90, 0.0));
        // On the way out it shrinks back.
        assert_eq!(spec.at(0.0, rect, false).0.scaling, 0.90);
    }
}
