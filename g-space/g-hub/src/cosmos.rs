//! GPU cosmic canvases: breathing nebula, Z-depth parallax stars, shooting comet,
//! smooth shaded ringed planet, 3D extruded `G-CODE` banner, and sweeping divider.

use std::f32::consts::TAU;

use iced::mouse;
use iced::widget::canvas::{Frame, Geometry, Path, Program, Stroke};
use iced::{Color, Point, Rectangle, Size, Theme};

use crate::theme::{GTheme, lerp_color, nebula_color, rgb};

const GLYPH_G: &[&str] = &[
    "0111110", "1100011", "1100000", "1101111", "1100011", "1100011", "0111110",
];
const GLYPH_DASH: &[&str] = &[
    "0000000", "0000000", "0000000", "0111110", "0000000", "0000000", "0000000",
];
const GLYPH_C: &[&str] = &[
    "0111110", "1100011", "1100000", "1100000", "1100000", "1100011", "0111110",
];
const GLYPH_O: &[&str] = &[
    "0111110", "1100011", "1100011", "1100011", "1100011", "1100011", "0111110",
];
const GLYPH_D: &[&str] = &[
    "1111100", "1100110", "1100011", "1100011", "1100011", "1100110", "1111100",
];
const GLYPH_E: &[&str] = &[
    "1111111", "1100000", "1100000", "1111110", "1100000", "1100000", "1111111",
];

#[derive(Clone)]
pub struct Star {
    pub x: f32,
    pub y: f32,
    pub layer: u8,
    pub phase: f32,
    pub speed: f32,
    pub tint: u8,
}

impl Star {
    pub fn generate(count: usize) -> Vec<Self> {
        let mut seed: u32 = 0x51A7_2026;
        let mut next = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed as f32) / (u32::MAX as f32)
        };
        (0..count)
            .map(|i| {
                let r = next();
                let layer = if r > 0.90 {
                    2
                } else if r > 0.62 {
                    1
                } else {
                    0
                };
                Self {
                    x: next(),
                    y: next(),
                    layer,
                    phase: next() * TAU,
                    speed: 0.4 + next() * 1.4,
                    tint: (i % 4) as u8,
                }
            })
            .collect()
    }
}

pub struct CosmosCanvas<'a> {
    pub stars: &'a [Star],
    pub t: f32,
    pub cam_x: f32,
    pub cam_y: f32,
    pub theme: GTheme,
    pub show_planet: bool,
    pub dim_for_reading: bool,
}

