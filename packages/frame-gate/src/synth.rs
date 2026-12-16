//! Synthetic screens for the gate's tests and benchmark: a window with text-like rows, built from
//! a small bitmap font so a typed character has real stroke widths.

use image::{DynamicImage, Rgba, RgbaImage};

const PAPER: Rgba<u8> = Rgba([250, 250, 250, 255]);
const INK: Rgba<u8> = Rgba([30, 30, 34, 255]);
const BAR: Rgba<u8> = Rgba([225, 228, 235, 255]);
const SCALE: u32 = 2;
pub const GLYPH_W: u32 = 6 * SCALE;
pub const GLYPH_H: u32 = 8 * SCALE;

const GLYPHS: [[u8; 7]; 6] = [
    [
        0b01110, 0b00001, 0b01111, 0b10001, 0b01111, 0b00000, 0b00000,
    ],
    [
        0b01110, 0b10001, 0b11111, 0b10000, 0b01110, 0b00000, 0b00000,
    ],
    [
        0b10110, 0b11001, 0b10001, 0b10001, 0b10001, 0b00000, 0b00000,
    ],
    [
        0b00100, 0b11111, 0b00100, 0b00100, 0b00011, 0b00000, 0b00000,
    ],
    [
        0b01110, 0b10001, 0b10001, 0b10001, 0b01110, 0b00000, 0b00000,
    ],
    [
        0b11110, 0b10001, 0b11110, 0b10000, 0b10000, 0b00000, 0b00000,
    ],
];

pub struct Rng(pub u64);

impl Rng {
    pub fn step(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }

    pub fn below(&mut self, bound: u32) -> u32 {
        (self.step() % u64::from(bound.max(1))) as u32
    }
}

pub fn fill(image: &mut RgbaImage, x: u32, y: u32, width: u32, height: u32, color: Rgba<u8>) {
    for py in y..(y + height).min(image.height()) {
        for px in x..(x + width).min(image.width()) {
            image.put_pixel(px, py, color);
        }
    }
}

pub fn glyph(image: &mut RgbaImage, x: u32, y: u32, which: usize) {
    for (row, bits) in GLYPHS[which % GLYPHS.len()].iter().enumerate() {
        for col in 0..5u32 {
            if bits >> (4 - col) & 1 == 1 {
                fill(
                    image,
                    x + col * SCALE,
                    y + row as u32 * SCALE,
                    SCALE,
                    SCALE,
                    INK,
                );
            }
        }
    }
}

pub fn text_row(image: &mut RgbaImage, x: u32, y: u32, chars: u32, rng: &mut Rng) {
    for index in 0..chars {
        if rng.below(6) != 0 {
            glyph(image, x + index * GLYPH_W, y, rng.below(6) as usize);
        }
    }
}

/// A window: title bar, sidebar and rows of text, the same for the same `seed`.
pub fn screen(width: u32, height: u32, seed: u64) -> RgbaImage {
    let mut image = RgbaImage::from_pixel(width, height, PAPER);
    fill(&mut image, 0, 0, width, 36, BAR);
    fill(&mut image, 0, 36, width / 6, height - 36, BAR);
    let mut rng = Rng(seed);
    let left = width / 6 + 24;
    let mut y = 60;
    while y + GLYPH_H < height {
        text_row(&mut image, left, y, (width - left - 24) / GLYPH_W, &mut rng);
        y += GLYPH_H + 10;
    }
    image
}

pub fn text_origin(width: u32, row: u32) -> (u32, u32) {
    (width / 6 + 24, 60 + row * (GLYPH_H + 10))
}

pub fn typed(image: &mut RgbaImage, x: u32, y: u32, chars: u32) {
    fill(image, x, y, chars * GLYPH_W, GLYPH_H, PAPER);
    for index in 0..chars {
        glyph(image, x + index * GLYPH_W, y, index as usize);
    }
}

pub fn caret(image: &mut RgbaImage, x: u32, y: u32) {
    fill(image, x, y, 2, GLYPH_H + 2, INK);
}

pub fn label(image: &mut RgbaImage, x: u32, y: u32) {
    fill(image, x, y, 8 * GLYPH_W, GLYPH_H, PAPER);
    for index in 0..8 {
        glyph(image, x + index * GLYPH_W, y, (index + 3) as usize);
    }
}

pub fn dialog(image: &mut RgbaImage) {
    let (w, h) = (image.width() / 3, image.height() / 4);
    let (x, y) = (image.width() / 2 - w / 2, image.height() / 2 - h / 2);
    fill(image, x - 2, y - 2, w + 4, h + 4, INK);
    fill(image, x, y, w, h, PAPER);
    let mut rng = Rng(7);
    for row in 0..3 {
        text_row(
            image,
            x + 16,
            y + 24 + row * (GLYPH_H + 10),
            (w - 32) / GLYPH_W,
            &mut rng,
        );
    }
}

pub fn dynamic(image: RgbaImage) -> DynamicImage {
    DynamicImage::ImageRgba8(image)
}

pub fn png(image: &RgbaImage) -> Vec<u8> {
    let mut out = Vec::new();
    dynamic(image.clone())
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .expect("png");
    out
}
