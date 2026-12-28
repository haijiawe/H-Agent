//! Pure-Rust PNG rasterizer for `chart`.
//!
//! The SVG renderer is vector output; this module paints the same chart layout
//! into an RGB pixel buffer and encodes it as a PNG with the existing `flate2`
//! dependency. No font, browser, plotting library or network is involved.
//! Text uses a small built-in uppercase ASCII 5x7 bitmap font; non-ASCII
//! characters render as hollow placeholder boxes (use SVG for CJK labels).

use std::io::Write as _;

use flate2::write::ZlibEncoder;
use flate2::Compression;

use super::{
    fmt_tick, fmt_value, label_step, legend_width, nice_ticks, truncate_chars, wrap_label, Data,
    Frame, Kind, Series, PALETTE,
};

const GLYPH_ROWS: usize = 7;
const GLYPH_COLS: usize = 5;

pub(super) fn render(
    width: u32,
    height: u32,
    title: Option<&str>,
    kind: Kind,
    data: &Data,
) -> Result<Vec<u8>, String> {
    let mut canvas = Canvas::new(width as usize, height as usize)?;
    match data {
        Data::Flow { steps } => draw_flow(&mut canvas, width, height, title, steps),
        Data::Series { labels, series } => match kind {
            Kind::Pie => {
                let values = series
                    .first()
                    .map(|item| item.values.clone())
                    .unwrap_or_default();
                draw_pie(&mut canvas, width, height, title, labels, &values);
            }
            Kind::Flow => draw_flow(&mut canvas, width, height, title, &[]),
            _ => draw_cartesian(&mut canvas, width, height, title, kind, labels, series),
        },
    }
    canvas.encode_png()
}

#[derive(Clone, Copy)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl Rect {
    fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }
}

struct Canvas {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
}

impl Canvas {
    fn new(width: usize, height: usize) -> Result<Self, String> {
        if width == 0 || height == 0 {
            return Err("chart: PNG size must be positive".into());
        }
        let len = width
            .checked_mul(height)
            .and_then(|count| count.checked_mul(3))
            .ok_or_else(|| "chart: PNG dimensions overflow the canvas buffer".to_string())?;
        Ok(Self {
            width,
            height,
            pixels: vec![255; len],
        })
    }

    fn blend(&mut self, x: usize, y: usize, color: [u8; 3], alpha: f32) {
        let alpha = alpha.clamp(0.0, 1.0);
        if alpha <= 0.0 || x >= self.width || y >= self.height {
            return;
        }
        let index = (y * self.width + x) * 3;
        for channel in 0..3 {
            let old = f32::from(self.pixels[index + channel]);
            let new = f32::from(color[channel]);
            self.pixels[index + channel] = (old + (new - old) * alpha).round() as u8;
        }
    }

    fn fill_rect(&mut self, x: f64, y: f64, w: f64, h: f64, color: [u8; 3], alpha: f32) {
        let x0 = x.floor().max(0.0) as usize;
        let y0 = y.floor().max(0.0) as usize;
        let x1 = ((x + w).ceil().max(0.0) as usize).min(self.width);
        let y1 = ((y + h).ceil().max(0.0) as usize).min(self.height);
        for py in y0..y1 {
            for px in x0..x1 {
                self.blend(px, py, color, alpha);
            }
        }
    }

    fn fill_round_rect(&mut self, rect: Rect, radius: f64, color: [u8; 3], alpha: f32) {
        let (x, y, w, h) = (rect.x, rect.y, rect.w, rect.h);
        let r = radius.min(w / 2.0).min(h / 2.0).max(0.0);
        let x0 = x.floor().max(0.0) as usize;
        let y0 = y.floor().max(0.0) as usize;
        let x1 = ((x + w).ceil().max(0.0) as usize).min(self.width);
        let y1 = ((y + h).ceil().max(0.0) as usize).min(self.height);
        for py in y0..y1 {
            for px in x0..x1 {
                let dist = round_rect_signed(px as f64 + 0.5, py as f64 + 0.5, x, y, w, h, r);
                let coverage = (0.5 - dist).clamp(0.0, 1.0) as f32;
                self.blend(px, py, color, coverage * alpha);
            }
        }
    }

