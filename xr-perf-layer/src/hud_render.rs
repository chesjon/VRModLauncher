//! Pure-Rust anti-aliased premultiplied RGBA8 software rasterizer for the VR Launcher OpenXR Performance HUD.
//!
//! Layout (`800 x 480` logical -> `1200 x 720` 1.5x supersampled Full Dashboard /
//! `1200 x 108` Compact Bar):
//! - Left column: Anti-aliased circular FPS ring gauge vs target Hz + 2x2 percentile mini-cards (AVG, P95, P99, P99.9)
//! - Right column: GPU FRAMETIME & CPU FRAMETIME gradient-filled line graphs with budget line & spike bars
//! - Bottom strip: 5-column hardware bar (GPU TEMP, GPU LOAD, VRAM, CPU LOAD, CPUS LOAD) with progress meters
//!
//! Uses `fontdue` with Windows system fonts (`Segoe UI` / `Consolas`) cached per glyph for crisp VR legibility.

use crate::ipc::{GraphicsApiKind, HudDisplayMode};
use crate::metrics::{TelemetrySnapshot, GRAPH_SAMPLES};
use fontdue::{Font, FontSettings, Metrics};
use std::collections::HashMap;

const LOGICAL_WIDTH: f32 = 800.0;
const LOGICAL_HEIGHT: f32 = 480.0;
const LOGICAL_COMPACT_HEIGHT: f32 = 72.0;
const LOGICAL_FPS_WIDTH: f32 = 120.0;
const LOGICAL_FPS_HEIGHT: f32 = 60.0;
const HUD_SCALE: f32 = 1.5;

pub const HUD_WIDTH: u32 = 1200; // 800 * 1.5
pub const HUD_HEIGHT: u32 = 720; // 480 * 1.5
pub const HUD_COMPACT_HEIGHT: u32 = 108; // 72 * 1.5
pub const HUD_FPS_WIDTH: u32 = 180; // 120 * 1.5
pub const HUD_FPS_HEIGHT: u32 = 90; // 60 * 1.5

pub fn hud_dimensions_for_mode(mode: HudDisplayMode) -> (u32, u32) {
    match mode {
        HudDisplayMode::Full => (HUD_WIDTH, HUD_HEIGHT),
        HudDisplayMode::Compact => (HUD_WIDTH, HUD_COMPACT_HEIGHT),
        HudDisplayMode::FpsOnly => (HUD_FPS_WIDTH, HUD_FPS_HEIGHT),
    }
}

#[derive(Clone, Copy)]
struct Rgba(u8, u8, u8, u8);

const COL_WHITE: Rgba = Rgba(242, 246, 252, 255);
const COL_LABEL: Rgba = Rgba(158, 170, 188, 255);
const COL_MUTED: Rgba = Rgba(112, 124, 142, 255);
const COL_GREEN: Rgba = Rgba(106, 214, 152, 255);
const COL_CYAN: Rgba = Rgba(102, 212, 236, 255);
const COL_INDIGO: Rgba = Rgba(136, 142, 246, 255);
const COL_AMBER: Rgba = Rgba(242, 196, 72, 255);
const COL_RED: Rgba = Rgba(236, 110, 102, 255);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum FontSlot {
    UiRegular,
    UiBold,
    MonoBold,
}

struct FontBank {
    ui_regular: Option<Font>,
    ui_bold: Option<Font>,
    mono_bold: Option<Font>,
    cache: HashMap<(FontSlot, char, u16), (Metrics, Vec<u8>)>,
}

impl FontBank {
    fn load() -> Self {
        let load_font = |paths: &[&str]| -> Option<Font> {
            for p in paths {
                if let Ok(bytes) = std::fs::read(p) {
                    if let Ok(f) = Font::from_bytes(bytes, FontSettings::default()) {
                        return Some(f);
                    }
                }
            }
            None
        };

        let ui_regular = load_font(&[
            r"C:\Windows\Fonts\seguisb.ttf",
            r"C:\Windows\Fonts\segoeui.ttf",
            r"C:\Windows\Fonts\arial.ttf",
        ]);
        let ui_bold = load_font(&[
            r"C:\Windows\Fonts\segoeuib.ttf",
            r"C:\Windows\Fonts\arialbd.ttf",
        ]);
        let mono_bold = load_font(&[
            r"C:\Windows\Fonts\consolab.ttf",
            r"C:\Windows\Fonts\segoeuib.ttf",
            r"C:\Windows\Fonts\consola.ttf",
        ]);

        Self {
            ui_regular,
            ui_bold,
            mono_bold,
            cache: HashMap::with_capacity(256),
        }
    }

    fn font(&self, slot: FontSlot) -> Option<&Font> {
        match slot {
            FontSlot::UiRegular => self.ui_regular.as_ref().or(self.ui_bold.as_ref()),
            FontSlot::UiBold => self.ui_bold.as_ref().or(self.ui_regular.as_ref()),
            FontSlot::MonoBold => self.mono_bold.as_ref().or(self.ui_bold.as_ref()),
        }
    }

    fn get_glyph(&mut self, slot: FontSlot, ch: char, px: f32) -> Option<(&Metrics, &[u8])> {
        let key = (slot, ch, (px * 2.0).round() as u16);
        if !self.cache.contains_key(&key) {
            let font = self.font(slot)?;
            let (m, bmp) = font.rasterize(ch, px);
            self.cache.insert(key, (m, bmp));
        }
        self.cache.get(&key).map(|(m, b)| (m, b.as_slice()))
    }

    fn measure_width(&mut self, slot: FontSlot, text: &str, px: f32, tracking: f32) -> f32 {
        let px_scaled = px * HUD_SCALE;
        let tracking_scaled = tracking * HUD_SCALE;
        let mut w = 0.0f32;
        let count = text.chars().count();
        for (i, ch) in text.chars().enumerate() {
            if let Some((m, _)) = self.get_glyph(slot, ch, px_scaled) {
                w += m.advance_width;
                if i + 1 < count {
                    w += tracking_scaled;
                }
            } else {
                w += px_scaled * 0.55;
            }
        }
        w / HUD_SCALE
    }
}

pub struct HudCanvas {
    pub pixels: Vec<u8>, // RGBA8, length = HUD_WIDTH * HUD_HEIGHT * 4
    backdrop: Vec<u8>,
    backdrop_key: Option<(HudDisplayMode, u8, GraphicsApiKind)>,
    fonts: FontBank,
}

impl HudCanvas {
    pub fn new() -> Self {
        let len = (HUD_WIDTH * HUD_HEIGHT * 4) as usize;
        Self {
            pixels: vec![0u8; len],
            backdrop: vec![0u8; len],
            backdrop_key: None,
            fonts: FontBank::load(),
        }
    }

    pub fn clear(&mut self) {
        self.pixels.fill(0);
    }

