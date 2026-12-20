//! Gated screenshots: a screenshot call sends no picture when the screen looks the same as in the
//! last picture the bot got in this session, and can send only the part that changed. The gate
//! itself is [`flow_like_frame_gate`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub use flow_like_frame_gate::Rect;
use flow_like_frame_gate::{CROP_MARGIN, Pixels, THRESHOLD, crop_png};
use flow_like_types::image::GenericImageView;
use serde_json::json;

use crate::env::ToolEnv;
use crate::outcome::{ToolImage, ToolOutput};

#[cfg(test)]
mod tests;

/// The longest an "unchanged" answer may refer back to a picture: a host can drop old pictures
/// from the conversation, so after this a full picture is sent again.
pub const MAX_AGE: Duration = Duration::from_secs(90);
const GATE_KEY: &str = "frame_gate";
/// The session entry lives as long as a baseline can be used, and every call refreshes it.
const GATE_TTL: Duration = MAX_AGE;

/// What a screenshot call does with the picture it just took.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Nothing usable to compare with: send the whole picture.
    Fresh,
    Unchanged {
        age: Duration,
    },
    Changed(Rect),
}

struct Delivered {
    pixels: Pixels,
    tag: String,
    at: Instant,
    whole: bool,
}

/// The last picture each surface (`browser`, `computer`) gave the bot in this session.
#[derive(Default)]
pub struct DeliveredPictures {
    armed: AtomicBool,
    slots: Mutex<HashMap<&'static str, Delivered>>,
}

impl DeliveredPictures {
    fn lock(&self) -> MutexGuard<'_, HashMap<&'static str, Delivered>> {
        self.slots.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `tag` names what the picture shows (the page address); a different one is always fresh.
    pub fn verdict(&self, surface: &'static str, tag: &str, now: &Pixels, at: Instant) -> Verdict {
        let mut slots = self.lock();
        slots.retain(|_, slot| at.saturating_duration_since(slot.at) <= MAX_AGE);
        let Some(last) = slots.get(surface) else {
            return Verdict::Fresh;
        };
        let age = at.saturating_duration_since(last.at);
        if last.tag != tag || last.pixels.size() != now.size() {
            return Verdict::Fresh;
        }
        match now.changed_since(&last.pixels, THRESHOLD) {
            Some(rect) => Verdict::Changed(rect),
            None => Verdict::Unchanged { age },
        }
    }

    #[cfg(test)]
    fn held(&self) -> usize {
        self.lock().len()
    }

    pub fn forget(&self, surface: &'static str) {
        self.lock().remove(surface);
    }

    /// True once the session has asked for `since_last`; until then nothing is decoded or kept.
    pub fn armed(&self) -> bool {
        self.armed.load(Ordering::Relaxed)
    }

    pub fn arm(&self) {
        self.armed.store(true, Ordering::Relaxed);
    }

    /// A part is only sent when the previous picture delivered for the surface was whole, so a
    /// chain of crops never outlives the whole picture the host still keeps.
    fn last_was_whole(&self, surface: &'static str) -> bool {
        self.lock().get(surface).is_some_and(|slot| slot.whole)
    }

    pub fn delivered(
        &self,
        surface: &'static str,
        tag: &str,
        pixels: Pixels,
        at: Instant,
        whole: bool,
    ) {
        let mut slots = self.lock();
        slots.retain(|_, slot| at.saturating_duration_since(slot.at) <= MAX_AGE);
        slots.insert(
            surface,
            Delivered {
                pixels,
                tag: tag.to_string(),
                at,
                whole,
            },
        );
    }
}

fn pictures_of(env: &dyn ToolEnv) -> Arc<DeliveredPictures> {
    let Some(sessions) = env.sessions() else {
        return Arc::new(DeliveredPictures::default());
    };
    let pictures = sessions
        .get(GATE_KEY)
        .and_then(|value| value.downcast::<DeliveredPictures>().ok())
        .unwrap_or_default();
    sessions.put(GATE_KEY, pictures.clone(), GATE_TTL);
    pictures
}

/// Forgets what the bot last saw of `surface`: a picture it received some other way (an
/// action's result) may differ, so the next screenshot is sent whole.
pub fn forget(env: &dyn ToolEnv, surface: &'static str) {
    pictures_of(env).forget(surface);
}

/// How a screenshot call asks for its picture.
#[derive(Debug, Clone, Copy, Default)]
pub struct PictureWish {
    /// The bot says its last picture of this surface is still visible to it.
    pub since_last: bool,
    /// With `since_last`: only the changed part.
    pub crop: bool,
}

pub enum Picture {
    /// Send the clean capture as it is.
    Whole,
    /// Nothing changed; say this instead of sending a picture.
    Skip(String),
    /// Send only this part of the capture.
    Part(Rect),
}

/// Decides what to send for `png` and remembers it as the last picture the bot got, unless it
/// is skipped. Never fails: a picture that cannot be read is sent whole. A session that has
/// never asked for `since_last` is not decoded and keeps no baseline.
pub fn gate_picture(
    env: &dyn ToolEnv,
    surface: &'static str,
    tag: &str,
    png: &[u8],
    wish: PictureWish,
) -> Picture {
    let pictures = pictures_of(env);
    pictures.gate(surface, tag, png, wish, Instant::now())
}

impl DeliveredPictures {
    fn gate(
        &self,
        surface: &'static str,
        tag: &str,
        png: &[u8],
        wish: PictureWish,
        at: Instant,
    ) -> Picture {
        if !self.armed() && !wish.since_last {
            return Picture::Whole;
        }
        let Ok(image) = flow_like_types::image::load_from_memory(png) else {
            return Picture::Whole;
        };
        let now = Pixels::of(&image);
        let first_ask = wish.since_last && !self.armed();
        self.arm();
        let verdict = if wish.since_last && !first_ask {
            self.verdict(surface, tag, &now, at)
        } else {
            Verdict::Fresh
        };
        let (width, height) = image.dimensions();
        match verdict {
            Verdict::Unchanged { age } => Picture::Skip(format!(
                "Nothing changed since your last screenshot {}s ago; no picture sent. Leave out since_last to get the picture again.",
                age.as_secs()
            )),
            Verdict::Changed(rect) if wish.crop && self.last_was_whole(surface) => {
                self.delivered(surface, tag, now, at, false);
                Picture::Part(rect.grown(CROP_MARGIN, width, height))
            }
            Verdict::Changed(_) | Verdict::Fresh => {
                self.delivered(surface, tag, now, at, true);
                Picture::Whole
            }
        }
    }
}

/// Puts a cropped picture in `output` in place of the whole one; the offsets say where it sits
/// in the full capture.
pub fn push_part(output: &mut ToolOutput, label: &str, png: &[u8], rect: Rect) -> bool {
    let Some(part) = crop_png(png, rect) else {
        return false;
    };
    output.result["crop"] = json!({
        "x": rect.x,
        "y": rect.y,
        "width": rect.width,
        "height": rect.height,
        "note": "Only the part that changed is shown; add x and y to its pixels for positions in the full capture.",
    });
    output.images.push(ToolImage {
        label: format!("{label} (changed part)"),
        mime: "image/png".into(),
        data: flow_like_types::Bytes::from(part),
    });
    true
}