    fn stroke_round_rect(
        &mut self,
        rect: Rect,
        radius: f64,
        width: f64,
        color: [u8; 3],
        alpha: f32,
    ) {
        let (x, y, w, h) = (rect.x, rect.y, rect.w, rect.h);
        let r = radius.min(w / 2.0).min(h / 2.0).max(0.0);
        let half = (width / 2.0).max(0.5);
        let x0 = (x - half - 1.0).floor().max(0.0) as usize;
        let y0 = (y - half - 1.0).floor().max(0.0) as usize;
        let x1 = ((x + w + half + 1.0).ceil().max(0.0) as usize).min(self.width);
        let y1 = ((y + h + half + 1.0).ceil().max(0.0) as usize).min(self.height);
        for py in y0..y1 {
            for px in x0..x1 {
                let dist = round_rect_signed(px as f64 + 0.5, py as f64 + 0.5, x, y, w, h, r);
                let coverage = (half + 0.5 - dist.abs()).clamp(0.0, 1.0) as f32;
                self.blend(px, py, color, coverage * alpha);
            }
        }
    }

    fn line(&mut self, from: (f64, f64), to: (f64, f64), width: f64, color: [u8; 3], alpha: f32) {
        let (x1, y1) = from;
        let (x2, y2) = to;
        let half = (width / 2.0).max(0.5);
        let x0 = (x1.min(x2) - half - 1.0).floor().max(0.0) as usize;
        let y0 = (y1.min(y2) - half - 1.0).floor().max(0.0) as usize;
        let x_end = ((x1.max(x2) + half + 1.0).ceil().max(0.0) as usize).min(self.width);
        let y_end = ((y1.max(y2) + half + 1.0).ceil().max(0.0) as usize).min(self.height);
        for py in y0..y_end {
            for px in x0..x_end {
                let dist = distance_to_segment(px as f64 + 0.5, py as f64 + 0.5, x1, y1, x2, y2);
                let coverage = (half + 0.5 - dist).clamp(0.0, 1.0) as f32;
                self.blend(px, py, color, coverage * alpha);
            }
        }
    }

    fn fill_circle(&mut self, cx: f64, cy: f64, radius: f64, color: [u8; 3], alpha: f32) {
        let x0 = (cx - radius - 1.0).floor().max(0.0) as usize;
        let y0 = (cy - radius - 1.0).floor().max(0.0) as usize;
        let x1 = ((cx + radius + 1.0).ceil().max(0.0) as usize).min(self.width);
        let y1 = ((cy + radius + 1.0).ceil().max(0.0) as usize).min(self.height);
        for py in y0..y1 {
            for px in x0..x1 {
                let dx = px as f64 + 0.5 - cx;
                let dy = py as f64 + 0.5 - cy;
                let dist = (dx * dx + dy * dy).sqrt();
                let coverage = (radius + 0.5 - dist).clamp(0.0, 1.0) as f32;
                self.blend(px, py, color, coverage * alpha);
            }
        }
    }

    fn stroke_circle(
        &mut self,
        cx: f64,
        cy: f64,
        radius: f64,
        width: f64,
        color: [u8; 3],
        alpha: f32,
    ) {
        let half = (width / 2.0).max(0.5);
        let x0 = (cx - radius - half - 1.0).floor().max(0.0) as usize;
        let y0 = (cy - radius - half - 1.0).floor().max(0.0) as usize;
        let x1 = ((cx + radius + half + 1.0).ceil().max(0.0) as usize).min(self.width);
        let y1 = ((cy + radius + half + 1.0).ceil().max(0.0) as usize).min(self.height);
        for py in y0..y1 {
            for px in x0..x1 {
                let dx = px as f64 + 0.5 - cx;
                let dy = py as f64 + 0.5 - cy;
                let dist = (dx * dx + dy * dy).sqrt();
                let coverage = (half + 0.5 - (dist - radius).abs()).clamp(0.0, 1.0) as f32;
                self.blend(px, py, color, coverage * alpha);
            }
        }
    }

    fn fill_polygon(&mut self, points: &[(f64, f64)], color: [u8; 3], alpha: f32) {
        if points.len() < 3 {
            return;
        }
        let mut y_min = f64::INFINITY;
        let mut y_max = f64::NEG_INFINITY;
        for &(_, y) in points {
            y_min = y_min.min(y);
            y_max = y_max.max(y);
        }
        let row_start = (y_min.floor().max(0.0) as usize).min(self.height);
        let row_end = ((y_max.ceil().max(0.0) as usize).min(self.height)).max(row_start);
        let mut crossings: Vec<f64> = Vec::new();
        for py in row_start..row_end {
            let sample_y = py as f64 + 0.5;
            crossings.clear();
            for index in 0..points.len() {
                let (x1, y1) = points[index];
                let (x2, y2) = points[(index + 1) % points.len()];
                if (y1 <= sample_y && y2 > sample_y) || (y2 <= sample_y && y1 > sample_y) {
                    let t = (sample_y - y1) / (y2 - y1);
                    crossings.push(x1 + t * (x2 - x1));
                }
            }
            crossings.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            let mut pair = 0;
            while pair + 1 < crossings.len() {
                self.fill_span_h(crossings[pair], crossings[pair + 1], py, color, alpha);
                pair += 2;
            }
        }
    }

