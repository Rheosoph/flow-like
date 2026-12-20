//! `cargo test -p flow-like-frame-gate --release --test bench -- --ignored --nocapture`
//! prints the gate's cost, the small changes it misses and the bytes it saves.

use std::time::Instant;

use flow_like_frame_gate::synth::{self, GLYPH_H, GLYPH_W, Rng};
use flow_like_frame_gate::*;
use image::{DynamicImage, Rgba, RgbaImage};

const SIZES: [(u32, u32); 3] = [(1280, 800), (1920, 1080), (2560, 1600)];
const TRIALS: u32 = 300;

fn png_of(image: &RgbaImage) -> Vec<u8> {
    synth::png(image)
}

fn per_call_us(runs: u32, mut work: impl FnMut()) -> f64 {
    let started = Instant::now();
    for _ in 0..runs {
        work();
    }
    started.elapsed().as_secs_f64() * 1e6 / f64::from(runs)
}

fn cost() {
    println!("\n(a) cost per frame, microseconds (release build), full-resolution RGB");
    println!(
        "size        | png decode | Pixels::of | compare, equal | compare, 1 char changed | baseline bytes"
    );
    for (w, h) in SIZES {
        let image = synth::screen(w, h, 1);
        let png = png_of(&image);
        let mut edited = image.clone();
        synth::typed(&mut edited, 400, 300, 1);
        let decoded = DynamicImage::ImageRgba8(image);
        let decode = per_call_us(5, || {
            image::load_from_memory(&png).unwrap();
        });
        let of = per_call_us(50, || {
            std::hint::black_box(Pixels::of(&decoded));
        });
        let a = Pixels::of(&decoded);
        let b = a.clone();
        let c = Pixels::of(&DynamicImage::ImageRgba8(edited));
        let equal = per_call_us(200, || {
            std::hint::black_box(b.changed_since(&a, THRESHOLD));
        });
        let one = per_call_us(200, || {
            std::hint::black_box(c.changed_since(&a, THRESHOLD));
        });
        println!(
            "{w}x{h} | {decode:>10.0} | {of:>8.0} | {equal:>14.0} | {one:>23.0} | {}",
            a.bytes()
        );
    }
}

enum Edit {
    Typed(u32),
    Caret,
    Label,
    EqualLumaColour,
}

const GREY: Rgba<u8> = Rgba([76, 76, 76, 255]);
const RED: Rgba<u8> = Rgba([255, 0, 0, 255]);

fn apply(base: &mut RgbaImage, edited: &mut RgbaImage, edit: &Edit, rng: &mut Rng) {
    let (w, h) = (edited.width(), edited.height());
    let rows = (h - 60 - GLYPH_H) / (GLYPH_H + 10);
    let (x0, y) = synth::text_origin(w, rng.below(rows));
    let span = (w - x0 - 24) / GLYPH_W;
    let x = x0 + rng.below(span.saturating_sub(10)) * GLYPH_W;
    match edit {
        Edit::Typed(count) => synth::typed(edited, x, y, *count),
        Edit::Caret => synth::caret(edited, x, y),
        Edit::Label => synth::label(edited, x, y),
        Edit::EqualLumaColour => {
            synth::fill(base, x, y, GLYPH_W, GLYPH_H, GREY);
            synth::fill(edited, x, y, GLYPH_W, GLYPH_H, GREY);
            synth::fill(edited, x, y, GLYPH_W, GLYPH_H, RED);
        }
    }
}

fn channel_delta(a: &Rgba<u8>, b: &Rgba<u8>) -> u8 {
    (0..3).map(|c| a.0[c].abs_diff(b.0[c])).max().unwrap_or(0)
}

/// The bounding box of the pixels whose largest channel delta passes `keep`.
fn true_box(
    a: &RgbaImage,
    b: &RgbaImage,
    keep: impl Fn(u8) -> bool,
) -> Option<(u32, u32, u32, u32)> {
    let mut found: Option<(u32, u32, u32, u32)> = None;
    for (x, y, pa) in a.enumerate_pixels() {
        if keep(channel_delta(pa, b.get_pixel(x, y))) {
            found = Some(match found {
                None => (x, y, x, y),
                Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
            });
        }
    }
    found
}

fn inside(rect: Rect, (x0, y0, x1, y1): (u32, u32, u32, u32)) -> bool {
    x0 >= rect.x && y0 >= rect.y && x1 < rect.x + rect.width && y1 < rect.y + rect.height
}

