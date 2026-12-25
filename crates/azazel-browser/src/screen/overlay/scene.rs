//! What the overlay shows at a moment, and where on the desktop: the timing of its fades and
//! cues, and the arithmetic of monitors and scales. No window is involved.

use std::time::{Duration, Instant};

use super::{Cue, Point};

const FADE_IN: Duration = Duration::from_millis(140);
const FADE_OUT: Duration = Duration::from_millis(240);
const RIPPLE: Duration = Duration::from_millis(450);
/// How long the note about keys stays after they were sent.
const KEYS: Duration = Duration::from_millis(900);
/// Without any cue for this long the overlay goes: a run that failed ends without telling.
const LINGER: Duration = Duration::from_secs(120);
/// Between the frames of an animation.
const FRAME: Duration = Duration::from_millis(15);
/// From the top of the monitor to the pill.
const PILL_GAP: f32 = 12.0;

#[derive(Default)]
pub struct Scene {
    /// Where the frame was asked for; `Some(None)` is the window in front.
    pub frame: Option<Option<Point>>,
    pub cursor: Option<(Point, String)>,
    pub drag: bool,
    ripple: Option<Instant>,
    keys: Option<(String, Instant)>,
    visible: bool,
    /// When the last fade began, and how opaque the overlay was then.
    fade: Option<(Instant, f32)>,
    last: Option<Instant>,
}

impl Scene {
    pub fn apply(&mut self, cue: Cue, now: Instant) {
        if cue == Cue::Hide {
            self.hide(now);
            return;
        }
        if self.gone(now) {
            *self = Scene::default();
        }
        self.last = Some(now);
        // A click or a note about keys does not bring back what is fading out.
        let shows = matches!(cue, Cue::Frame(_) | Cue::Cursor { .. });
        match cue {
            Cue::Frame(at) => self.frame = Some(at),
            Cue::Cursor { at, name } => self.cursor = Some((at, name)),
            Cue::Click => self.ripple = Some(now),
            Cue::NoCursor => self.cursor = None,
            Cue::Drag(drag) => self.drag = drag,
            Cue::Keys(keys) => self.keys = Some((keys, now)),
            Cue::Hide => {}
        }
        if shows && !self.visible {
            // Shown again while still fading out: a drag that was cut short is over.
            self.drag = false;
            self.fade = Some((now, self.alpha(now)));
            self.visible = true;
        }
    }

    fn hide(&mut self, now: Instant) {
        if self.visible {
            self.fade = Some((now, self.alpha(now)));
            self.visible = false;
        }
    }

    /// Hides what has been shown for long without news.
    pub fn expire(&mut self, now: Instant) {
        if self.last.is_some_and(|last| now >= last + LINGER) {
            self.hide(now);
        }
    }

    /// How opaque everything is, 0 to 1.
    pub fn alpha(&self, now: Instant) -> f32 {
        let Some((since, from)) = self.fade else {
            return 0.0;
        };
        let elapsed = now.saturating_duration_since(since).as_secs_f32();
        if self.visible {
            (from + elapsed / FADE_IN.as_secs_f32()).min(1.0)
        } else {
            (from - elapsed / FADE_OUT.as_secs_f32()).max(0.0)
        }
    }

    /// Nothing is shown, and no windows are needed.
    pub fn gone(&self, now: Instant) -> bool {
        !self.visible && self.alpha(now) <= 0.0
    }

    pub fn ripple(&self, now: Instant) -> Option<f32> {
        let since = now.saturating_duration_since(self.ripple?);
        (since < RIPPLE).then(|| since.as_secs_f32() / RIPPLE.as_secs_f32())
    }

    pub fn keys(&self, now: Instant) -> Option<&str> {
        let (keys, since) = self.keys.as_ref()?;
        (now.saturating_duration_since(*since) < KEYS).then_some(keys)
    }

    /// How long nothing changes by itself; `None` while nothing ever will.
    pub fn next_wake(&self, now: Instant) -> Option<Duration> {
        if self.gone(now) {
            return None;
        }
        let fading = !self.visible || self.alpha(now) < 1.0;
        if fading || self.ripple(now).is_some() {
            return Some(FRAME);
        }
        let ends = [
            self.keys(now)
                .and(self.keys.as_ref())
                .map(|(_, since)| *since + KEYS),
            self.last.map(|last| last + LINGER),
        ];
        ends.into_iter()
            .flatten()
            .min()
            .map(|end| end.saturating_duration_since(now).max(Duration::from_millis(1)))
    }
}

/// One monitor: its place on the desktop and how much Windows scales what is on it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Screen {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    pub scale: f32,
}

impl Screen {
    /// How far `point` is outside this monitor, squared; 0 when on it.
    fn distance(&self, point: Point) -> i64 {
        let out = |value: i32, start: i32, length: i32| {
            let (value, start) = (i64::from(value), i64::from(start));
            (start - value)
                .max(value - (start + i64::from(length) - 1))
                .max(0)
        };
        let (x, y) = (
            out(point.0, self.left, self.width),
            out(point.1, self.top, self.height),
        );
        x * x + y * y
    }

    /// The four strips of the glow, `[left, top, width, height]` within the monitor.
    pub fn strips(&self, thickness: u32) -> [[u32; 4]; 4] {
        let (width, height) = (self.width.max(0) as u32, self.height.max(0) as u32);
        let across = thickness.min(width / 2);
        let down = thickness.min(height / 2);
        let between = height - 2 * down;
        [
            [0, 0, width, down],
            [0, height - down, width, down],
            [0, down, across, between],
            [width - across, down, across, between],
        ]
    }