    fn fill_span_h(&mut self, x0: f64, x1: f64, row: usize, color: [u8; 3], alpha: f32) {
        if x1 <= x0 || row >= self.height {
            return;
        }
        let start = x0.max(0.0);
        let end = x1.min(self.width as f64);
        if end <= start {
            return;
        }
        let first = start.floor() as usize;
        let last = (end.ceil() as usize).min(self.width);
        for px in first..last {
            let left = (px as f64).max(start);
            let right = ((px + 1) as f64).min(end);
            let coverage = (right - left).clamp(0.0, 1.0) as f32;
            self.blend(px, row, color, coverage * alpha);
        }
    }

    fn fill_pie_slice(
        &mut self,
        cx: f64,
        cy: f64,
        radius: f64,
        start: f64,
        sweep: f64,
        color: [u8; 3],
    ) {
        let x0 = (cx - radius - 1.0).floor().max(0.0) as usize;
        let y0 = (cy - radius - 1.0).floor().max(0.0) as usize;
        let x1 = ((cx + radius + 1.0).ceil().max(0.0) as usize).min(self.width);
        let y1 = ((cy + radius + 1.0).ceil().max(0.0) as usize).min(self.height);
        let sweep = sweep.clamp(0.0, std::f64::consts::TAU);
        for py in y0..y1 {
            for px in x0..x1 {
                let mut hits = 0u8;
                for &oy in &[0.25, 0.75] {
                    for &ox in &[0.25, 0.75] {
                        let sx = px as f64 + ox;
                        let sy = py as f64 + oy;
                        let dx = sx - cx;
                        let dy = sy - cy;
                        if dx * dx + dy * dy > radius * radius {
                            continue;
                        }
                        let mut angle = dy.atan2(dx) - start;
                        while angle < 0.0 {
                            angle += std::f64::consts::TAU;
                        }
                        while angle >= std::f64::consts::TAU {
                            angle -= std::f64::consts::TAU;
                        }
                        if angle <= sweep || sweep >= std::f64::consts::TAU {
                            hits += 1;
                        }
                    }
                }
                if hits > 0 {
                    self.blend(px, py, color, f32::from(hits) / 4.0);
                }
            }
        }
    }

    fn text(&mut self, x: f64, y: f64, anchor: &str, fill: &str, size: u32, content: &str) {
        let color = parse_hex(fill);
        let scale = if size >= 16 { 2.0 } else { 1.0 };
        let width = text_width(content, scale);
        let start_x = match anchor {
            "middle" => x - width / 2.0,
            "end" => x - width,
            _ => x,
        };
        let glyph_h = GLYPH_ROWS as f64 * scale * 1.15;
        let top = y - glyph_h;
        let mut cursor = start_x;
        for ch in content.chars() {
            if ch.is_ascii() {
                let glyph = glyph(ch);
                for (row, bits) in glyph.iter().enumerate() {
                    for col in 0..GLYPH_COLS {
                        if bits & (1 << (GLYPH_COLS - 1 - col)) != 0 {
                            self.fill_rect(
                                cursor + col as f64 * scale,
                                top + row as f64 * scale * 1.15,
                                scale,
                                scale * 1.15,
                                color,
                                1.0,
                            );
                        }
                    }
                }
                cursor += 6.0 * scale;
            } else {
                let w = 8.0 * scale;
                let h = glyph_h;
                self.fill_rect(cursor, top, w, h, color, 1.0);
                self.fill_rect(
                    cursor + scale,
                    top + scale,
                    w - 2.0 * scale,
                    h - 2.0 * scale,
                    [255, 255, 255],
                    1.0,
                );
                self.fill_rect(
                    cursor + scale,
                    top + scale,
                    w - 2.0 * scale,
                    scale,
                    color,
                    1.0,
                );
                cursor += 12.0 * scale;
            }
        }
    }