impl<M> Program<M> for CosmosCanvas<'_> {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &iced::Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        frame.fill_rectangle(Point::ORIGIN, bounds.size(), self.theme.bg_void);

        let clouds = [
            (0.20 + (self.t * 0.08).sin() * 0.06, 0.28 + (self.t * 0.06).cos() * 0.05, 0.52, self.theme.nebula_a, 0.36),
            (0.78 + (self.t * 0.07).cos() * 0.05, 0.22 + (self.t * 0.09).sin() * 0.06, 0.44, self.theme.nebula_b, 0.32),
            (0.62 + (self.t * 0.05).sin() * 0.07, 0.80 + (self.t * 0.07).cos() * 0.04, 0.48, self.theme.nebula_c, 0.26),
        ];
        for (cx, cy, rad, col, alpha) in clouds {
            let center = Point::new(
                bounds.width * cx - self.cam_x * 16.0,
                bounds.height * cy - self.cam_y * 12.0,
            );
            let max_r = bounds.width.max(bounds.height) * rad;
            let steps = 28;
            for step in 0..steps {
                let f = 1.0 - step as f32 / steps as f32;
                let mut c = col;
                c.a = alpha / steps as f32 * 0.85;
                frame.fill(&Path::circle(center, max_r * f), c);
            }
        }

        let star_dim = if self.dim_for_reading { 0.35 } else { 1.0 };
        for s in self.stars {
            let (drift, par) = match s.layer {
                0 => (0.002, 10.0),
                1 => (0.006, 26.0),
                _ => (0.011, 52.0),
            };
            let px = (s.x - self.t * drift).rem_euclid(1.0) * bounds.width - self.cam_x * par;
            let py = s.y * bounds.height - self.cam_y * (par * 0.65);
            let tw = (0.28 + 0.72 * ((self.t * s.speed + s.phase).sin() * 0.5 + 0.5)) * star_dim;
            let base = match s.tint {
                0 => self.theme.text,
                1 => self.theme.accent_soft,
                2 => self.theme.accent,
                _ => self.theme.warning,
            };
            match s.layer {
                0 => frame.fill_rectangle(Point::new(px, py), Size::new(1.2, 1.2), Color { a: tw * 0.45, ..base }),
                1 => frame.fill_rectangle(Point::new(px, py), Size::new(2.0, 2.0), Color { a: tw * 0.75, ..base }),
                _ => {
                    let r = 3.5 + tw * 3.5;
                    let c = Color { a: (0.45 + tw * 0.5) * star_dim, ..base };
                    frame.stroke(&Path::line(Point::new(px - r, py), Point::new(px + r, py)), Stroke::default().with_color(c).with_width(1.1));
                    frame.stroke(&Path::line(Point::new(px, py - r), Point::new(px, py + r)), Stroke::default().with_color(c).with_width(1.1));
                    frame.fill(&Path::circle(Point::new(px, py), 1.6), Color { a: 0.9 * star_dim, ..Color::WHITE });
                }
            }
        }

        let cycle = self.t % 6.2;
        if !self.dim_for_reading && cycle < 1.5 {
            let p = cycle / 1.5;
            let head = Point::new(bounds.width * (1.02 - p * 0.75), bounds.height * (0.06 + p * 0.34));
            for i in 1..=10 {
                let f = i as f32 / 10.0;
                let a = Point::new(head.x + (i - 1) as f32 * 10.0, head.y - (i - 1) as f32 * 4.5);
                let b = Point::new(head.x + i as f32 * 10.0, head.y - i as f32 * 4.5);
                let mut tc = lerp_color(self.theme.accent_soft, self.theme.accent, f);
                tc.a = (1.0 - f) * (1.0 - p * 0.4) * 0.75;
                frame.stroke(&Path::line(a, b), Stroke::default().with_color(tc).with_width(2.2 * (1.0 - f * 0.65)));
            }
            frame.fill(&Path::circle(head, 2.4), Color::WHITE);
        }

        if self.show_planet && bounds.width > 640.0 {
            let pc = Point::new(bounds.width - 118.0 - self.cam_x * 20.0, 128.0 - self.cam_y * 14.0);
            let pr = 34.0;
            let tilt = -0.26f32;
            let ring_rx = 74.0;
            let ring_ry = 18.0;

            for s in 0..26 {
                let f = 1.0 + (26 - s) as f32 * 0.055;
                frame.fill(&Path::circle(pc, pr * f), Color { a: 0.0045, ..self.theme.accent });
            }

            let segs = 44;
            for i in 0..segs {
                let a0 = std::f32::consts::PI + (i as f32 / segs as f32) * std::f32::consts::PI;
                let a1 = std::f32::consts::PI + ((i + 1) as f32 / segs as f32) * std::f32::consts::PI;
                let pt = |a: f32| {
                    let rx = a.cos() * ring_rx;
                    let ry = a.sin() * ring_ry;
                    Point::new(pc.x + rx * tilt.cos() - ry * tilt.sin(), pc.y + rx * tilt.sin() + ry * tilt.cos())
                };
                let t_col = lerp_color(self.theme.accent, self.theme.accent_soft, i as f32 / segs as f32);
                frame.stroke(&Path::line(pt(a0), pt(a1)), Stroke::default().with_color(Color { a: 0.34, ..t_col }).with_width(5.5));
            }

            frame.fill(&Path::circle(pc, pr), rgb(16, 18, 42));
            for s in 0..12 {
                let f = 1.0 - s as f32 / 12.0;
                let offset = Point::new(pc.x - pr * 0.24 * (1.0 - f), pc.y - pr * 0.22 * (1.0 - f));
                let col = lerp_color(self.theme.nebula_a, self.theme.accent_soft, (1.0 - f) * 0.85);
                frame.fill(&Path::circle(offset, pr * f), Color { a: 0.19, ..col });
            }
            for b in [-0.50f32, -0.18, 0.14, 0.44] {
                let y_off = b * pr;
                let half_w = (pr * pr - y_off * y_off).max(0.0).sqrt() * 0.94;
                let drift = ((self.t * 0.35 + b * 4.0).sin()) * 3.0;
                let col = if b < 0.0 { self.theme.accent_soft } else { self.theme.accent };
                frame.stroke(
                    &Path::line(Point::new(pc.x - half_w + drift * 0.3, pc.y + y_off - 2.0), Point::new(pc.x + half_w * 0.88 + drift * 0.3, pc.y + y_off + 2.0)),
                    Stroke::default().with_color(Color { a: 0.18, ..col }).with_width(3.4),
                );
            }
            frame.stroke(&Path::circle(pc, pr - 0.6), Stroke::default().with_color(Color { a: 0.24, ..self.theme.accent_soft }).with_width(1.2));

            for i in 0..segs {
                let a0 = (i as f32 / segs as f32) * std::f32::consts::PI;
                let a1 = ((i + 1) as f32 / segs as f32) * std::f32::consts::PI;
                let pt = |a: f32, scale: f32| {
                    let rx = a.cos() * ring_rx * scale;
                    let ry = a.sin() * ring_ry * scale;
                    Point::new(pc.x + rx * tilt.cos() - ry * tilt.sin(), pc.y + rx * tilt.sin() + ry * tilt.cos())
                };
                let f = i as f32 / segs as f32;
                let shimmer = (f * 6.0 - self.t * 0.9).sin() * 0.5 + 0.5;
                let outer_col = lerp_color(self.theme.accent, self.theme.accent_soft, f);
                let inner_col = lerp_color(self.theme.accent_soft, self.theme.error, shimmer * 0.65);
                frame.stroke(&Path::line(pt(a0, 1.0), pt(a1, 1.0)), Stroke::default().with_color(Color { a: 0.78, ..outer_col }).with_width(4.8));
                frame.stroke(&Path::line(pt(a0, 0.84), pt(a1, 0.84)), Stroke::default().with_color(Color { a: 0.45, ..inner_col }).with_width(2.0));
            }

            let ang = self.t * 0.65;
            let moon = Point::new(pc.x + ang.cos() * 82.0, pc.y + ang.sin() * 26.0);
            frame.fill(&Path::circle(moon, 9.0), Color { a: 0.14, ..self.theme.warning });
            frame.fill(&Path::circle(moon, 4.4), self.theme.warning);
            frame.fill(&Path::circle(Point::new(moon.x - 1.3, moon.y - 1.3), 1.8), Color { a: 0.85, ..Color::WHITE });
        }

        if self.dim_for_reading {
            frame.fill_rectangle(Point::ORIGIN, bounds.size(), Color { a: 0.58, ..self.theme.bg_void });
        }

        vec![frame.into_geometry()]
    }
}

