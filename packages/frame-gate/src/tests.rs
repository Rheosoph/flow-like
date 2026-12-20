use super::synth;
use image::Rgba;

use super::*;

fn fine() -> FrameGate {
    FrameGate::new(THRESHOLD)
}

#[test]
fn an_identical_frame_is_unchanged_and_the_first_is_changed_everywhere() {
    let frame = synth::dynamic(synth::screen(1280, 800, 1));
    let mut gate = fine();
    assert_eq!(gate.observe(&frame), Some(Rect::whole(1280, 800)));
    assert_eq!(gate.observe(&frame), None);
}

#[test]
fn a_dialog_is_found_with_a_rectangle_around_it() {
    let base = synth::screen(1280, 800, 1);
    let mut with_dialog = base.clone();
    synth::dialog(&mut with_dialog);
    let mut gate = fine();
    gate.observe(&synth::dynamic(base));
    let rect = gate
        .observe(&synth::dynamic(with_dialog))
        .expect("the dialog changes the frame");
    let (w, h) = (1280 / 3, 800 / 4);
    let (x, y) = (1280 / 2 - w / 2, 800 / 2 - h / 2);
    assert!(rect.x <= x && rect.y <= y);
    assert!(rect.x + rect.width >= x + w && rect.y + rect.height >= y + h);
    assert!(rect.width <= w + 20 && rect.height <= h + 20, "{rect:?}");
}

#[test]
fn small_changes_add_up_against_the_kept_baseline() {
    let shade = |value: u8| {
        let mut image = synth::screen(1280, 800, 2);
        synth::fill(
            &mut image,
            400,
            400,
            200,
            100,
            Rgba([value, value, value, 255]),
        );
        synth::dynamic(image)
    };
    let mut gate = FrameGate::new(20);
    gate.observe(&shade(250));
    assert_eq!(gate.observe(&shade(235)), None);
    let rect = gate
        .observe(&shade(220))
        .expect("30 steps from the baseline");
    assert!(rect.x <= 400 && rect.y <= 400 && rect.x + rect.width >= 600);
}

#[test]
fn a_frame_of_another_size_is_changed_everywhere() {
    let mut gate = fine();
    gate.observe(&synth::dynamic(synth::screen(1280, 800, 1)));
    assert_eq!(
        gate.observe(&synth::dynamic(synth::screen(1024, 768, 1))),
        Some(Rect::whole(1024, 768))
    );
}

#[test]
fn a_margin_stays_inside_the_frame() {
    let rect = Rect {
        x: 10,
        y: 10,
        width: 50,
        height: 20,
    };
    assert_eq!(
        rect.grown(24, 100, 60),
        Rect {
            x: 0,
            y: 0,
            width: 84,
            height: 54
        }
    );
}

#[test]
fn one_typed_character_and_a_caret_are_found_where_they_are() {
    let base = synth::screen(1920, 1080, 4);
    let (left, y) = synth::text_origin(1920, 5);
    let x = left - 16;
    for edit in [0, 1] {
        let mut edited = base.clone();
        match edit {
            0 => synth::typed(&mut edited, x, y, 1),
            _ => synth::caret(&mut edited, x, y),
        }
        let mut gate = fine();
        gate.observe(&synth::dynamic(base.clone()));
        let rect = gate
            .observe(&synth::dynamic(edited))
            .expect("a single character or caret is seen");
        assert!(
            rect.x >= x
                && rect.y >= y
                && rect.width <= synth::GLYPH_W
                && rect.height <= synth::GLYPH_H + 2
        );
    }
}

#[test]
fn a_colour_change_at_equal_luma_is_detected_and_covered() {
    let grey = image::Rgba([76, 76, 76, 255]);
    let red = image::Rgba([255, 0, 0, 255]);
    let (x, y) = synth::text_origin(1280, 3);
    let mut base = synth::screen(1280, 800, 6);
    synth::fill(&mut base, x, y, synth::GLYPH_W, synth::GLYPH_H, grey);
    let mut edited = base.clone();
    synth::fill(&mut edited, x, y, synth::GLYPH_W, synth::GLYPH_H, red);
    let mut gate = fine();
    gate.observe(&synth::dynamic(base));
    let rect = gate
        .observe(&synth::dynamic(edited))
        .expect("red on grey of the same luma is a change");
    assert_eq!(
        rect,
        Rect {
            x,
            y,
            width: synth::GLYPH_W,
            height: synth::GLYPH_H
        }
    );
}