    fn encode_png(&self) -> Result<Vec<u8>, String> {
        let mut raw = Vec::with_capacity((self.width * 3 + 1) * self.height);
        for row in 0..self.height {
            raw.push(0);
            let start = row * self.width * 3;
            raw.extend_from_slice(&self.pixels[start..start + self.width * 3]);
        }
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder
            .write_all(&raw)
            .map_err(|error| format!("chart: PNG compression failed: {error}"))?;
        let compressed = encoder
            .finish()
            .map_err(|error| format!("chart: PNG compression failed: {error}"))?;
        let mut out = Vec::from([0x89u8, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&(self.width as u32).to_be_bytes());
        ihdr.extend_from_slice(&(self.height as u32).to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        push_chunk(&mut out, b"IHDR", &ihdr);
        push_chunk(&mut out, b"IDAT", &compressed);
        push_chunk(&mut out, b"IEND", &[]);
        Ok(out)
    }
}

fn text_width(text: &str, scale: f64) -> f64 {
    let mut width = 0.0;
    for ch in text.chars() {
        width += if ch.is_ascii() { 6.0 } else { 12.0 } * scale;
    }
    (width - scale).max(0.0)
}

fn distance_to_segment(px: f64, py: f64, x1: f64, y1: f64, x2: f64, y2: f64) -> f64 {
    let dx = x2 - x1;
    let dy = y2 - y1;
    let len2 = dx * dx + dy * dy;
    if len2 <= f64::EPSILON {
        return ((px - x1).powi(2) + (py - y1).powi(2)).sqrt();
    }
    let t = (((px - x1) * dx + (py - y1) * dy) / len2).clamp(0.0, 1.0);
    let qx = x1 + t * dx;
    let qy = y1 + t * dy;
    ((px - qx).powi(2) + (py - qy).powi(2)).sqrt()
}

fn round_rect_signed(px: f64, py: f64, x: f64, y: f64, w: f64, h: f64, r: f64) -> f64 {
    let cx = x + w / 2.0;
    let cy = y + h / 2.0;
    let qx = (px - cx).abs() - (w / 2.0 - r);
    let qy = (py - cy).abs() - (h / 2.0 - r);
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    outside + qx.max(qy).min(0.0) - r
}

fn parse_hex(hex: &str) -> [u8; 3] {
    let bytes = hex.as_bytes();
    if bytes.len() != 7 || bytes[0] != b'#' {
        return [17, 24, 39];
    }
    let mut out = [0u8; 3];
    for (index, slot) in out.iter_mut().enumerate() {
        let start = 1 + index * 2;
        let composed = (hex_digit(bytes[start]) << 4) | hex_digit(bytes[start + 1]);
        *slot = composed;
    }
    out
}

fn hex_digit(byte: u8) -> u8 {
    match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        b'A'..=b'F' => byte - b'A' + 10,
        _ => 0,
    }
}

fn push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc = 0xffff_ffffu32;
    for &byte in kind.iter().chain(data.iter()) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = if crc & 1 != 0 { 0xedb8_8320 } else { 0 };
            crc = (crc >> 1) ^ mask;
        }
    }
    out.extend_from_slice(&(!crc).to_be_bytes());
}