pub struct DiamondGlyph {
    pub color: Color,
}

impl<M> Program<M> for DiamondGlyph {
    type State = ();

    fn draw(&self, _s: &(), renderer: &iced::Renderer, _t: &Theme, bounds: Rectangle, _c: mouse::Cursor) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let cx = bounds.width * 0.5;
        let cy = bounds.height * 0.5;
        let r = cx.min(cy) * 0.88;
        let p = Path::new(|b| {
            b.move_to(Point::new(cx, cy - r));
            b.line_to(Point::new(cx + r, cy));
            b.line_to(Point::new(cx, cy + r));
            b.line_to(Point::new(cx - r, cy));
            b.close();
        });
        frame.fill(&p, self.color);
        vec![frame.into_geometry()]
    }
}

pub struct CosmicDivider {
    pub t: f32,
    pub theme: GTheme,
}

impl<M> Program<M> for CosmicDivider {
    type State = ();

    fn draw(&self, _s: &(), renderer: &iced::Renderer, _t: &Theme, bounds: Rectangle, _c: mouse::Cursor) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        frame.fill_rectangle(Point::ORIGIN, bounds.size(), Color { a: 0.4, ..self.theme.muted });
        let seg_w = (bounds.width * 0.24).max(90.0);
        let pos = (self.t * 160.0) % (bounds.width + seg_w) - seg_w;
        let slices = 24;
        for i in 0..slices {
            let f = i as f32 / slices as f32;
            let mut c = nebula_color(f * 0.9 + self.t * 0.15, self.theme);
            c.a = (1.0 - (f - 0.5).abs() * 2.0).max(0.0);
            frame.fill_rectangle(Point::new(pos + f * seg_w, 0.0), Size::new(seg_w / slices as f32 + 1.0, bounds.height), c);
        }
        vec![frame.into_geometry()]
    }
}