fn detection() {
    println!(
        "\n(b) detection, % of {TRIALS} trials with a real change above the threshold ({THRESHOLD}); covered = the true box of all changed pixels lies inside rect.grown({CROP_MARGIN}); faint = trials with pixels of delta 1..={THRESHOLD} outside that grown rect"
    );
    let cases = [
        ("1 char", Edit::Typed(1)),
        ("2 chars", Edit::Typed(2)),
        ("3 chars", Edit::Typed(3)),
        ("caret", Edit::Caret),
        ("label", Edit::Label),
        ("grey->red, equal luma", Edit::EqualLumaColour),
    ];
    for (w, h) in SIZES {
        println!("{w}x{h}  | detected | covered | faint outside");
        for (name, edit) in &cases {
            let (mut hits, mut covered, mut faint, mut real) = (0u32, 0u32, 0u32, 0u32);
            let mut rng = Rng(99);
            for trial in 0..TRIALS {
                let mut base = synth::screen(w, h, u64::from(trial));
                let mut edited = base.clone();
                apply(&mut base, &mut edited, edit, &mut rng);
                let Some(truth) = true_box(&base, &edited, |d| d > THRESHOLD) else {
                    continue;
                };
                real += 1;
                let found = Pixels::of(&DynamicImage::ImageRgba8(edited.clone())).changed_since(
                    &Pixels::of(&DynamicImage::ImageRgba8(base.clone())),
                    THRESHOLD,
                );
                if let Some(rect) = found {
                    hits += 1;
                    let grown = rect.grown(CROP_MARGIN, w, h);
                    covered += u32::from(inside(grown, truth));
                    let outside_faint = true_box(&base, &edited, |d| (1..=THRESHOLD).contains(&d))
                        .is_some_and(|faint_box| !inside(grown, faint_box));
                    faint += u32::from(outside_faint);
                }
            }
            let pct = |n: u32| 100.0 * f64::from(n) / f64::from(real.max(1));
            println!(
                "{name:<22} | {:>7.1}% | {:>6.1}% | {:>6.1}%",
                pct(hits),
                pct(covered),
                pct(faint)
            );
        }
    }
}

fn tokens(w: u32, h: u32) -> u64 {
    (u64::from(w) * u64::from(h) / 750).min(1600)
}

fn bytes() {
    println!("\n(c) bytes and tokens on a scripted sequence (full-resolution gate, PNG)");
    for (w, h) in [(1280u32, 800u32), (1920, 1080)] {
        let base = synth::screen(w, h, 5);
        let (tx, ty) = synth::text_origin(w, 4);
        let mut typed = base.clone();
        synth::typed(&mut typed, tx, ty, 3);
        let mut dialog = typed.clone();
        synth::dialog(&mut dialog);
        let mut caret = dialog.clone();
        synth::caret(&mut caret, tx + 40 * GLYPH_W, ty);
        let script = [
            ("first look", &base),
            ("nothing changed", &base),
            ("3 chars typed", &typed),
            ("dialog opened", &dialog),
            ("nothing changed", &dialog),
            ("caret blink", &caret),
        ];
        let mut gate = FrameGate::new(THRESHOLD);
        let mut last_whole = false;
        let (mut always, mut skip, mut crop) = ([0u64; 2], [0u64; 2], [0u64; 2]);
        println!(
            "{w}x{h}: step | full png | skip unchanged | skip + crop, one crop per whole   (bytes / tokens)"
        );
        for (name, frame) in script {
            let png = png_of(frame);
            let dynamic = DynamicImage::ImageRgba8(frame.clone());
            let full = (png.len() as u64, tokens(w, h));
            let changed = gate.observe(&dynamic);
            let (skipped, cropped) = match changed {
                None => ((90, 20), (90, 20)),
                Some(rect) => {
                    let part = rect.grown(CROP_MARGIN, w, h);
                    let cropped = if last_whole {
                        let cropped = crop_png(&png, part).unwrap();
                        (cropped.len() as u64, tokens(part.width, part.height))
                    } else {
                        full
                    };
                    last_whole = !last_whole;
                    (full, cropped)
                }
            };
            println!(
                "  {name:<16} | {:>8} / {:>4} | {:>8} / {:>4} | {:>8} / {:>4}",
                full.0, full.1, skipped.0, skipped.1, cropped.0, cropped.1
            );
            for (total, value) in [
                (&mut always, full),
                (&mut skip, skipped),
                (&mut crop, cropped),
            ] {
                total[0] += value.0;
                total[1] += value.1;
            }
        }
        println!(
            "  total            | {:>8} / {:>4} | {:>8} / {:>4} | {:>8} / {:>4}",
            always[0], always[1], skip[0], skip[1], crop[0], crop[1]
        );
    }
}

#[test]
#[ignore = "benchmark: run explicitly with --release --nocapture"]
fn frame_gate_numbers() {
    cost();
    detection();
    bytes();
}