fn glyph(ch: char) -> [u8; GLYPH_ROWS] {
    let upper = ch.to_ascii_uppercase();
    match upper {
        ' ' => [0, 0, 0, 0, 0, 0, 0],
        '!' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0, 0b00100],
        '"' => [0b01010, 0b01010, 0, 0, 0, 0, 0],
        '#' => [0b01010, 0b11111, 0b01010, 0b01010, 0b11111, 0b01010, 0],
        '$' => [
            0b00100, 0b01111, 0b10100, 0b01110, 0b00101, 0b11110, 0b00100,
        ],
        '%' => [
            0b11001, 0b11010, 0b00010, 0b00100, 0b01000, 0b01011, 0b10011,
        ],
        '&' => [
            0b01100, 0b10010, 0b10100, 0b01000, 0b10101, 0b10010, 0b01101,
        ],
        '\'' => [0b00100, 0b00100, 0b01000, 0, 0, 0, 0],
        '(' => [
            0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010,
        ],
        ')' => [
            0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000,
        ],
        '*' => [0, 0b00100, 0b10101, 0b01110, 0b10101, 0b00100, 0],
        '+' => [0, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0],
        ',' => [0, 0, 0, 0, 0, 0b00100, 0b01000],
        '-' => [0, 0, 0, 0b11111, 0, 0, 0],
        '.' => [0, 0, 0, 0, 0, 0b01100, 0b01100],
        '/' => [
            0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000,
        ],
        '0' => [
            0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
        ],
        '1' => [
            0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        '2' => [
            0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111,
        ],
        '3' => [
            0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        '4' => [
            0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
        ],
        '5' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b00001, 0b00001, 0b11110,
        ],
        '6' => [
            0b01110, 0b10000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110,
        ],
        '7' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
        ],
        '8' => [
            0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
        ],
        '9' => [
            0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b01110,
        ],
        ':' => [0, 0b00100, 0b00100, 0, 0b00100, 0b00100, 0],
        ';' => [0, 0b00100, 0b00100, 0, 0b00100, 0b00100, 0b01000],
        '<' => [
            0b00010, 0b00100, 0b01000, 0b10000, 0b01000, 0b00100, 0b00010,
        ],
        '=' => [0, 0, 0b11111, 0, 0b11111, 0, 0],
        '>' => [
            0b01000, 0b00100, 0b00010, 0b00001, 0b00010, 0b00100, 0b01000,
        ],
        '?' => [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0, 0b00100],
        '@' => [
            0b01110, 0b10001, 0b10111, 0b10101, 0b10111, 0b10000, 0b01110,
        ],
        'A' => [
            0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'B' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110,
        ],
        'C' => [
            0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110,
        ],
        'D' => [
            0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110,
        ],
        'E' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111,
        ],
        'F' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'G' => [
            0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01111,
        ],
        'H' => [
            0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'I' => [
            0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        'J' => [
            0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100,
        ],
        'K' => [
            0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001,
        ],
        'L' => [
            0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111,
        ],
        'M' => [
            0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001,
        ],
        'N' => [
            0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001,
        ],
        'O' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'P' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'Q' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101,
        ],
        'R' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001,
        ],
        'S' => [
            0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        'T' => [
            0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'U' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'V' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100,
        ],
        'W' => [
            0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b10101, 0b01010,
        ],
        'X' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001,
        ],
        'Y' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'Z' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111,
        ],
        '[' => [
            0b01110, 0b01000, 0b01000, 0b01000, 0b01000, 0b01000, 0b01110,
        ],
        '\\' => [
            0b10000, 0b01000, 0b01000, 0b00100, 0b00010, 0b00010, 0b00001,
        ],
        ']' => [
            0b01110, 0b00010, 0b00010, 0b00010, 0b00010, 0b00010, 0b01110,
        ],
        '^' => [0b00100, 0b01010, 0b10001, 0, 0, 0, 0],
        '_' => [0, 0, 0, 0, 0, 0, 0b11111],
        '`' => [0b01000, 0b00100, 0b00010, 0, 0, 0, 0],
        '{' => [
            0b00010, 0b00100, 0b00100, 0b01000, 0b00100, 0b00100, 0b00010,
        ],
        '|' => [
            0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        '}' => [
            0b01000, 0b00100, 0b00100, 0b00010, 0b00100, 0b00100, 0b01000,
        ],
        '~' => [0, 0, 0b01000, 0b10101, 0b00010, 0, 0],
        _ => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
    }
}

fn draw_legend(canvas: &mut Canvas, series: &[Series], x: f64, y: f64) {
    let mut cursor = x;
    for (index, item) in series.iter().enumerate() {
        let color = parse_hex(PALETTE[index % PALETTE.len()]);
        canvas.fill_round_rect(Rect::new(cursor, y - 10.0, 12.0, 12.0), 2.0, color, 1.0);
        canvas.text(cursor + 17.0, y, "start", "#374151", 12, &item.name);
        cursor += 24.0 + item.name.chars().count() as f64 * 7.0 + 16.0;
    }
}