pub struct BannerCanvas {
    pub t: f32,
    pub cam_x: f32,
    pub cam_y: f32,
    pub theme: GTheme,
}

impl<M> Program<M> for BannerCanvas {
    type State = ();

    fn draw(&self, _s: &(), renderer: &iced::Renderer, _t: &Theme, bounds: Rectangle, _c: mouse::Cursor) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let glyphs = [GLYPH_G, GLYPH_DASH, GLYPH_C, GLYPH_O, GLYPH_D, GLYPH_E];
        let px = 9.0;
        let gap = 1.0;
        let gw = 7.0 * px + 6.0 * gap;
        let lg = 13.0;
        let total_w = glyphs.len() as f32 * gw + (glyphs.len() - 1) as f32 * lg;
        let x0 = (bounds.width - total_w) * 0.5;
        let y0 = 10.0;
        let glint_x = (self.t * 210.0) % (total_w + 260.0) - 90.0;

        let depth = 7;
        let dx = 1.25 - self.cam_x * 0.55;
        let dy = 1.35 - self.cam_y * 0.45;
        for d in (1..=depth).rev() {
            let f = d as f32 / depth as f32;
            for (gi, g) in glyphs.iter().enumerate() {
                let gx = x0 + gi as f32 * (gw + lg);
                for (r, bits) in g.iter().enumerate() {
                    for (c, ch) in bits.chars().enumerate() {
                        if ch != '1' {
                            continue;
                        }
                        let bx = gx + c as f32 * (px + gap);
                        let by = y0 + r as f32 * (px + gap);
                        let face = nebula_color((bx - x0) / total_w * 0.85 + r as f32 * 0.04 + self.t * 0.14, self.theme);
                        frame.fill_rectangle(
                            Point::new(bx + d as f32 * dx, by + d as f32 * dy),
                            Size::new(px, px),
                            lerp_color(face, rgb(10, 8, 22), 0.45 + f * 0.48),
                        );
                    }
                }
            }
        }

        for (gi, g) in glyphs.iter().enumerate() {
            let gx = x0 + gi as f32 * (gw + lg);
            for (r, bits) in g.iter().enumerate() {
                for (c, ch) in bits.chars().enumerate() {
                    if ch != '1' {
                        continue;
                    }
                    let bx = gx + c as f32 * (px + gap);
                    let by = y0 + r as f32 * (px + gap);
                    let dist_glint = ((bx - x0) - glint_x + r as f32 * 8.0).abs();
                    let col = if dist_glint < 18.0 {
                        lerp_color(nebula_color((bx - x0) / total_w, self.theme), rgb(245, 248, 255), 1.0 - dist_glint / 18.0)
                    } else {
                        nebula_color((bx - x0) / total_w * 0.85 + r as f32 * 0.04 + self.t * 0.14, self.theme)
                    };
                    frame.fill_rectangle(Point::new(bx, by), Size::new(px, px), col);
                    frame.fill_rectangle(Point::new(bx, by), Size::new(px, 1.8), Color { a: 0.42, ..Color::WHITE });
                }
            }
        }
        vec![frame.into_geometry()]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavIcon {
    Code,
    Chat,
    Space,
    Settings,
    Folder,
    Plus,
}

pub struct NavIconCanvas {
    pub icon: NavIcon,
    pub color: Color,
    pub accent: Color,
}

impl<M> Program<M> for NavIconCanvas {
    type State = ();