    /// Where the top-left corner of a pill bitmap goes: centred at the top, its own shadow
    /// `margin` not counted.
    pub fn pill_at(&self, width: u32, margin: i32) -> Point {
        (
            self.left + (self.width - width as i32) / 2,
            self.top + (PILL_GAP * self.scale).round() as i32 - margin,
        )
    }

    /// Which sides of a cursor at `point` have too little room for its labels.
    pub fn flip(&self, point: Point) -> (bool, bool) {
        let near = |logical: f32| (logical * self.scale) as i32;
        (
            point.0 > self.left + self.width - near(200.0),
            point.1 > self.top + self.height - near(56.0),
        )
    }
}

/// The monitor that holds `point`, else the nearest one.
pub fn screen_of(screens: &[Screen], point: Point) -> Option<Screen> {
    screens
        .iter()
        .copied()
        .min_by_key(|screen| screen.distance(point))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn screen(left: i32, top: i32, width: i32, height: i32, scale: f32) -> Screen {
        Screen {
            left,
            top,
            width,
            height,
            scale,
        }
    }

    #[test]
    fn the_monitor_is_the_one_under_the_point_also_left_of_and_above_the_primary() {
        let primary = screen(0, 0, 2560, 1440, 1.5);
        let left = screen(-1920, -200, 1920, 1080, 1.0);
        let screens = [primary, left];
        assert_eq!(screen_of(&screens, (10, 10)), Some(primary));
        assert_eq!(screen_of(&screens, (-1, 0)), Some(left));
        assert_eq!(screen_of(&screens, (-1920, -200)), Some(left));
        assert_eq!(screen_of(&screens, (2559, 1439)), Some(primary));
        // Off every monitor: the nearest.
        assert_eq!(screen_of(&screens, (-1500, 1100)), Some(left));
        assert_eq!(screen_of(&screens, (3000, 100)), Some(primary));
        assert_eq!(screen_of(&[], (0, 0)), None);
    }

    #[test]
    fn strips_cover_the_edges_without_overlap_and_the_pill_is_centred() {
        let monitor = screen(-1920, -200, 1920, 1080, 1.5);
        assert_eq!(
            monitor.strips(42),
            [
                [0, 0, 1920, 42],
                [0, 1038, 1920, 42],
                [0, 42, 42, 996],
                [1878, 42, 42, 996]
            ]
        );
        assert_eq!(monitor.pill_at(400, 21), (-1920 + 760, -200 + 18 - 21));
        assert_eq!(monitor.flip((-1000, 100)), (false, false));
        assert_eq!(monitor.flip((-10, 870)), (true, true));
    }

    fn cursor() -> Cue {
        Cue::Cursor {
            at: (1, 2),
            name: "azazel".to_string(),
        }
    }

    #[test]
    fn it_animates_only_while_something_changes() {
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        let mut scene = Scene::default();
        assert!(scene.gone(start) && scene.next_wake(start).is_none());

        scene.apply(Cue::Frame(None), start);
        scene.apply(cursor(), start);
        assert_eq!(scene.next_wake(start), Some(FRAME));
        // Faded in, nothing moves: the only thing left to wait for is the linger.
        assert_eq!(scene.alpha(after(200)), 1.0);
        assert!(scene.next_wake(after(200)).unwrap() > Duration::from_secs(60));

        scene.apply(Cue::Click, after(1000));
        assert_eq!(scene.next_wake(after(1100)), Some(FRAME));
        assert!(scene.ripple(after(1500)).is_none());

        scene.apply(Cue::Keys("typing".to_string()), after(2000));
        // Asleep until the note goes, not ticking.
        assert_eq!(scene.next_wake(after(2100)), Some(Duration::from_millis(800)));
        assert_eq!(scene.keys(after(2900)), None);
    }

    #[test]
    fn hiding_fades_out_and_the_next_cue_starts_afresh() {
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        let mut scene = Scene::default();
        scene.apply(Cue::Frame(Some((5, 5))), start);
        scene.apply(cursor(), start);
        scene.apply(Cue::Drag(true), start);
        scene.apply(Cue::Hide, after(500));
        scene.apply(Cue::Drag(false), after(550));
        let half = scene.alpha(after(620));
        assert!(half > 0.4 && half < 0.6, "{half}");
        assert!(scene.gone(after(800)) && scene.next_wake(after(800)).is_none());

        // Only the frame this time: the old cursor and drag do not come back.
        scene.apply(Cue::Frame(None), after(900));
        assert!(scene.cursor.is_none() && !scene.drag);
        assert!(!scene.gone(after(950)));

        // Cues that show nothing of their own never bring the overlay up.
        let mut empty = Scene::default();
        empty.apply(Cue::Click, start);
        assert!(empty.gone(after(50)));
        empty.apply(Cue::Hide, start);
        assert!(empty.gone(after(50)));
    }

    #[test]
    fn it_goes_by_itself_when_nothing_more_is_heard() {
        let start = Instant::now();
        let mut scene = Scene::default();
        scene.apply(Cue::Frame(None), start);
        scene.expire(start + LINGER - Duration::from_secs(1));
        assert_eq!(scene.alpha(start + LINGER - Duration::from_secs(1)), 1.0);
        scene.expire(start + LINGER);
        assert!(scene.gone(start + LINGER + FADE_OUT));
    }
}