fn draw_cartesian(
    canvas: &mut Canvas,
    width: u32,
    height: u32,
    title: Option<&str>,
    kind: Kind,
    labels: &[String],
    series: &[Series],
) {
    let w = f64::from(width);
    let h = f64::from(height);
    let mut top = if title.is_some() { 44.0 } else { 16.0 };
    if let Some(title) = title {
        canvas.text(w / 2.0, 26.0, "middle", "#111827", 17, title);
    }
    if series.len() > 1 {
        let lw = legend_width(series);
        let lx = (w - 24.0 - lw).max(64.0);
        draw_legend(canvas, series, lx, top + 6.0);
        top += 20.0;
    }
    let left = 64.0;
    let right_pad = 24.0;
    let bottom_pad = 54.0;
    let frame = Frame {
        x: left,
        y: top + 8.0,
        w: (w - left - right_pad).max(40.0),
        h: (h - top - 8.0 - bottom_pad).max(40.0),
    };
    let mut data_min = f64::INFINITY;
    let mut data_max = f64::NEG_INFINITY;
    for item in series {
        for value in item.values.iter().flatten() {
            data_min = data_min.min(*value);
            data_max = data_max.max(*value);
        }
    }
    let (min, max) = if kind == Kind::Bar {
        (0.0f64.min(data_min), 0.0f64.max(data_max))
    } else {
        (data_min, data_max)
    };
    let (lo, hi, ticks) = nice_ticks(min, max, 5);
    let y_of = |value: f64| -> f64 {
        let span = (hi - lo).max(f64::EPSILON);
        frame.bottom() - (value - lo) / span * frame.h
    };
    let grid = parse_hex("#e5e7eb");
    let axis = parse_hex("#9ca3af");
    for tick in &ticks {
        let y = y_of(*tick);
        canvas.line((frame.x, y), (frame.right(), y), 1.0, grid, 1.0);
        canvas.text(
            frame.x - 8.0,
            y + 4.0,
            "end",
            "#4b5563",
            11,
            &fmt_tick(*tick),
        );
    }
    let zero_y = if lo <= 0.0 && hi >= 0.0 {
        y_of(0.0)
    } else {
        frame.bottom()
    };
    canvas.line(
        (frame.x, frame.bottom()),
        (frame.right(), frame.bottom()),
        1.2,
        axis,
        1.0,
    );
    if (zero_y - frame.bottom()).abs() > 0.5 {
        canvas.line((frame.x, zero_y), (frame.right(), zero_y), 1.2, axis, 1.0);
    }
    let count = labels.len().max(1);
    match kind {
        Kind::Bar => {
            let slot = frame.w / count as f64;
            let inner_pad = slot * 0.18;
            let usable = (slot - inner_pad).max(1.0);
            let bar_w = (usable / series.len() as f64).max(1.0);
            let show_values = count * series.len() <= 16;
            for (category, label) in labels.iter().enumerate() {
                for (s, item) in series.iter().enumerate() {
                    let Some(Some(value)) = item.values.get(category) else {
                        continue;
                    };
                    let x = frame.x + slot * category as f64 + inner_pad / 2.0 + bar_w * s as f64;
                    let y_value = y_of(*value);
                    let y = y_value.min(zero_y);
                    let bar_h = (y_value - zero_y).abs().max(0.5);
                    let color = parse_hex(PALETTE[s % PALETTE.len()]);
                    canvas.fill_round_rect(
                        Rect::new(x, y, (bar_w - 1.0).max(0.5), bar_h),
                        3.0,
                        color,
                        1.0,
                    );
                    if show_values {
                        let label_y = if *value >= 0.0 {
                            y - 4.0
                        } else {
                            y + bar_h + 11.0
                        };
                        canvas.text(
                            x + bar_w / 2.0,
                            label_y,
                            "middle",
                            "#374151",
                            10,
                            &fmt_value(*value),
                        );
                    }
                }
                let step = label_step(slot);
                if category % step == 0 {
                    let max_chars = (((slot * step as f64) / 7.0).floor() as usize).clamp(3, 40);
                    canvas.text(
                        frame.x + slot * (category as f64 + 0.5),
                        frame.bottom() + 18.0,
                        "middle",
                        "#374151",
                        11,
                        &truncate_chars(label, max_chars),
                    );
                }
            }
        }
        Kind::Line | Kind::Area => {
            let x_of = |index: usize| -> f64 {
                if count == 1 {
                    frame.x + frame.w / 2.0
                } else {
                    frame.x + frame.w * index as f64 / (count - 1) as f64
                }
            };
            let step = label_step(frame.w / count as f64);
            for (index, label) in labels.iter().enumerate() {
                if index % step == 0 {
                    let max_chars = (((frame.w / count as f64) * step as f64 / 7.0).floor()
                        as usize)
                        .clamp(3, 40);
                    canvas.text(
                        x_of(index),
                        frame.bottom() + 18.0,
                        "middle",
                        "#374151",
                        11,
                        &truncate_chars(label, max_chars),
                    );
                }
            }
            for (s, item) in series.iter().enumerate() {
                let hex = PALETTE[s % PALETTE.len()];
                let color = parse_hex(hex);
                let mut runs: Vec<Vec<(f64, f64)>> = Vec::new();
                let mut current: Vec<(f64, f64)> = Vec::new();
                for index in 0..count {
                    match item.values.get(index).copied().flatten() {
                        Some(value) => current.push((x_of(index), y_of(value))),
                        None => {
                            if !current.is_empty() {
                                runs.push(std::mem::take(&mut current));
                            }
                        }
                    }
                }
                if !current.is_empty() {
                    runs.push(current);
                }
                for run in &runs {
                    if kind == Kind::Area && run.len() >= 2 {
                        let mut points = Vec::with_capacity(run.len() + 2);
                        if let Some(&(first_x, _)) = run.first() {
                            points.push((first_x, frame.bottom()));
                        }
                        points.extend_from_slice(run);
                        if let Some(&(last_x, _)) = run.last() {
                            points.push((last_x, frame.bottom()));
                        }
                        canvas.fill_polygon(&points, color, 0.16);
                    }
                    if run.len() >= 2 {
                        for pair in run.windows(2) {
                            canvas.line(
                                (pair[0].0, pair[0].1),
                                (pair[1].0, pair[1].1),
                                2.5,
                                color,
                                1.0,
                            );
                        }
                    }
                    for &(x, y) in run {
                        canvas.fill_circle(x, y, 3.5, color, 1.0);
                        canvas.stroke_circle(x, y, 3.5, 1.2, [255, 255, 255], 1.0);
                    }
                }
            }
        }
        Kind::Pie | Kind::Flow => {}
    }
}