    fn draw(&self, _s: &(), renderer: &iced::Renderer, _t: &Theme, bounds: Rectangle, _c: mouse::Cursor) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let w = bounds.width;
        let h = bounds.height;
        let st = Stroke::default().with_color(self.color).with_width(1.35);

        match self.icon {
            NavIcon::Code => {
                // Terminal frame with `>_`
                frame.stroke(&Path::rounded_rectangle(Point::new(1.5, 2.0), Size::new(w - 3.0, h - 4.0), 2.0.into()), st);
                let prompt = Path::new(|b| {
                    b.move_to(Point::new(4.2, 5.0));
                    b.line_to(Point::new(6.8, 7.0));
                    b.line_to(Point::new(4.2, 9.0));
                });
                frame.stroke(&prompt, Stroke::default().with_color(self.accent).with_width(1.4));
                frame.stroke(
                    &Path::line(Point::new(7.8, 9.0), Point::new(10.6, 9.0)),
                    Stroke::default().with_color(self.accent).with_width(1.4),
                );
            }
            NavIcon::Chat => {
                // Speech bubble + tiny tail
                let bubble = Path::new(|b| {
                    b.move_to(Point::new(2.0, 2.5));
                    b.line_to(Point::new(w - 2.0, 2.5));
                    b.line_to(Point::new(w - 2.0, h - 4.5));
                    b.line_to(Point::new(6.5, h - 4.5));
                    b.line_to(Point::new(3.5, h - 1.8));
                    b.line_to(Point::new(3.5, h - 4.5));
                    b.line_to(Point::new(2.0, h - 4.5));
                    b.close();
                });
                frame.stroke(&bubble, st);
                frame.stroke(
                    &Path::line(Point::new(4.5, 5.5), Point::new(w - 4.5, 5.5)),
                    Stroke::default().with_color(self.accent).with_width(1.2),
                );
                frame.stroke(
                    &Path::line(Point::new(4.5, 7.8), Point::new(w - 6.5, 7.8)),
                    Stroke::default().with_color(self.color).with_width(1.1),
                );
            }
            NavIcon::Space => {
                // 2x2 modular blocks, top-right offset & accented
                frame.stroke(&Path::rectangle(Point::new(1.8, 5.2), Size::new(4.4, 4.4)), st);
                frame.stroke(&Path::rectangle(Point::new(1.8, 10.6), Size::new(4.4, 2.2)), st);
                frame.stroke(&Path::rectangle(Point::new(7.4, 7.4), Size::new(4.6, 5.2)), st);
                frame.fill_rectangle(Point::new(8.2, 1.4), Size::new(4.6, 4.6), self.accent);
            }
            NavIcon::Settings => {
                // Clean 3-track slider icon
                let rows = [(3.5f32, 5.2f32), (7.0, 9.6), (10.5, 6.2)];
                for (ry, knob_x) in rows {
                    frame.stroke(&Path::line(Point::new(1.8, ry), Point::new(w - 1.8, ry)), st);
                    frame.fill(&Path::circle(Point::new(knob_x, ry), 2.0), self.accent);
                }
            }
            NavIcon::Folder => {
                let p = Path::new(|b| {
                    b.move_to(Point::new(1.5, 3.0));
                    b.line_to(Point::new(5.5, 3.0));
                    b.line_to(Point::new(7.0, 4.6));
                    b.line_to(Point::new(w - 1.5, 4.6));
                    b.line_to(Point::new(w - 1.5, h - 2.2));
                    b.line_to(Point::new(1.5, h - 2.2));
                    b.close();
                });
                frame.stroke(&p, st);
            }
            NavIcon::Plus => {
                let cx = w * 0.5;
                let cy = h * 0.5;
                let ps = Stroke::default().with_color(self.color).with_width(1.9);
                frame.stroke(&Path::line(Point::new(cx, 2.5), Point::new(cx, h - 2.5)), ps);
                frame.stroke(&Path::line(Point::new(2.5, cy), Point::new(w - 2.5, cy)), ps);
            }
        }
        vec![frame.into_geometry()]
    }
}

