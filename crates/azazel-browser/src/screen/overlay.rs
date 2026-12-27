//! What the user sees while an agent has the desktop: a glow round the screen it works on, a
//! pill that says so, and the agent's own cursor. Windows only; elsewhere nothing is drawn.
//!
//! The frame (glow and pill) and the cursor are separate: either can be shown without the other,
//! and the cursor goes where the caller says, not where the system pointer is.

use std::sync::Arc;
use std::time::Duration;

// Plain code, so its tests run on every platform; only Windows draws with it.
#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(dead_code))]
mod draw;
#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(dead_code))]
mod scene;
#[cfg(windows)]
mod win;

/// A control to box in a picture: `left`, `top`, `right`, `bottom` in its pixels, and what to
/// write beside it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub struct Boxed {
    pub rect: [u32; 4],
    pub label: Option<String>,
}

/// Draws the boxes onto `picture`. Only Windows has the font, and only there are there
/// controls to box.
pub fn draw_boxes(picture: &mut image::RgbaImage, boxes: &[Boxed]) {
    #[cfg(windows)]
    {
        let ink = |place: [f32; 4]| ink(picture, place);
        let drawn = draw::boxes(picture.dimensions(), boxes, &win::text, &ink);
        for (pixel, over) in picture.pixels_mut().zip(&drawn.pixels) {
            // `over` has its colour multiplied by its alpha already.
            let under = 255 - u16::from(over[3]);
            for (channel, value) in pixel.0.iter_mut().zip(over).take(3) {
                *channel = (u16::from(*value) + u16::from(*channel) * under / 255).min(255) as u8;
            }
        }
    }
    #[cfg(not(windows))]
    let _ = (picture, boxes);
}

/// How many pixels of `place` differ from the one to their left, as those of text do.
#[cfg(windows)]
fn ink(picture: &image::RgbaImage, place: [f32; 4]) -> f32 {
    let [left, top, right, bottom] = place.map(|side| side.max(0.0) as u32);
    let light = |x: u32, y: u32| {
        let [r, g, b, _] = picture.get_pixel(x, y).0.map(i32::from);
        (r + 2 * g + b) / 4
    };
    let rows = top..bottom.min(picture.height());
    rows.flat_map(|y| (left.max(1)..right.min(picture.width())).map(move |x| (x, y)))
        .filter(|&(x, y)| (light(x, y) - light(x - 1, y)).abs() > 40)
        .count() as f32
}

/// A point on the desktop, in the units input events use.
pub type Point = (i32, i32);

/// One thing to show.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum Cue {
    /// The glow and the pill, on the monitor that holds this point; without one, on the monitor
    /// of the window in front, which is where the keys go.
    Frame(Option<Point>),
    /// The agent's cursor with its name, its tip at this point.
    Cursor { at: Point, name: String },
    /// A button went down at the cursor.
    Click,
    /// The button is being held, or was let go.
    Drag(bool),
    /// Keys are going out: what to say about it.
    Keys(String),
    /// Take the cursor away and keep the rest: the window it pointed into is covered there.
    NoCursor,
    /// Fade everything out.
    Hide,
}

pub trait Overlay: Send + Sync {
    /// Shows `cue`. Returns at once and never fails: what cannot be drawn is logged.
    fn cue(&self, cue: Cue);

    /// Whether cues end up on a screen: without that there is no cursor to move and no reason
    /// to ask where the pointer is.
    fn draws(&self) -> bool {
        false
    }

    /// Takes the overlay off the screen until the returned guard is dropped, where it cannot be
    /// kept out of captures otherwise. `None` when nothing needs to be done.
    fn conceal(&self) -> Option<Box<dyn Send + '_>> {
        None
    }
}

/// No overlay: `[screen] overlay = false`, and every platform but Windows.
pub struct NoOverlay;

impl Overlay for NoOverlay {
    fn cue(&self, _: Cue) {}
}

/// The overlay of this platform. Nothing is created until the first cue.
pub fn start(enabled: bool) -> Arc<dyn Overlay> {
    #[cfg(windows)]
    if enabled {
        return Arc::new(win::WindowsOverlay::default());
    }
    // shortcut: nothing is drawn on macOS and Linux; upgrade when a click-through window kept out
    // of captures (NSWindow with `sharingType = none`; an X11 override-redirect or layer-shell
    // surface) is written for them
    let _ = enabled;
    Arc::new(NoOverlay)
}

const SHORTEST_GLIDE: Duration = Duration::from_millis(150);
const LONGEST_GLIDE: Duration = Duration::from_millis(250);
/// The distance from which a glide takes the longest time.
const FAR: f64 = 1500.0;

/// How long the drawn cursor takes from `from` to `to`; nothing when it is there already.
pub fn glide_time(from: Point, to: Point) -> Duration {
    let distance = f64::from(to.0 - from.0).hypot(f64::from(to.1 - from.1));
    if distance < 3.0 {
        return Duration::ZERO;
    }
    SHORTEST_GLIDE + (LONGEST_GLIDE - SHORTEST_GLIDE).mul_f64((distance / FAR).min(1.0))
}

/// Where the cursor is after the part `t` (0 to 1) of its glide: slow, fast, slow (cubic).
pub fn glide_point(from: Point, to: Point, t: f64) -> Point {
    let t = t.clamp(0.0, 1.0);
    let eased = if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    };
    let along = |a: i32, b: i32| (f64::from(a) + f64::from(b - a) * eased).round() as i32;
    (along(from.0, to.0), along(from.1, to.1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_glide_is_longer_for_farther_targets_within_its_bounds() {
        assert_eq!(glide_time((10, 10), (11, 11)), Duration::ZERO);
        let near = glide_time((0, 0), (30, 0));
        let middle = glide_time((0, 0), (750, 0));
        assert!(near >= SHORTEST_GLIDE && near < middle);
        assert_eq!(middle, Duration::from_millis(200));
        assert_eq!(glide_time((-3000, -500), (3000, 900)), LONGEST_GLIDE);
    }

    #[test]
    fn a_glide_eases_from_its_start_to_exactly_its_target() {
        // Across monitors left of and above the primary one.
        let (from, to) = ((-1900, -300), (400, 700));
        assert_eq!(glide_point(from, to, 0.0), from);
        assert_eq!(glide_point(from, to, 1.0), to);
        assert_eq!(glide_point(from, to, 7.0), to);
        assert_eq!(glide_point(from, to, 0.5), (-750, 200));
        // Slow at the ends: a tenth of the time covers far less than a tenth of the way.
        assert!(glide_point((0, 0), (1000, 0), 0.1).0 < 10);
        assert!(glide_point((0, 0), (1000, 0), 0.9).0 > 990);
        let mut last = 0;
        for step in 0..=20 {
            let x = glide_point((0, 0), (1000, 0), f64::from(step) / 20.0).0;
            assert!(x >= last, "{x} after {last}");
            last = x;
        }
    }
}