fn draw_pie(
    canvas: &mut Canvas,
    width: u32,
    height: u32,
    title: Option<&str>,
    labels: &[String],
    values: &[Option<f64>],
) {
    let w = f64::from(width);
    let h = f64::from(height);
    let top = if title.is_some() { 44.0 } else { 16.0 };
    if let Some(title) = title {
        canvas.text(w / 2.0, 26.0, "middle", "#111827", 17, title);
    }
    let legend_w = 170.0f64.min(w * 0.35);
    let frame = Frame {
        x: 16.0,
        y: top + 8.0,
        w: w - 32.0,
        h: h - top - 24.0,
    };
    let pie_w = (frame.w - legend_w).max(40.0);
    let cx = frame.x + pie_w / 2.0;
    let cy = frame.y + frame.h / 2.0;
    let radius = (pie_w / 2.0).min(frame.h / 2.0) - 8.0;
    let cleaned: Vec<(String, f64)> = labels
        .iter()
        .enumerate()
        .map(|(index, label)| {
            let value = values.get(index).copied().flatten().unwrap_or(0.0);
            (label.clone(), value.max(0.0))
        })
        .collect();
    let total: f64 = cleaned.iter().map(|(_, value)| value).sum();
    let positive: Vec<usize> = cleaned
        .iter()
        .enumerate()
        .filter(|(_, (_, value))| *value > 0.0)
        .map(|(index, _)| index)
        .collect();
    let mut angle = -std::f64::consts::FRAC_PI_2;
    if positive.len() == 1 {
        let index = positive[0];
        canvas.fill_circle(
            cx,
            cy,
            radius,
            parse_hex(PALETTE[index % PALETTE.len()]),
            1.0,
        );
    } else if total > 0.0 {
        for &index in &positive {
            let value = cleaned[index].1;
            let sweep = std::f64::consts::TAU * value / total;
            let end = angle + sweep;
            canvas.fill_pie_slice(
                cx,
                cy,
                radius,
                angle,
                sweep,
                parse_hex(PALETTE[index % PALETTE.len()]),
            );
            let x2 = cx + radius * end.cos();
            let y2 = cy + radius * end.sin();
            canvas.line((cx, cy), (x2, y2), 1.5, [255, 255, 255], 1.0);
            let pct = value / total * 100.0;
            if pct >= 7.0 && radius > 40.0 {
                let middle = angle + sweep / 2.0;
                let lx = cx + radius * 0.62 * middle.cos();
                let ly = cy + radius * 0.62 * middle.sin() + 4.0;
                canvas.text(lx, ly, "middle", "#ffffff", 11, &format!("{pct:.0}%"));
            }
            angle = end;
        }
        canvas.stroke_circle(cx, cy, radius, 1.5, [255, 255, 255], 1.0);
    }
    let legend_x = frame.x + pie_w + 8.0;
    let row_h = 20.0;
    let entries: Vec<usize> = cleaned
        .iter()
        .enumerate()
        .filter(|(_, (_, value))| *value > 0.0)
        .map(|(index, _)| index)
        .take(12)
        .collect();
    let legend_h = entries.len() as f64 * row_h;
    let mut y = frame.y + ((frame.h - legend_h) / 2.0).max(0.0) + 12.0;
    for index in entries {
        let (label, value) = &cleaned[index];
        let color = parse_hex(PALETTE[index % PALETTE.len()]);
        canvas.fill_round_rect(Rect::new(legend_x, y - 10.0, 12.0, 12.0), 2.0, color, 1.0);
        let pct = if total > 0.0 {
            value / total * 100.0
        } else {
            0.0
        };
        let max_chars = (((legend_w - 26.0) / 7.0).floor() as usize).clamp(4, 24);
        let text = format!(
            "{} {:.0}% ({})",
            truncate_chars(label, max_chars.saturating_sub(8).max(4)),
            pct,
            fmt_value(*value)
        );
        canvas.text(legend_x + 17.0, y, "start", "#374151", 11, &text);
        y += row_h;
    }
}