pub struct SplashCanvas {
    pub t: f32,
    pub duration: f32,
    pub theme: GTheme,
}

impl<M> Program<M> for SplashCanvas {
    type State = ();

    fn draw(&self, _s: &(), renderer: &iced::Renderer, _t: &Theme, bounds: Rectangle, _c: mouse::Cursor) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let p = (self.t / self.duration).clamp(0.0, 1.0);
        let fade = if p > 0.72 { 1.0 - (p - 0.72) / 0.28 } else { 1.0 };
        let alpha = fade.clamp(0.0, 1.0);

        // Deep cosmic backdrop
        frame.fill_rectangle(Point::ORIGIN, bounds.size(), Color { a: alpha, ..self.theme.bg_void });

        let cx = bounds.width * 0.5;
        let cy = bounds.height * 0.46;
        let max_dim = bounds.width.max(bounds.height);

        // Breathing radial nebula glow
        for step in 0..18 {
            let f = 1.0 - step as f32 / 18.0;
            let mut c = lerp_color(self.theme.nebula_a, self.theme.nebula_b, f * 0.65);
            c.a = alpha * 0.032;
            frame.fill(&Path::circle(Point::new(cx, cy), max_dim * 0.42 * f), c);
        }

        // Hyperspace warp star streaks radiating from center
        let mut seed: u32 = 0xB007_574F;
        let mut rand = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed as f32) / (u32::MAX as f32)
        };
        for i in 0..84 {
            let ang = rand() * TAU;
            let base_r = rand();
            let travel = (base_r + self.t * (0.45 + (i % 5) as f32 * 0.11)).rem_euclid(1.0);
            let r0 = travel * travel * max_dim * 0.62;
            let streak = (10.0 + travel * 68.0) * (0.6 + p * 0.9);
            let a_pt = Point::new(cx + ang.cos() * r0, cy + ang.sin() * r0);
            let b_pt = Point::new(cx + ang.cos() * (r0 + streak), cy + ang.sin() * (r0 + streak));
            let col = if i % 3 == 0 {
                self.theme.accent_soft
            } else if i % 3 == 1 {
                self.theme.accent
            } else {
                Color::WHITE
            };
            let sc = Color { a: alpha * travel * 0.62, ..col };
            frame.stroke(&Path::line(a_pt, b_pt), Stroke::default().with_color(sc).with_width(1.0 + travel * 1.4));
        }

        // Two rotating orbital rings
        let ring_r = 148.0 + (1.0 - (1.0 - p).powi(3)) * 28.0;
        let rot = self.t * 1.4;
        for (rad, dir, col, w) in [
            (ring_r, 1.0f32, self.theme.accent, 1.6f32),
            (ring_r * 1.24, -0.75, self.theme.accent_soft, 1.1),
        ] {
            let segs = 28;
            for i in 0..segs {
                if (i / 4) % 2 == 1 {
                    continue;
                }
                let a0 = rot * dir + (i as f32 / segs as f32) * TAU;
                let a1 = rot * dir + ((i + 1) as f32 / segs as f32) * TAU;
                let p0 = Point::new(cx + a0.cos() * rad, cy + a0.sin() * (rad * 0.32));
                let p1 = Point::new(cx + a1.cos() * rad, cy + a1.sin() * (rad * 0.32));
                frame.stroke(&Path::line(p0, p1), Stroke::default().with_color(Color { a: alpha * 0.42, ..col }).with_width(w));
            }
        }

        // 3D extruded `G-HUB` wordmark blocks
        let glyph_h: &[&str] = &["1100011", "1100011", "1100011", "1111111", "1100011", "1100011", "1100011"];
        let glyph_u: &[&str] = &["1100011", "1100011", "1100011", "1100011", "1100011", "1100011", "0111110"];
        let glyph_b: &[&str] = &["1111110", "1100011", "1100011", "1111110", "1100011", "1100011", "1111110"];
        let glyphs = [GLYPH_G, GLYPH_DASH, glyph_h, glyph_u, glyph_b];
        let ease = 1.0 - (1.0 - (p * 1.45).min(1.0)).powi(3);
        let px = 8.4 + ease * 1.8;
        let gap = 1.1;
        let gw = 7.0 * px + 6.0 * gap;
        let lg = 12.0;
        let total_w = glyphs.len() as f32 * gw + (glyphs.len() - 1) as f32 * lg;
        let x0 = cx - total_w * 0.5;
        let y0 = cy - (7.0 * px + 6.0 * gap) * 0.5 - 6.0;
        let glint_x = (self.t * 360.0) % (total_w + 200.0) - 80.0;

        for d in (1..=6).rev() {
            let f = d as f32 / 6.0;
            for (gi, g) in glyphs.iter().enumerate() {
                let gx = x0 + gi as f32 * (gw + lg);
                for (r, bits) in g.iter().enumerate() {
                    for (c, ch) in bits.chars().enumerate() {
                        if ch != '1' {
                            continue;
                        }
                        let bx = gx + c as f32 * (px + gap);
                        let by = y0 + r as f32 * (px + gap);
                        let face = nebula_color((bx - x0) / total_w * 0.85 + self.t * 0.25, self.theme);
                        let col = lerp_color(face, rgb(8, 6, 20), 0.45 + f * 0.45);
                        frame.fill_rectangle(Point::new(bx + d as f32 * 1.25, by + d as f32 * 1.25), Size::new(px, px), Color { a: alpha * ease, ..col });
                    }
                }
            }
        }
        for (gi, g) in glyphs.iter().enumerate() {
            let gx = x0 + gi as f32 * (gw + lg);
            for (r, bits) in g.iter().enumerate() {
                for (c, ch) in bits.chars().enumerate() {
                    if ch != '1' {
                        continue;
                    }
                    let bx = gx + c as f32 * (px + gap);
                    let by = y0 + r as f32 * (px + gap);
                    let dist = ((bx - x0) - glint_x + r as f32 * 6.0).abs();
                    let base = nebula_color((bx - x0) / total_w * 0.85 + self.t * 0.25, self.theme);
                    let col = if dist < 24.0 {
                        lerp_color(base, Color::WHITE, 1.0 - dist / 24.0)
                    } else {
                        base
                    };
                    frame.fill_rectangle(Point::new(bx, by), Size::new(px, px), Color { a: alpha * ease, ..col });
                }
            }
        }

        // Bottom sleek cosmic progress bar
        let bar_w = 240.0;
        let bar_h = 3.0;
        let bar_x = cx - bar_w * 0.5;
        let bar_y = cy + 92.0;
        frame.fill_rectangle(Point::new(bar_x, bar_y), Size::new(bar_w, bar_h), Color { a: alpha * 0.28, ..self.theme.muted });
        let fill_w = bar_w * (p * 1.18).min(1.0);
        let slices = 16;
        for i in 0..slices {
            let sf = i as f32 / slices as f32;
            let sw = fill_w / slices as f32 + 0.8;
            let col = lerp_color(self.theme.accent, self.theme.accent_soft, sf);
            frame.fill_rectangle(Point::new(bar_x + sf * fill_w, bar_y), Size::new(sw, bar_h), Color { a: alpha, ..col });
        }

        vec![frame.into_geometry()]
    }
}