    /// Premultiplied Porter-Duff `SRC_OVER` blend of straight-alpha source `c` into
    /// premultiplied RGBA8 destination buffer `pixels` at physical coordinates `(x, y)`.
    #[inline]
    fn blend_pixel_buf(pixels: &mut [u8], x: i32, y: i32, c: Rgba) {
        if x < 0 || y < 0 || x >= HUD_WIDTH as i32 || y >= HUD_HEIGHT as i32 || c.3 == 0 {
            return;
        }
        let idx = ((y as u32 * HUD_WIDTH + x as u32) * 4) as usize;
        if c.3 == 255 {
            pixels[idx] = c.0;
            pixels[idx + 1] = c.1;
            pixels[idx + 2] = c.2;
            pixels[idx + 3] = 255;
            return;
        }
        let sa = c.3 as u32;
        let inv_sa = 255 - sa;
        pixels[idx] = ((c.0 as u32 * sa + pixels[idx] as u32 * inv_sa + 127) / 255).min(255) as u8;
        pixels[idx + 1] =
            ((c.1 as u32 * sa + pixels[idx + 1] as u32 * inv_sa + 127) / 255).min(255) as u8;
        pixels[idx + 2] =
            ((c.2 as u32 * sa + pixels[idx + 2] as u32 * inv_sa + 127) / 255).min(255) as u8;
        pixels[idx + 3] = (sa + (pixels[idx + 3] as u32 * inv_sa + 127) / 255).min(255) as u8;
    }

    #[inline]
    fn blend_pixel(&mut self, x: i32, y: i32, c: Rgba) {
        Self::blend_pixel_buf(&mut self.pixels, x, y, c);
    }

    #[inline]
    fn blend_cov(&mut self, x: i32, y: i32, c: Rgba, cov: f32) {
        let a = (c.3 as f32 * cov.clamp(0.0, 1.0)).round() as u8;
        if a > 0 {
            Self::blend_pixel_buf(&mut self.pixels, x, y, Rgba(c.0, c.1, c.2, a));
        }
    }

    fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, c: Rgba) {
        let px0 = (x * HUD_SCALE).round() as i32;
        let py0 = (y * HUD_SCALE).round() as i32;
        let pw = (w * HUD_SCALE).round().max(1.0) as i32;
        let ph = (h * HUD_SCALE).round().max(1.0) as i32;
        let x0 = px0.max(0);
        let y0 = py0.max(0);
        let x1 = (px0 + pw).min(HUD_WIDTH as i32);
        let y1 = (py0 + ph).min(HUD_HEIGHT as i32);
        for py in y0..y1 {
            for px in x0..x1 {
                self.blend_pixel(px, py, c);
            }
        }
    }

    /// Signed distance to a rounded rectangle centered at `(cx, cy)` with half-extents `(hx, hy)`.
    /// Fast path skips `sqrt()` for interior pixels (which are ~98% of every card).
    #[inline]
    fn sd_rounded_box(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
        let qx = (px - cx).abs() - (hx - r);
        let qy = (py - cy).abs() - (hy - r);
        if qx <= 0.0 && qy <= 0.0 {
            return qx.max(qy) - r;
        }
        let ox = qx.max(0.0);
        let oy = qy.max(0.0);
        (ox * ox + oy * oy).sqrt() - r
    }

    /// Anti-aliased rounded rectangle with optional border (logical coordinates).
    fn draw_rounded_card(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        r: f32,
        fill: Rgba,
        border: Option<(f32, Rgba)>,
    ) {
        let x = x * HUD_SCALE;
        let y = y * HUD_SCALE;
        let w = w * HUD_SCALE;
        let h = h * HUD_SCALE;
        let r = r * HUD_SCALE;
        let border = border.map(|(bw, bcol)| (bw * HUD_SCALE, bcol));

        let cx = x + w * 0.5;
        let cy = y + h * 0.5;
        let hx = w * 0.5;
        let hy = h * 0.5;
        let r = r.min(hx).min(hy);

        let x0 = (x.floor() as i32 - 1).max(0);
        let y0 = (y.floor() as i32 - 1).max(0);
        let x1 = ((x + w).ceil() as i32 + 1).min(HUD_WIDTH as i32);
        let y1 = ((y + h).ceil() as i32 + 1).min(HUD_HEIGHT as i32);

        for py in y0..y1 {
            for px in x0..x1 {
                let d = Self::sd_rounded_box(px as f32 + 0.5, py as f32 + 0.5, cx, cy, hx, hy, r);
                let fill_cov = (0.5 - d).clamp(0.0, 1.0);
                if fill_cov > 0.0 {
                    self.blend_cov(px, py, fill, fill_cov);
                }
                if let Some((bw, bcol)) = border {
                    // Border sits inside edge: d in [-bw, 0]
                    let outer = (0.5 - d).clamp(0.0, 1.0);
                    let inner = (0.5 - (d + bw)).clamp(0.0, 1.0);
                    let b_cov = (outer - inner).clamp(0.0, 1.0);
                    if b_cov > 0.0 {
                        self.blend_cov(px, py, bcol, b_cov);
                    }
                }
            }
        }
    }

    /// Anti-aliased filled circle (for status dots, logical coordinates).
    fn fill_circle(&mut self, cx: f32, cy: f32, r: f32, c: Rgba) {
        let cx = cx * HUD_SCALE;
        let cy = cy * HUD_SCALE;
        let r = r * HUD_SCALE;
        let x0 = ((cx - r - 1.0).floor() as i32).max(0);
        let y0 = ((cy - r - 1.0).floor() as i32).max(0);
        let x1 = ((cx + r + 1.0).ceil() as i32).min(HUD_WIDTH as i32);
        let y1 = ((cy + r + 1.0).ceil() as i32).min(HUD_HEIGHT as i32);
        for py in y0..y1 {
            for px in x0..x1 {
                let dx = px as f32 + 0.5 - cx;
                let dy = py as f32 + 0.5 - cy;
                let d = (dx * dx + dy * dy).sqrt() - r;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend_cov(px, py, c, cov);
                }
            }
        }
    }

    /// Anti-aliased circular progress ring gauge (clockwise from 12 o'clock, logical coordinates).
    fn draw_ring_gauge(
        &mut self,
        cx: f32,
        cy: f32,
        radius: f32,
        thickness: f32,
        progress: f32,
        track_col: Rgba,
        fill_col: Rgba,
    ) {
        let cx_px = cx * HUD_SCALE;
        let cy_px = cy * HUD_SCALE;
        let radius_px = radius * HUD_SCALE;
        let half_t_px = thickness * 0.5 * HUD_SCALE;
        let outer_r = radius_px + half_t_px;
        let inner_bound = (radius_px - half_t_px - 0.6).max(0.0);
        let outer_bound = outer_r + 0.6;
        let inner_bound_sq = inner_bound * inner_bound;
        let outer_bound_sq = outer_bound * outer_bound;
        let progress = progress.clamp(0.0, 1.0);
        let max_angle = progress * std::f32::consts::TAU;

        let x0 = ((cx_px - outer_r - 2.0).floor() as i32).max(0);
        let y0 = ((cy_px - outer_r - 2.0).floor() as i32).max(0);
        let x1 = ((cx_px + outer_r + 2.0).ceil() as i32).min(HUD_WIDTH as i32);
        let y1 = ((cy_px + outer_r + 2.0).ceil() as i32).min(HUD_HEIGHT as i32);

        for py in y0..y1 {
            let dy = py as f32 + 0.5 - cy_px;
            let dy2 = dy * dy;
            for px in x0..x1 {
                let dx = px as f32 + 0.5 - cx_px;
                let dist_sq = dx * dx + dy2;
                if dist_sq < inner_bound_sq || dist_sq > outer_bound_sq {
                    continue;
                }
                let dist = dist_sq.sqrt();
                let ring_d = (dist - radius_px).abs() - half_t_px;
                let ring_cov = (0.5 - ring_d).clamp(0.0, 1.0);
                if ring_cov <= 0.0 {
                    continue;
                }

                // Draw background track
                self.blend_cov(px, py, track_col, ring_cov);

                if progress >= 0.999 {
                    self.blend_cov(px, py, fill_col, ring_cov);
                } else if progress > 0.001 {
                    // Angle clockwise starting from 12 o'clock (0..TAU)
                    let mut angle = dx.atan2(-dy);
                    if angle < 0.0 {
                        angle += std::f32::consts::TAU;
                    }
                    if angle <= max_angle {
                        self.blend_cov(px, py, fill_col, ring_cov);
                    }
                }
            }
        }

        // Smooth rounded end-caps when partially filled (in logical coords -> fill_circle scales)
        if progress > 0.01 && progress < 0.995 {
            let half_t = thickness * 0.5;
            self.fill_circle(cx, cy - radius, half_t, fill_col);
            let ex = cx + max_angle.sin() * radius;
            let ey = cy - max_angle.cos() * radius;
            self.fill_circle(ex, ey, half_t, fill_col);
        }
    }

    /// Anti-aliased line segment (for frametime curve, logical coordinates).
    fn draw_aa_line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, thickness: f32, c: Rgba) {
        let x0 = x0 * HUD_SCALE;
        let y0 = y0 * HUD_SCALE;
        let x1 = x1 * HUD_SCALE;
        let y1 = y1 * HUD_SCALE;
        let half_t = thickness * 0.5 * HUD_SCALE;
        let min_x = (x0.min(x1) - half_t - 1.0).floor().max(0.0) as i32;
        let max_x = (x0.max(x1) + half_t + 1.0).ceil().min(HUD_WIDTH as f32) as i32;
        let min_y = (y0.min(y1) - half_t - 1.0).floor().max(0.0) as i32;
        let max_y = (y0.max(y1) + half_t + 1.0).ceil().min(HUD_HEIGHT as f32) as i32;

        let vx = x1 - x0;
        let vy = y1 - y0;
        let inv_len2 = 1.0 / (vx * vx + vy * vy).max(1e-6);
        let max_d = half_t + 0.5;
        let max_d2 = max_d * max_d;

        for py in min_y..max_y {
            let wy = py as f32 + 0.5 - y0;
            for px in min_x..max_x {
                let wx = px as f32 + 0.5 - x0;
                let t = ((wx * vx + wy * vy) * inv_len2).clamp(0.0, 1.0);
                let proj_x = x0 + t * vx;
                let proj_y = y0 + t * vy;
                let dx = px as f32 + 0.5 - proj_x;
                let dy = py as f32 + 0.5 - proj_y;
                let d2 = dx * dx + dy * dy;
                if d2 >= max_d2 {
                    continue;
                }
                let d = d2.sqrt() - half_t;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend_cov(px, py, c, cov);
                }
            }
        }
    }

    /// Draws anti-aliased text with baseline at `baseline_y` (logical coordinates, zero-alloc glyph lookup).
    fn draw_text(
        &mut self,
        slot: FontSlot,
        x: f32,
        baseline_y: f32,
        text: &str,
        px: f32,
        tracking: f32,
        color: Rgba,
    ) {
        let mut pen_x = x * HUD_SCALE;
        let baseline_px = baseline_y * HUD_SCALE;
        let px_scaled = px * HUD_SCALE;
        let tracking_scaled = tracking * HUD_SCALE;

        let fonts = &mut self.fonts;
        let pixels = &mut self.pixels;

        for ch in text.chars() {
            if let Some((m, bmp)) = fonts.get_glyph(slot, ch, px_scaled) {
                let gx = (pen_x + m.xmin as f32).round() as i32;
                let gy = (baseline_px - m.height as f32 - m.ymin as f32).round() as i32;
                let w = m.width;
                let h = m.height;
                let adv = m.advance_width;
                for row in 0..h {
                    let row_off = row * w;
                    for col in 0..w {
                        let cov = bmp[row_off + col];
                        if cov > 0 {
                            let a = ((cov as u32 * color.3 as u32 + 127) / 255) as u8;
                            Self::blend_pixel_buf(
                                pixels,
                                gx + col as i32,
                                gy + row as i32,
                                Rgba(color.0, color.1, color.2, a),
                            );
                        }
                    }
                }
                pen_x += adv + tracking_scaled;
            } else {
                pen_x += px_scaled * 0.55;
            }
        }
    }

    fn draw_text_centered(
        &mut self,
        slot: FontSlot,
        cx: f32,
        baseline_y: f32,
        text: &str,
        px: f32,
        tracking: f32,
        color: Rgba,
    ) {
        let w = self.fonts.measure_width(slot, text, px, tracking);
        self.draw_text(slot, cx - w * 0.5, baseline_y, text, px, tracking, color);
    }

    fn draw_text_right(
        &mut self,
        slot: FontSlot,
        right_x: f32,
        baseline_y: f32,
        text: &str,
        px: f32,
        tracking: f32,
        color: Rgba,
    ) {
        let w = self.fonts.measure_width(slot, text, px, tracking);
        self.draw_text(slot, right_x - w, baseline_y, text, px, tracking, color);
    }

    /// Draws a smooth gradient-filled line graph with Y-axis ticks, dashed budget line, and spike markers.
    #[allow(clippy::too_many_arguments)]
    fn draw_line_graph(
        &mut self,
        gx: f32,
        gy: f32,
        gw: f32,
        gh: f32,
        history: &[f32; GRAPH_SAMPLES],
        history_len: usize,
        budget_ms: f32,
        line_col: Rgba,
    ) {
        // Fixed Y-axis ceiling locked to ~2x display budget (rounded to a multiple of 3 ms
        // so all 3 tick intervals are exact integers and the budget line stays at a constant
        // visual height regardless of transient spikes).
        // e.g. 120Hz -> 18ms (0/6/12/18), 90Hz -> 24ms (0/8/16/24), 72Hz -> 30ms (0/10/20/30).
        let max_ms = ((budget_ms * 2.0 / 3.0).ceil() * 3.0).clamp(15.0, 36.0);
        let step_ms = max_ms / 3.0;

        // Horizontal gridlines & Y-axis labels (0, 6, 12, 18...)
        for tick in 0..=3 {
            let val = step_ms * tick as f32;
            let ty = gy + gh - (tick as f32 / 3.0) * gh;
            let lbl = format!("{:.0}", val);
            self.draw_text_right(FontSlot::MonoBold, gx - 10.0, ty + 4.0, &lbl, 12.0, 0.0, COL_MUTED);
            self.fill_rect(gx, ty, gw, 1.0, Rgba(255, 255, 255, 16));
        }

        // Amber dashed target budget line
        let budget_y = gy + gh - (budget_ms / max_ms).clamp(0.0, 1.0) * gh;
        let mut dash_x = gx;
        while dash_x < gx + gw {
            let dash_w = (gx + gw - dash_x).min(4.0);
            self.fill_rect(dash_x, budget_y, dash_w, 1.0, Rgba(210, 168, 64, 115));
            dash_x += 8.0;
        }

        if history_len < 2 {
            return;
        }

        // Compute logical screen points for all samples
        let mut pts: Vec<(f32, f32, f32)> = Vec::with_capacity(history_len);
        let start_slot = GRAPH_SAMPLES - history_len;
        for i in 0..history_len {
            let ms = history[i];
            let frac_x = (start_slot + i) as f32 / (GRAPH_SAMPLES - 1) as f32;
            let frac_y = (ms / max_ms).clamp(0.0, 1.0);
            let px = gx + frac_x * gw;
            let py = gy + gh - frac_y * gh;
            pts.push((px, py, ms));
        }

        // Soft vertical gradient fill under the curve (in physical pixel columns)
        let gx_px = gx * HUD_SCALE;
        let gx_end_px = (gx + gw) * HUD_SCALE;
        let base_y_px = ((gy + gh) * HUD_SCALE).round() as i32;
        for seg in pts.windows(2) {
            let x0 = seg[0].0 * HUD_SCALE;
            let y0 = seg[0].1 * HUD_SCALE;
            let x1 = seg[1].0 * HUD_SCALE;
            let y1 = seg[1].1 * HUD_SCALE;
            let ix0 = x0.round().max(gx_px) as i32;
            let ix1 = x1.round().min(gx_end_px) as i32;
            let span = (x1 - x0).max(1e-4);
            for px in ix0..ix1 {
                let t = ((px as f32 - x0) / span).clamp(0.0, 1.0);
                let curve_y = y0 + t * (y1 - y0);
                let top_y = curve_y.ceil() as i32;
                let col_h = (base_y_px - top_y).max(1) as f32;
                for py in top_y..base_y_px {
                    let v = 1.0 - ((py - top_y) as f32 / col_h);
                    // Subtle smooth fade from ~24% alpha at curve down to 2% at bottom
                    let alpha = ((v * v * 0.24 + 0.02) * 255.0).round() as u8;
                    self.blend_pixel(px, py, Rgba(line_col.0, line_col.1, line_col.2, alpha));
                }
            }
        }

        // Anti-aliased line curve
        for seg in pts.windows(2) {
            self.draw_aa_line(seg[0].0, seg[0].1, seg[1].0, seg[1].1, 2.1, line_col);
        }

        // Crisp vertical spike markers for frames exceeding display budget
        for &(px, py, ms) in &pts {
            if ms > budget_ms * 1.05 {
                let spike_col = if ms > budget_ms * 1.30 {
                    COL_RED
                } else {
                    COL_AMBER
                };
                self.fill_rect(px - 1.0, py, 2.5, (gy + gh - py).max(1.0), spike_col);
            }
        }
    }

    /// Pre-renders all static chrome (outer panel, cards, borders, dividers, static labels,
    /// ring track, and progress bar tracks) into `self.backdrop` once per mode/opacity change.
    fn rebuild_backdrop(&mut self, api: GraphicsApiKind, mode: HudDisplayMode, bg_alpha: u8) {
        let outer_bg = Rgba(12, 14, 19, bg_alpha);
        let card_bg = Rgba(17, 20, 27, bg_alpha);
        let inner_card_bg = Rgba(21, 25, 34, bg_alpha);
        let border_outer = Rgba(52, 60, 74, (bg_alpha as u32 * 185 / 255) as u8);
        let border_card = Rgba(44, 52, 66, (bg_alpha as u32 * 175 / 255) as u8);
        let divider_col = Rgba(46, 54, 68, (bg_alpha as u32 * 165 / 255) as u8);

        let api_label = match api {
            GraphicsApiKind::D3D11 => "DX11",
            GraphicsApiKind::D3D12 => "DX12",
            GraphicsApiKind::Unknown => "OXR",
        };

        if mode == HudDisplayMode::FpsOnly {
            // Bare transparent backdrop (no card, no border, no "FPS" label)
            let row_bytes = (HUD_FPS_WIDTH * 4) as usize;
            let stride = (HUD_WIDTH * 4) as usize;
            for py in 0..HUD_FPS_HEIGHT as usize {
                let start = py * stride;
                self.pixels[start..start + row_bytes].fill(0);
                self.backdrop[start..start + row_bytes].fill(0);
            }
            return;
        }

        self.clear();

        if mode == HudDisplayMode::Compact {
            self.draw_rounded_card(
                6.0,
                4.0,
                LOGICAL_WIDTH - 12.0,
                62.0,
                14.0,
                outer_bg,
                Some((1.5, border_outer)),
            );
            self.draw_text(FontSlot::UiRegular, 92.0, 42.0, "FPS", 13.0, 1.0, COL_LABEL);
            self.fill_rect(144.0, 18.0, 1.0, 34.0, divider_col);
            self.draw_text(FontSlot::UiRegular, 162.0, 42.0, "GPU", 13.0, 0.8, COL_LABEL);
            self.fill_rect(306.0, 18.0, 1.0, 34.0, divider_col);
            self.draw_text(FontSlot::UiRegular, 324.0, 42.0, "CPU", 13.0, 0.8, COL_LABEL);
            self.fill_rect(468.0, 18.0, 1.0, 34.0, divider_col);
            self.draw_text(FontSlot::UiRegular, 486.0, 42.0, "VRAM", 13.0, 0.8, COL_LABEL);
            self.fill_rect(612.0, 18.0, 1.0, 34.0, divider_col);
            self.draw_rounded_card(
                712.0,
                19.0,
                68.0,
                32.0,
                8.0,
                inner_card_bg,
                Some((1.0, border_card)),
            );
            self.draw_text_centered(FontSlot::MonoBold, 746.0, 40.0, api_label, 14.0, 0.6, COL_CYAN);
            self.backdrop.copy_from_slice(&self.pixels);
            return;
        }

        // Full Dashboard Static Chrome
        self.draw_rounded_card(
            4.0,
            4.0,
            LOGICAL_WIDTH - 8.0,
            LOGICAL_HEIGHT - 8.0,
            18.0,
            outer_bg,
            Some((1.5, border_outer)),
        );

        let left_x = 20.0;
        let left_y = 20.0;
        let left_w = 224.0;
        let left_h = 340.0;
        self.draw_rounded_card(
            left_x,
            left_y,
            left_w,
            left_h,
            14.0,
            card_bg,
            Some((1.0, border_card)),
        );

        let ring_cx = left_x + left_w * 0.5;
        let ring_cy = left_y + 92.0;
        self.draw_text_centered(
            FontSlot::UiRegular,
            ring_cx,
            ring_cy - 26.0,
            "FPS",
            13.0,
            1.8,
            COL_LABEL,
        );

        // 2x2 Percentile Mini-Card frames & static labels/dots
        let mini_w = 92.0;
        let mini_h = 62.0;
        let mini_gap = 10.0;
        let mini_x0 = left_x + 15.0;
        let mini_y0 = left_y + 190.0;
        let mini_meta = [
            ("AVG", COL_GREEN),
            ("P95", COL_CYAN),
            ("P99", COL_AMBER),
            ("P99.9", COL_RED),
        ];
        for (i, (lbl, dot_col)) in mini_meta.iter().enumerate() {
            let mx = mini_x0 + (i % 2) as f32 * (mini_w + mini_gap);
            let my = mini_y0 + (i / 2) as f32 * (mini_h + mini_gap);
            self.draw_rounded_card(
                mx,
                my,
                mini_w,
                mini_h,
                9.0,
                inner_card_bg,
                Some((1.0, border_card)),
            );
            self.draw_text(FontSlot::UiRegular, mx + 12.0, my + 22.0, lbl, 12.0, 0.8, COL_LABEL);
            self.fill_circle(mx + mini_w - 13.0, my + 17.0, 3.5, *dot_col);
        }

        // Right Column Static Cards (GPU & CPU)
        let right_x = 260.0;
        let right_w = 520.0;
        let graph_card_h = 162.0;

        let gpu_y = 20.0;
        self.draw_rounded_card(
            right_x,
            gpu_y,
            right_w,
            graph_card_h,
            14.0,
            card_bg,
            Some((1.0, border_card)),
        );
        self.fill_circle(right_x + 22.0, gpu_y + 24.0, 4.5, COL_CYAN);
        self.draw_text(
            FontSlot::UiBold,
            right_x + 36.0,
            gpu_y + 29.0,
            "GPU FRAMETIME",
            13.5,
            1.2,
            COL_LABEL,
        );
        self.draw_text_right(
            FontSlot::UiRegular,
            right_x + right_w - 18.0,
            gpu_y + 29.0,
            "ms",
            13.5,
            0.0,
            COL_MUTED,
        );

        let cpu_y = 198.0;
        self.draw_rounded_card(
            right_x,
            cpu_y,
            right_w,
            graph_card_h,
            14.0,
            card_bg,
            Some((1.0, border_card)),
        );
        self.fill_circle(right_x + 22.0, cpu_y + 24.0, 4.5, COL_INDIGO);
        self.draw_text(
            FontSlot::UiBold,
            right_x + 36.0,
            cpu_y + 29.0,
            "CPU FRAMETIME",
            13.5,
            1.2,
            COL_LABEL,
        );

        let pill_h = 26.0;
        let pill_y = cpu_y + 11.0;
        let app_pill_w = 104.0;
        let rnd_pill_w = 104.0;
        let app_pill_x = right_x + right_w - 16.0 - app_pill_w;
        let rnd_pill_x = app_pill_x - 8.0 - rnd_pill_w;

        self.draw_rounded_card(
            rnd_pill_x,
            pill_y,
            rnd_pill_w,
            pill_h,
            6.0,
            inner_card_bg,
            Some((1.0, Rgba(68, 76, 108, 170))),
        );
        self.draw_text(
            FontSlot::UiRegular,
            rnd_pill_x + 9.0,
            pill_y + 17.5,
            "RND",
            11.0,
            0.6,
            COL_MUTED,
        );
        self.draw_rounded_card(
            app_pill_x,
            pill_y,
            app_pill_w,
            pill_h,
            6.0,
            inner_card_bg,
            Some((1.0, Rgba(68, 76, 108, 170))),
        );
        self.draw_text(
            FontSlot::UiRegular,
            app_pill_x + 9.0,
            pill_y + 17.5,
            "APP",
            11.0,
            0.6,
            COL_MUTED,
        );

        // Bottom 5-Column Unified Card Static Chrome
        let bot_x = 20.0;
        let bot_y = 376.0;
        let bot_w = 760.0;
        let bot_h = 84.0;
        self.draw_rounded_card(
            bot_x,
            bot_y,
            bot_w,
            bot_h,
            14.0,
            card_bg,
            Some((1.0, border_card)),
        );

        let cell_labels = ["GPU TEMP", "GPU LOAD", "VRAM", "CPU LOAD", "CPUS LOAD"];
        let cell_w = bot_w / 5.0;
        for (i, label) in cell_labels.iter().enumerate() {
            let cx = bot_x + i as f32 * cell_w;
            if i > 0 {
                self.fill_rect(cx, bot_y + 12.0, 1.0, bot_h - 24.0, divider_col);
            }
            self.draw_text(
                FontSlot::UiRegular,
                cx + 16.0,
                bot_y + 25.0,
                label,
                11.5,
                0.9,
                COL_LABEL,
            );
            // Static progress bar track
            self.draw_rounded_card(
                cx + 16.0,
                bot_y + 68.0,
                cell_w - 32.0,
                5.0,
                2.5,
                Rgba(36, 42, 54, bg_alpha),
                None,
            );
        }

        self.backdrop.copy_from_slice(&self.pixels);
    }

    pub fn render(
        &mut self,
        snap: &TelemetrySnapshot,
        api: GraphicsApiKind,
        mode: HudDisplayMode,
        opacity: f32,
    ) {
        let bg_alpha = (opacity.clamp(0.2, 1.0) * 242.0).round() as u8;
        let key = (mode, bg_alpha, api);
        if self.backdrop_key != Some(key) {
            self.rebuild_backdrop(api, mode, bg_alpha);
            self.backdrop_key = Some(key);
        }

        // Fast memcpy of static backdrop (only copy the active region for the current mode)
        match mode {
            HudDisplayMode::FpsOnly => {
                // Clear only the tiny 180x90 transparent region
                let row_bytes = (HUD_FPS_WIDTH * 4) as usize;
                let stride = (HUD_WIDTH * 4) as usize;
                for py in 0..HUD_FPS_HEIGHT as usize {
                    let start = py * stride;
                    self.pixels[start..start + row_bytes].fill(0);
                }
                let fps_ratio = if snap.display_hz > 1.0 {
                    snap.fps / snap.display_hz
                } else {
                    1.0
                };
                // Green when hitting target framerate, red when below
                let fps_col = if fps_ratio >= 0.94 {
                    Rgba(88, 232, 136, 255)
                } else {
                    Rgba(242, 88, 82, 255)
                };
                let fps_str = format!("{:.0}", snap.fps.round());
                // Subtle drop shadow for legibility against bright backgrounds (no box/backdrop)
                self.draw_text_centered(
                    FontSlot::MonoBold,
                    LOGICAL_FPS_WIDTH * 0.5 + 1.5,
                    46.5,
                    &fps_str,
                    44.0,
                    0.0,
                    Rgba(0, 0, 0, 190),
                );
                self.draw_text_centered(
                    FontSlot::MonoBold,
                    LOGICAL_FPS_WIDTH * 0.5,
                    45.0,
                    &fps_str,
                    44.0,
                    0.0,
                    fps_col,
                );
                return;
            }
            HudDisplayMode::Compact => {
                let compact_bytes = (HUD_WIDTH * HUD_COMPACT_HEIGHT * 4) as usize;
                self.pixels[..compact_bytes].copy_from_slice(&self.backdrop[..compact_bytes]);
            }
            HudDisplayMode::Full => {
                self.pixels.copy_from_slice(&self.backdrop);
            }
        }

        let load_color = |pct: u32| -> Rgba {
            if pct >= 90 {
                COL_RED
            } else if pct >= 80 {
                COL_AMBER
            } else {
                COL_CYAN
            }
        };

        if mode == HudDisplayMode::Compact {
            let fps_ratio = if snap.display_hz > 1.0 {
                snap.fps / snap.display_hz
            } else {
                1.0
            };
            let fps_col = if fps_ratio >= 0.94 {
                COL_GREEN
            } else if fps_ratio >= 0.75 {
                COL_AMBER
            } else {
                COL_RED
            };

            self.fill_circle(28.0, 35.0, 5.0, fps_col);
            let fps_str = format!("{:.0}", snap.fps.round());
            self.draw_text(FontSlot::MonoBold, 42.0, 44.0, &fps_str, 26.0, 0.0, COL_WHITE);

            let gpu_str = format!("{:.1} ms", snap.gpu_ms);
            self.draw_text(FontSlot::MonoBold, 202.0, 43.0, &gpu_str, 18.0, 0.0, COL_CYAN);

            let cpu_str = format!("{:.1} ms", snap.cpu_app_ms);
            self.draw_text(FontSlot::MonoBold, 364.0, 43.0, &cpu_str, 18.0, 0.0, COL_INDIGO);

            let vram_str = match snap.hw.vram_pct {
                Some(v) => format!("{v}%"),
                None => "--".to_string(),
            };
            let vram_col = snap.hw.vram_pct.map(load_color).unwrap_or(COL_MUTED);
            self.draw_text(FontSlot::MonoBold, 540.0, 43.0, &vram_str, 18.0, 0.0, vram_col);

            let temp_str = match snap.hw.gpu_temp_c {
                Some(t) => format!("{t}°C"),
                None => "--".to_string(),
            };
            self.draw_text(FontSlot::MonoBold, 630.0, 43.0, &temp_str, 18.0, 0.0, COL_WHITE);
            return;
        }

        // --- DYNAMIC ELEMENTS: LEFT COLUMN ---
        let left_x = 20.0;
        let left_y = 20.0;
        let left_w = 224.0;
        let ring_cx = left_x + left_w * 0.5;
        let ring_cy = left_y + 92.0;
        let ring_r = 68.0;
        let fps_ratio = if snap.display_hz > 1.0 {
            (snap.fps / snap.display_hz).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let ring_col = if fps_ratio >= 0.94 {
            COL_GREEN
        } else if fps_ratio >= 0.75 {
            COL_AMBER
        } else {
            COL_RED
        };

        self.draw_ring_gauge(
            ring_cx,
            ring_cy,
            ring_r,
            7.5,
            fps_ratio,
            Rgba(36, 44, 56, bg_alpha),
            ring_col,
        );

        let fps_int = format!("{:.0}", snap.fps.round());
        self.draw_text_centered(
            FontSlot::MonoBold,
            ring_cx,
            ring_cy + 16.0,
            &fps_int,
            44.0,
            0.0,
            COL_WHITE,
        );
        let target_lbl = format!("{:.0} HZ TARGET", snap.display_hz.round());
        self.draw_text_centered(
            FontSlot::UiRegular,
            ring_cx,
            ring_cy + 36.0,
            &target_lbl,
            10.5,
            0.8,
            COL_MUTED,
        );

        // 2x2 Percentile values
        let mini_w = 92.0;
        let mini_h = 62.0;
        let mini_gap = 10.0;
        let mini_x0 = left_x + 15.0;
        let mini_y0 = left_y + 190.0;
        let mini_vals = [
            format!("{:.0}", snap.fps_avg.round()),
            format!("{:.0}", snap.fps_p95.round()),
            format!("{:.0}", snap.fps_p99.round()),
            format!("{:.0}", snap.fps_p999.round()),
        ];
        for (i, val) in mini_vals.iter().enumerate() {
            let mx = mini_x0 + (i % 2) as f32 * (mini_w + mini_gap);
            let my = mini_y0 + (i / 2) as f32 * (mini_h + mini_gap);
            self.draw_text(FontSlot::MonoBold, mx + 12.0, my + 50.0, val, 22.0, 0.0, COL_WHITE);
        }

        // --- DYNAMIC ELEMENTS: RIGHT COLUMN (GPU & CPU GRAPHS) ---
        let right_x = 260.0;
        let right_w = 520.0;
        let gpu_y = 20.0;

        let gpu_num = format!("{:.1}", snap.gpu_ms);
        self.draw_text_right(
            FontSlot::MonoBold,
            right_x + right_w - 42.0,
            gpu_y + 30.0,
            &gpu_num,
            20.0,
            0.0,
            COL_CYAN,
        );
        self.draw_line_graph(
            right_x + 48.0,
            gpu_y + 52.0,
            right_w - 68.0,
            92.0,
            &snap.gpu_history_ms,
            snap.history_len,
            snap.budget_ms,
            COL_CYAN,
        );

        let cpu_y = 198.0;
        let pill_y = cpu_y + 11.0;
        let app_pill_w = 104.0;
        let rnd_pill_w = 104.0;
        let app_pill_x = right_x + right_w - 16.0 - app_pill_w;
        let rnd_pill_x = app_pill_x - 8.0 - rnd_pill_w;

        let rnd_val = format!("{:.1} ms", snap.cpu_render_ms);
        self.draw_text_right(
            FontSlot::MonoBold,
            rnd_pill_x + rnd_pill_w - 9.0,
            pill_y + 18.0,
            &rnd_val,
            13.0,
            0.0,
            COL_WHITE,
        );
        let app_val = format!("{:.1} ms", snap.cpu_app_ms);
        self.draw_text_right(
            FontSlot::MonoBold,
            app_pill_x + app_pill_w - 9.0,
            pill_y + 18.0,
            &app_val,
            13.0,
            0.0,
            COL_INDIGO,
        );
        self.draw_line_graph(
            right_x + 48.0,
            cpu_y + 52.0,
            right_w - 68.0,
            92.0,
            &snap.cpu_history_ms,
            snap.history_len,
            snap.budget_ms,
            COL_INDIGO,
        );

        // --- DYNAMIC ELEMENTS: BOTTOM 5-COLUMN HARDWARE METERS ---
        let bot_x = 20.0;
        let bot_y = 376.0;
        let bot_w = 760.0;

        let gpu_temp_frac = snap
            .hw
            .gpu_temp_c
            .map(|t| (t as f32 / 100.0).clamp(0.0, 1.0))
            .unwrap_or(0.0);
        let gpu_temp_col = match snap.hw.gpu_temp_c {
            Some(t) if t >= 86 => COL_RED,
            Some(t) if t >= 78 => COL_AMBER,
            Some(_) => COL_GREEN,
            None => COL_MUTED,
        };
        let gpu_temp_num = snap
            .hw
            .gpu_temp_c
            .map(|t| t.to_string())
            .unwrap_or_else(|| "--".to_string());

        let gpu_load_frac = snap
            .hw
            .gpu_load_pct
            .map(|v| (v as f32 / 100.0).clamp(0.0, 1.0))
            .unwrap_or(0.0);
        let gpu_load_col = snap.hw.gpu_load_pct.map(load_color).unwrap_or(COL_MUTED);
        let gpu_load_num = snap
            .hw
            .gpu_load_pct
            .map(|v| v.to_string())
            .unwrap_or_else(|| "--".to_string());

        let vram_frac = snap
            .hw
            .vram_pct
            .map(|v| (v as f32 / 100.0).clamp(0.0, 1.0))
            .unwrap_or(0.0);
        let vram_col = snap.hw.vram_pct.map(load_color).unwrap_or(COL_MUTED);
        let vram_num = snap
            .hw
            .vram_pct
            .map(|v| v.to_string())
            .unwrap_or_else(|| "--".to_string());

        let cpu_frac = (snap.hw.cpu_load_pct as f32 / 100.0).clamp(0.0, 1.0);
        let cpu_col = if snap.hw.cpu_load_pct >= 90 {
            COL_RED
        } else if snap.hw.cpu_load_pct >= 80 {
            COL_AMBER
        } else {
            COL_INDIGO
        };

        let max_core_frac = (snap.hw.max_core_load_pct as f32 / 100.0).clamp(0.0, 1.0);
        let max_core_col = load_color(snap.hw.max_core_load_pct);

        let cells = [
            (gpu_temp_num, "°C", COL_WHITE, gpu_temp_col, gpu_temp_frac),
            (
                gpu_load_num,
                "%",
                if snap.hw.gpu_load_pct.unwrap_or(0) >= 90 {
                    COL_RED
                } else {
                    COL_WHITE
                },
                gpu_load_col,
                gpu_load_frac,
            ),
            (vram_num, "%", COL_WHITE, vram_col, vram_frac),
            (snap.hw.cpu_load_pct.to_string(), "%", COL_WHITE, cpu_col, cpu_frac),
            (
                snap.hw.max_core_load_pct.to_string(),
                "%",
                if snap.hw.max_core_load_pct >= 90 {
                    COL_RED
                } else {
                    COL_WHITE
                },
                max_core_col,
                max_core_frac,
            ),
        ];

        let cell_w = bot_w / 5.0;
        for (i, (num, unit, num_col, accent_col, frac)) in cells.iter().enumerate() {
            let cx = bot_x + i as f32 * cell_w;
            self.fill_circle(cx + cell_w - 16.0, bot_y + 21.0, 3.3, *accent_col);

            let num_w = self.fonts.measure_width(FontSlot::MonoBold, num, 23.0, 0.0);
            self.draw_text(FontSlot::MonoBold, cx + 16.0, bot_y + 56.0, num, 23.0, 0.0, *num_col);
            self.draw_text(
                FontSlot::UiRegular,
                cx + 16.0 + num_w + 3.0,
                bot_y + 55.0,
                unit,
                13.5,
                0.0,
                COL_MUTED,
            );

            let bar_w = cell_w - 32.0;
            let fill_w = (bar_w * *frac).max(if *frac > 0.01 { 5.0 } else { 0.0 });
            if fill_w > 0.0 {
                self.draw_rounded_card(cx + 16.0, bot_y + 68.0, fill_w, 5.0, 2.5, *accent_col, None);
            }
        }
    }

    /// Copies a logical rectangle from `self.backdrop` into `self.pixels` for fast dirty-rect updates.
    fn restore_backdrop_rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let x0 = ((x * HUD_SCALE).floor() as i32).clamp(0, HUD_WIDTH as i32) as usize;
        let y0 = ((y * HUD_SCALE).floor() as i32).clamp(0, HUD_HEIGHT as i32) as usize;
        let x1 = (((x + w) * HUD_SCALE).ceil() as i32).clamp(0, HUD_WIDTH as i32) as usize;
        let y1 = (((y + h) * HUD_SCALE).ceil() as i32).clamp(0, HUD_HEIGHT as i32) as usize;
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let row_bytes = (x1 - x0) * 4;
        let stride = (HUD_WIDTH as usize) * 4;
        for py in y0..y1 {
            let start = py * stride + x0 * 4;
            self.pixels[start..start + row_bytes]
                .copy_from_slice(&self.backdrop[start..start + row_bytes]);
        }
    }

    /// Fast-path redraw that updates ONLY the two frametime line graphs in Full Dashboard mode,
    /// leaving the static chrome, ring gauge, and latched numeric readouts untouched.
    /// Returns `false` if a full `render()` is required instead (e.g. backdrop not initialized).
    pub fn render_graphs_only(
        &mut self,
        snap: &TelemetrySnapshot,
        api: GraphicsApiKind,
        opacity: f32,
    ) -> bool {
        let bg_alpha = (opacity.clamp(0.2, 1.0) * 242.0).round() as u8;
        if self.backdrop_key != Some((HudDisplayMode::Full, bg_alpha, api)) {
            return false;
        }

        let right_x = 260.0;
        let right_w = 520.0;
        let gpu_y = 20.0;
        let cpu_y = 198.0;

        // Restore only the two graph plot + Y-axis label regions from the static backdrop
        self.restore_backdrop_rect(right_x + 12.0, gpu_y + 42.0, right_w - 24.0, 114.0);
        self.draw_line_graph(
            right_x + 48.0,
            gpu_y + 52.0,
            right_w - 68.0,
            92.0,
            &snap.gpu_history_ms,
            snap.history_len,
            snap.budget_ms,
            COL_CYAN,
        );

        self.restore_backdrop_rect(right_x + 12.0, cpu_y + 42.0, right_w - 24.0, 114.0);
        self.draw_line_graph(
            right_x + 48.0,
            cpu_y + 52.0,
            right_w - 68.0,
            92.0,
            &snap.cpu_history_ms,
            snap.history_len,
            snap.budget_ms,
            COL_INDIGO,
        );
        true
    }

    /// Draws an unmistakable in-headset visual border and status pill when VR Placement Edit Mode is active.
    pub fn draw_edit_mode_overlay(&mut self, mode: HudDisplayMode, grabbing: bool, edit_hand_name: &str) {
        let accent = if grabbing { COL_CYAN } else { COL_AMBER };
        let (w, h) = match mode {
            HudDisplayMode::Full => (LOGICAL_WIDTH, LOGICAL_HEIGHT),
            HudDisplayMode::Compact => (LOGICAL_WIDTH, LOGICAL_COMPACT_HEIGHT),
            HudDisplayMode::FpsOnly => (LOGICAL_FPS_WIDTH, LOGICAL_FPS_HEIGHT),
        };

        // Crisp 3.5px glowing frame around the HUD
        self.draw_rounded_card(
            2.0,
            2.0,
            w - 4.0,
            h - 4.0,
            14.0,
            Rgba(0, 0, 0, 0),
            Some((3.5, accent)),
        );

        if mode == HudDisplayMode::FpsOnly {
            let short_lbl = if grabbing { "GRAB" } else { "EDIT" };
            let pill_w = 56.0;
            let pill_h = 20.0;
            let pill_x = (w - pill_w) * 0.5;
            let pill_y = 4.0;
            self.draw_rounded_card(
                pill_x,
                pill_y,
                pill_w,
                pill_h,
                6.0,
                Rgba(12, 16, 24, 235),
                Some((1.5, accent)),
            );
            self.draw_text_centered(
                FontSlot::UiBold,
                w * 0.5,
                pill_y + 14.5,
                short_lbl,
                11.5,
                0.6,
                accent,
            );
            return;
        }

        let label = if grabbing {
            format!("GRABBING ({edit_hand_name}) — MOVE & ROTATE, RELEASE TO PLACE")
        } else {
            format!("EDIT MODE — HOLD {edit_hand_name} GRIP OR TRIGGER TO MOVE & ROTATE")
        };

        let pill_h = 30.0;
        let pill_w = (self.fonts.measure_width(FontSlot::UiBold, &label, 14.5, 0.5) + 32.0)
            .min(w - 24.0);
        let pill_x = (w - pill_w) * 0.5;
        let pill_y = if mode == HudDisplayMode::Compact { 6.0 } else { 10.0 };

        self.draw_rounded_card(
            pill_x,
            pill_y,
            pill_w,
            pill_h,
            8.0,
            Rgba(12, 16, 24, 235),
            Some((2.0, accent)),
        );
        self.draw_text(
            FontSlot::UiBold,
            pill_x + 16.0,
            pill_y + 20.5,
            &label,
            14.5,
            0.5,
            accent,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hw_sensors::HardwareTelemetry;

    #[test]
    #[ignore]
    fn render_preview_raw() {
        let mut gpu_hist = [8.2f32; GRAPH_SAMPLES];
        let mut cpu_hist = [7.0f32; GRAPH_SAMPLES];
        for i in 0..GRAPH_SAMPLES {
            let w1 = ((i as f32) * 0.24).sin() * 1.0;
            let w2 = ((i as f32) * 0.20).cos() * 0.8;
            gpu_hist[i] = (8.4 + w1).clamp(4.0, 14.0);
            cpu_hist[i] = (7.1 + w2).clamp(4.0, 14.0);
        }
        // Realistic amber/red frame spikes
        gpu_hist[15] = 12.6;
        gpu_hist[37] = 15.2;
        gpu_hist[60] = 12.9;
        gpu_hist[78] = 15.9;
        cpu_hist[18] = 12.3;
        cpu_hist[47] = 15.3;
        cpu_hist[69] = 12.1;

        let snap = TelemetrySnapshot {
            fps: 89.4,
            fps_avg: 88.2,
            fps_p95: 82.0,
            fps_p99: 74.0,
            fps_p999: 65.0,
            frame_ms: 11.18,
            gpu_ms: 8.6,
            cpu_app_ms: 7.4,
            cpu_render_ms: 3.1,
            wait_ms: 3.7,
            display_hz: 90.0,
            budget_ms: 11.11,
            headroom_pct: 22.0,
            dropped_frames: 3,
            total_frames: 4200,
            gpu_history_ms: gpu_hist,
            cpu_history_ms: cpu_hist,
            history_len: GRAPH_SAMPLES,
            hw: HardwareTelemetry {
                gpu_temp_c: Some(67),
                gpu_load_pct: Some(92),
                vram_pct: Some(76),
                vram_used_mb: 12160,
                vram_total_mb: 16384,
                cpu_load_pct: 58,
                max_core_load_pct: 94,
            },
        };

        let out_dir = std::env::var("PREVIEW_OUT_DIR").expect("PREVIEW_OUT_DIR env var");
        let mut canvas = HudCanvas::new();

        // Warm up backdrop + glyph cache, then benchmark 200 steady-state redraws
        canvas.render(&snap, GraphicsApiKind::D3D12, HudDisplayMode::Full, 0.92);
        let t0 = std::time::Instant::now();
        for _ in 0..200 {
            canvas.render(&snap, GraphicsApiKind::D3D12, HudDisplayMode::Full, 0.92);
        }
        let avg_full_us = t0.elapsed().as_micros() as f64 / 200.0;
        println!(
            "Full {HUD_WIDTH}x{HUD_HEIGHT} HUD steady-state render: {:.1} us ({:.3} ms)",
            avg_full_us,
            avg_full_us / 1000.0
        );

        let tg = std::time::Instant::now();
        for _ in 0..200 {
            assert!(canvas.render_graphs_only(&snap, GraphicsApiKind::D3D12, 0.92));
        }
        let avg_graphs_us = tg.elapsed().as_micros() as f64 / 200.0;
        println!(
            "Graphs-only {HUD_WIDTH}x{HUD_HEIGHT} dirty-rect render: {:.1} us ({:.3} ms)",
            avg_graphs_us,
            avg_graphs_us / 1000.0
        );
        std::fs::write(format!("{out_dir}/hud_full.rgba"), &canvas.pixels).unwrap();

        canvas.render(&snap, GraphicsApiKind::D3D12, HudDisplayMode::Compact, 0.92);
        let t1 = std::time::Instant::now();
        for _ in 0..200 {
            canvas.render(&snap, GraphicsApiKind::D3D12, HudDisplayMode::Compact, 0.92);
        }
        let avg_compact_us = t1.elapsed().as_micros() as f64 / 200.0;
        println!(
            "Compact {HUD_WIDTH}x{HUD_COMPACT_HEIGHT} HUD steady-state render: {:.1} us ({:.3} ms)",
            avg_compact_us,
            avg_compact_us / 1000.0
        );
        std::fs::write(format!("{out_dir}/hud_compact.rgba"), &canvas.pixels).unwrap();
    }
}