fn draw_flow(canvas: &mut Canvas, width: u32, height: u32, title: Option<&str>, steps: &[String]) {
    let w = f64::from(width);
    let h = f64::from(height);
    let top = if title.is_some() { 44.0 } else { 16.0 };
    if let Some(title) = title {
        canvas.text(w / 2.0, 26.0, "middle", "#111827", 17, title);
    }
    let frame = Frame {
        x: 24.0,
        y: top + 12.0,
        w: w - 48.0,
        h: h - top - 32.0,
    };
    let gap_x = 34.0;
    let gap_y = 36.0;
    let min_box = 96.0;
    let count = steps.len();
    if count == 0 {
        return;
    }
    let cols = (((frame.w + gap_x) / (min_box + gap_x)).floor() as usize)
        .max(1)
        .min(count);
    let rows = count.div_ceil(cols);
    let box_w = ((frame.w - gap_x * (cols.saturating_sub(1)) as f64) / cols as f64).min(220.0);
    let box_h = 52.0;
    let row_w = cols as f64 * box_w + (cols.saturating_sub(1)) as f64 * gap_x;
    let x0 = frame.x + ((frame.w - row_w) / 2.0).max(0.0);
    let total_h = rows as f64 * box_h + (rows.saturating_sub(1)) as f64 * gap_y;
    let y0 = frame.y + ((frame.h - total_h) / 2.0).max(0.0);
    let position = |index: usize| -> (f64, f64) {
        let row = index / cols;
        let col = index % cols;
        (
            x0 + col as f64 * (box_w + gap_x),
            y0 + row as f64 * (box_h + gap_y),
        )
    };
    let stroke = parse_hex("#64748b");
    for index in 0..count.saturating_sub(1) {
        let (bx, by) = position(index);
        let (nx, ny) = position(index + 1);
        if (by - ny).abs() < 0.5 {
            let start_x = bx + box_w + 2.0;
            let end_x = nx - 10.0;
            let mid_y = by + box_h / 2.0;
            canvas.line((start_x, mid_y), (end_x, mid_y), 1.6, stroke, 1.0);
            canvas.fill_polygon(
                &[
                    (nx - 2.0, mid_y),
                    (nx - 11.0, mid_y - 5.0),
                    (nx - 11.0, mid_y + 5.0),
                ],
                stroke,
                1.0,
            );
        } else {
            let sx = bx + box_w / 2.0;
            let sy = by + box_h + 2.0;
            let tx = nx + box_w / 2.0;
            let ty = ny - 4.0;
            let mid_y = by + box_h + gap_y / 2.0;
            canvas.line((sx, sy), (sx, mid_y), 1.6, stroke, 1.0);
            canvas.line((sx, mid_y), (tx, mid_y), 1.6, stroke, 1.0);
            canvas.line((tx, mid_y), (tx, ty), 1.6, stroke, 1.0);
            canvas.fill_polygon(
                &[(tx, ty + 6.0), (tx - 5.0, ty - 2.0), (tx + 5.0, ty - 2.0)],
                stroke,
                1.0,
            );
        }
    }
    let fill = parse_hex("#eff6ff");
    let border = parse_hex("#2563eb");
    for (index, step) in steps.iter().enumerate() {
        let (x, y) = position(index);
        canvas.fill_round_rect(Rect::new(x, y, box_w, box_h), 10.0, fill, 1.0);
        canvas.stroke_round_rect(Rect::new(x, y, box_w, box_h), 10.0, 1.6, border, 1.0);
        let lines = wrap_label(step, (box_w - 16.0).max(24.0));
        let line_h = 15.0;
        let start_y = y + box_h / 2.0 - (lines.len().saturating_sub(1) as f64 * line_h) / 2.0 + 4.0;
        for (line_index, line) in lines.iter().enumerate() {
            canvas.text(
                x + box_w / 2.0,
                start_y + line_index as f64 * line_h,
                "middle",
                "#1e3a8a",
                12,
                line,
            );
        }
    }
}
