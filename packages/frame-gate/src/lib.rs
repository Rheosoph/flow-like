//! A change gate for screenshots. It keeps the RGB of every pixel of the last reported frame and
//! compares each new frame with it pixel by pixel: a pixel changed when any colour channel moved by
//! more than a threshold, and the changed pixels give the changed rectangle. Comparing every
//! channel matters: grey (76,76,76) and red (255,0,0) have the same luma. The baseline is only
//! replaced when a change is reported, so many small updates add up until one crosses the
//! threshold. Memory is three bytes per pixel of the baseline.
//!
//! Sampling a coarse grid instead (at cell centres) was measured and missed 15 to 37 % of single
//! typed characters and 58 % of caret blinks; see `todo/agent-latency/l10.md`.

pub mod synth;
#[cfg(test)]
mod tests;

use image::{DynamicImage, GenericImageView, ImageFormat};

pub const THRESHOLD: u8 = 12;
pub const CROP_MARGIN: u32 = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    pub fn whole(width: u32, height: u32) -> Self {
        Self {
            x: 0,
            y: 0,
            width,
            height,
        }
    }

    pub fn grown(self, margin: u32, width: u32, height: u32) -> Self {
        let x = self.x.saturating_sub(margin);
        let y = self.y.saturating_sub(margin);
        Self {
            x,
            y,
            width: (self.x + self.width + margin).min(width) - x,
            height: (self.y + self.height + margin).min(height) - y,
        }
    }

    pub fn area(self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }
}

/// The RGB of every pixel of one frame, alpha dropped.
#[derive(Debug, Clone)]
pub struct Pixels {
    width: u32,
    height: u32,
    rgb: Vec<u8>,
}

fn rgb_of_rgba(raw: &[u8]) -> Vec<u8> {
    let mut rgb = Vec::with_capacity(raw.len() / 4 * 3);
    for [r, g, b, _] in raw.as_chunks::<4>().0 {
        rgb.extend_from_slice(&[*r, *g, *b]);
    }
    rgb
}

impl Pixels {
    pub fn of(image: &DynamicImage) -> Self {
        let (width, height) = image.dimensions();
        let rgb = match image {
            DynamicImage::ImageRgba8(rgba) => rgb_of_rgba(rgba.as_raw()),
            DynamicImage::ImageRgb8(rgb) => rgb.as_raw().clone(),
            other => rgb_of_rgba(other.to_rgba8().as_raw()),
        };
        Self { width, height, rgb }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn bytes(&self) -> usize {
        self.rgb.len()
    }

    /// The bounding box of the pixels where a channel moved by more than `threshold` since
    /// `baseline`; `None` when none did. A frame of another size is changed everywhere.
    pub fn changed_since(&self, baseline: &Pixels, threshold: u8) -> Option<Rect> {
        if self.size() != baseline.size() {
            return Some(Rect::whole(self.width, self.height));
        }
        let row_bytes = self.width as usize * 3;
        let moved = |(now, before): (&[u8; 3], &[u8; 3])| {
            now.iter()
                .zip(before)
                .any(|(a, b)| a.abs_diff(*b) > threshold)
        };
        let mut bounds: Option<(usize, usize, usize, usize)> = None;
        for (row, (now, before)) in self
            .rgb
            .chunks_exact(row_bytes)
            .zip(baseline.rgb.chunks_exact(row_bytes))
            .enumerate()
        {
            if now == before {
                continue;
            }
            let pairs = || now.as_chunks::<3>().0.iter().zip(before.as_chunks::<3>().0);
            let Some(first) = pairs().position(moved) else {
                continue;
            };
            let last = self.width as usize - 1 - pairs().rev().position(moved).unwrap_or(0);
            bounds = Some(match bounds {
                None => (first, row, last, row),
                Some((x0, y0, x1, _)) => (x0.min(first), y0, x1.max(last), row),
            });
        }
        let (x0, y0, x1, y1) = bounds?;
        Some(Rect {
            x: x0 as u32,
            y: y0 as u32,
            width: (x1 - x0 + 1) as u32,
            height: (y1 - y0 + 1) as u32,
        })
    }
}

/// The gate over one stream of frames.
#[derive(Debug, Clone)]
pub struct FrameGate {
    threshold: u8,
    baseline: Option<Pixels>,
}

impl FrameGate {
    pub fn new(threshold: u8) -> Self {
        Self {
            threshold,
            baseline: None,
        }
    }

    /// `None` when the frame matches the baseline; else the changed rectangle, and the frame
    /// becomes the baseline. The first frame is changed everywhere.
    pub fn observe(&mut self, image: &DynamicImage) -> Option<Rect> {
        let now = Pixels::of(image);
        let changed = match &self.baseline {
            Some(baseline) => now.changed_since(baseline, self.threshold),
            None => Some(Rect::whole(now.width, now.height)),
        };
        if changed.is_some() {
            self.baseline = Some(now);
        }
        changed
    }
}

/// The part of a PNG inside `rect`, as a PNG.
pub fn crop_png(png: &[u8], rect: Rect) -> Option<Vec<u8>> {
    let image = image::load_from_memory(png).ok()?;
    let part = image.crop_imm(rect.x, rect.y, rect.width, rect.height);
    let mut out = Vec::new();
    part.write_to(&mut std::io::Cursor::new(&mut out), ImageFormat::Png)
        .ok()?;
    Some(out)
}
