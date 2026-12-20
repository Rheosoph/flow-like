use std::time::{Duration, Instant};

use flow_like_frame_gate::{Pixels, synth};

use super::*;

#[test]
fn a_gated_picture_is_skipped_only_while_it_matches_and_is_fresh() {
    let pictures = DeliveredPictures::default();
    let frame = synth::dynamic(synth::screen(640, 400, 1));
    let pixels = Pixels::of(&frame);
    let now = Instant::now();
    assert_eq!(pictures.verdict("s", "a", &pixels, now), Verdict::Fresh);
    pictures.delivered("s", "a", pixels.clone(), now, true);
    assert_eq!(
        pictures.verdict("s", "a", &pixels, now + Duration::from_secs(5)),
        Verdict::Unchanged {
            age: Duration::from_secs(5)
        }
    );
    assert_eq!(pictures.verdict("s", "b", &pixels, now), Verdict::Fresh);
    assert_eq!(
        pictures.verdict("s", "a", &pixels, now + MAX_AGE + Duration::from_secs(1)),
        Verdict::Fresh
    );
    pictures.forget("s");
    assert_eq!(pictures.verdict("s", "a", &pixels, now), Verdict::Fresh);
}

#[test]
fn a_slot_older_than_max_age_is_dropped_not_kept() {
    let pictures = DeliveredPictures::default();
    let pixels = Pixels::of(&synth::dynamic(synth::screen(320, 200, 1)));
    let now = Instant::now();
    pictures.delivered("a", "t", pixels.clone(), now, true);
    pictures.delivered("b", "t", pixels.clone(), now + MAX_AGE, true);
    assert_eq!(pictures.held(), 2);
    pictures.delivered(
        "c",
        "t",
        pixels.clone(),
        now + MAX_AGE + Duration::from_secs(1),
        true,
    );
    assert_eq!(pictures.held(), 2, "a is gone, b and c stay");
    assert_eq!(
        pictures.verdict(
            "b",
            "t",
            &pixels,
            now + 2 * MAX_AGE + Duration::from_secs(5)
        ),
        Verdict::Fresh
    );
    assert_eq!(
        pictures.held(),
        0,
        "an expired slot is removed by the next verdict"
    );
}

const SINCE: PictureWish = PictureWish {
    since_last: true,
    crop: true,
};
const PLAIN: PictureWish = PictureWish {
    since_last: false,
    crop: false,
};

fn typed_png(chars: u32) -> Vec<u8> {
    let mut frame = synth::screen(640, 400, 1);
    if chars > 0 {
        synth::typed(&mut frame, 10, 60, chars);
    }
    synth::png(&frame)
}

#[test]
fn a_session_that_never_asks_holds_no_slot_and_decodes_nothing() {
    let pictures = DeliveredPictures::default();
    let at = Instant::now();
    let png = typed_png(0);
    assert!(matches!(
        pictures.gate("s", "a", &png, PLAIN, at),
        Picture::Whole
    ));
    assert!(!pictures.armed());
    assert_eq!(pictures.held(), 0);
}

#[test]
fn the_first_since_last_is_whole_and_the_second_can_be_skipped() {
    let pictures = DeliveredPictures::default();
    let at = Instant::now();
    let png = typed_png(0);
    assert!(matches!(
        pictures.gate("s", "a", &png, SINCE, at),
        Picture::Whole
    ));
    assert_eq!(pictures.held(), 1);
    assert!(matches!(
        pictures.gate("s", "a", &png, SINCE, at),
        Picture::Skip(_)
    ));
}

#[test]
fn a_second_change_in_a_row_is_whole_and_a_skip_does_not_count() {
    let pictures = DeliveredPictures::default();
    let at = Instant::now();
    let (zero, one, two) = (typed_png(0), typed_png(1), typed_png(3));
    pictures.gate("s", "a", &zero, SINCE, at);
    assert!(matches!(
        pictures.gate("s", "a", &zero, SINCE, at),
        Picture::Skip(_)
    ));
    assert!(matches!(
        pictures.gate("s", "a", &one, SINCE, at),
        Picture::Part(_)
    ));
    assert!(matches!(
        pictures.gate("s", "a", &two, SINCE, at),
        Picture::Whole
    ));
    assert!(matches!(
        pictures.gate("s", "a", &two, SINCE, at),
        Picture::Skip(_)
    ));
    assert!(matches!(
        pictures.gate("s", "a", &one, SINCE, at),
        Picture::Part(_)
    ));
}
