//! The overlay's pictures, drawn into memory: no window is involved, so they can be looked at
//! and tested without a desktop. Sizes are in logical pixels, times the monitor's scale.

use super::Boxed;

/// The accent and its darker partner: the bright one reads on dark backgrounds, the deep one on
/// light ones, and they are drawn side by side.
const ACCENT: Rgb = [0x15, 0xBA, 0x81];
const ACCENT_DEEP: Rgb = [0x00, 0x7F, 0x51];
const WHITE: Rgb = [0xFF, 0xFF, 0xFF];
const SURFACE: Rgb = [0x14, 0x17, 0x16];
const SHADE: Rgb = [0, 0, 0];

type Rgb = [u8; 3];

/// How far the glow reaches into the screen.
const GLOW: f32 = 28.0;
/// The arrow, its tip at the origin: the shape of the system pointer, larger, so that the system
/// pointer lies inside it.
const ARROW: [(f32, f32); 7] = [
    (0.0, 0.0),
    (0.0, 23.0),
    (5.4, 18.0),
    (9.2, 26.4),
    (14.0, 24.3),
    (10.3, 16.2),
    (17.4, 15.8),
];
/// Longer names and key combinations are cut.
const MAX_LABEL: usize = 24;

/// Pixels as RGBA with the colour already multiplied by the alpha, row by row from the top.
pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<[u8; 4]>,
}

/// How much of each pixel a line of text covers.
#[derive(Clone)]
pub struct Mask {
    pub width: u32,
    pub height: u32,
    pub coverage: Vec<u8>,
}

/// Renders a line of text `size` pixels high; `true` for the semibold face.
pub type Text<'a> = &'a dyn Fn(&str, f32, bool) -> Mask;

impl Bitmap {
    pub fn new(width: u32, height: u32) -> Bitmap {
        Bitmap {
            width,
            height,
            pixels: vec![[0; 4]; width as usize * height as usize],
        }
    }

    /// Puts `color` over the pixel with opacity `alpha`.
    fn blend(&mut self, x: u32, y: u32, color: Rgb, alpha: f32) {
        let alpha = alpha.clamp(0.0, 1.0);
        if alpha <= 0.0 || x >= self.width || y >= self.height {
            return;
        }
        let pixel = &mut self.pixels[(y * self.width + x) as usize];
        let source = [
            f32::from(color[0]),
            f32::from(color[1]),
            f32::from(color[2]),
            255.0,
        ];
        for (channel, value) in pixel.iter_mut().zip(source) {
            *channel = (value * alpha + f32::from(*channel) * (1.0 - alpha)).round() as u8;
        }
    }

    /// Paints every pixel of the box with the opacity `opacity` gives for its centre.
    fn paint(&mut self, within: [f32; 4], color: Rgb, opacity: impl Fn(f32, f32) -> f32) {
        let [left, top, right, bottom] = within;
        let columns = left.floor().max(0.0) as u32..(right.ceil().max(0.0) as u32).min(self.width);
        for y in top.floor().max(0.0) as u32..(bottom.ceil().max(0.0) as u32).min(self.height) {
            for x in columns.clone() {
                self.blend(x, y, color, opacity(x as f32 + 0.5, y as f32 + 0.5));
            }
        }
    }

    /// Fills the shape whose signed distance (negative inside) is `distance`, smoothing its edge.
    fn fill(&mut self, within: [f32; 4], color: Rgb, alpha: f32, distance: impl Fn(f32, f32) -> f32) {
        self.paint(within, color, |x, y| {
            alpha * (0.5 - distance(x, y)).clamp(0.0, 1.0)
        });
    }

    /// A soft shadow of the shape, `reach` wide.
    fn shadow(&mut self, within: [f32; 4], reach: f32, alpha: f32, distance: impl Fn(f32, f32) -> f32) {
        let grown = [
            within[0] - reach,
            within[1] - reach,
            within[2] + reach,
            within[3] + reach,
        ];
        self.paint(grown, SHADE, |x, y| {
            let out = (distance(x, y) / reach).clamp(0.0, 1.0);
            alpha * (1.0 - out) * (1.0 - out)
        });
    }

    fn text(&mut self, mask: &Mask, left: f32, top: f32, color: Rgb, alpha: f32) {
        let (left, top) = (left.round() as i64, top.round() as i64);
        for y in 0..mask.height {
            for x in 0..mask.width {
                let coverage = f32::from(mask.coverage[(y * mask.width + x) as usize]) / 255.0;
                let (x, y) = (left + i64::from(x), top + i64::from(y));
                if coverage > 0.0 && x >= 0 && y >= 0 {
                    self.blend(x as u32, y as u32, color, coverage * alpha);
                }
            }
        }
    }
}

/// The signed distance from `x`,`y` to the box with rounded corners.
fn rounded(rect: [f32; 4], radius: f32) -> impl Fn(f32, f32) -> f32 {
    let [left, top, right, bottom] = rect;
    move |x, y| {
        let dx = (x - (left + right) / 2.0).abs() - (right - left) / 2.0 + radius;
        let dy = (y - (top + bottom) / 2.0).abs() - (bottom - top) / 2.0 + radius;
        dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - radius
    }
}

fn circle(cx: f32, cy: f32, radius: f32) -> impl Fn(f32, f32) -> f32 {
    move |x, y| (x - cx).hypot(y - cy) - radius
}

/// The signed distance to a closed polygon.
fn polygon(points: &[(f32, f32)]) -> impl Fn(f32, f32) -> f32 {
    move |x, y| {
        let mut nearest = f32::MAX;
        let mut sign = 1.0;
        let mut previous = points[points.len() - 1];
        for &point in points {
            let (ex, ey) = (previous.0 - point.0, previous.1 - point.1);
            let (wx, wy) = (x - point.0, y - point.1);
            let along = ((wx * ex + wy * ey) / (ex * ex + ey * ey)).clamp(0.0, 1.0);
            nearest = nearest.min((wx - ex * along).hypot(wy - ey * along));
            let crosses = [y >= point.1, y < previous.1, ex * wy > ey * wx];
            if crosses.iter().all(|&c| c) || !crosses.iter().any(|&c| c) {
                sign = -sign;
            }
            previous = point;
        }
        sign * nearest
    }
}

/// How thick the strips of the glow are on a monitor of this scale.
pub fn glow_width(scale: f32) -> u32 {
    (GLOW * scale).round() as u32
}

/// The part `[left, top, width, height]` of the glow round a `screen` of this size. The strips
/// along the four edges are cut from the same picture, so they join without a seam.
pub fn glow(screen: (u32, u32), part: [u32; 4], scale: f32) -> Bitmap {
    let [left, top, width, height] = part;
    let mut bitmap = Bitmap::new(width, height);
    let reach = glow_width(scale) as f32;
    for y in 0..height {
        for x in 0..width {
            let (sx, sy) = ((left + x) as f32 + 0.5, (top + y) as f32 + 0.5);
            let across = sx.min(screen.0 as f32 - sx);
            let down = sy.min(screen.1 as f32 - sy);
            // The line runs square along the edge. The soft glow blends the two edges of a corner
            // (a smooth minimum), so that it turns round it without a crease.
            let edge = across.min(down);
            let near = (reach - (across - down).abs()).max(0.0) / reach;
            let depth = (edge - near * near * reach / 4.0).max(0.0);
            let fade = (1.0 - depth / reach).clamp(0.0, 1.0);
            bitmap.blend(x, y, ACCENT, 0.58 * fade.powf(2.4));
            bitmap.blend(x, y, ACCENT, (3.5 * scale + 0.5 - edge).clamp(0.0, 1.0));
            bitmap.blend(x, y, ACCENT_DEEP, (1.5 * scale + 0.5 - edge).clamp(0.0, 1.0));
        }
    }
    bitmap
}

/// Boxes round controls, each with its label in a tag beside it, on a clear picture of `size`.
/// `ink` tells how much of what is in a place would be lost under a tag.
pub fn boxes(size: (u32, u32), marks: &[Boxed], text: Text<'_>, ink: &dyn Fn([f32; 4]) -> f32) -> Bitmap {
    let mut bitmap = Bitmap::new(size.0, size.1);
    // Green beside white, so that a box shows on light and on dark.
    for mark in marks {
        let rect = edges(mark.rect);
        let line = |inset: f32| {
            let shape = rounded(
                [rect[0] + inset, rect[1] + inset, rect[2] - inset, rect[3] - inset],
                0.0,
            );
            move |x: f32, y: f32| (shape(x, y) + 0.5).abs() - 0.5
        };
        bitmap.fill(rect, ACCENT_DEEP, 1.0, line(0.0));
        bitmap.fill(rect, WHITE, 0.8, line(1.0));
    }
    let mut tags: Vec<[f32; 4]> = Vec::new();
    for (at, mark) in marks.iter().enumerate() {
        let Some(label) = &mark.label else { continue };
        let mask = text(label, 11.0, true);
        let needs = (mask.width as f32 + 4.0, mask.height as f32);
        let tag = tag_place(size, marks, at, needs, &tags, ink);
        let shape = rounded(tag, 3.0);
        bitmap.fill(tag, SURFACE, 0.92, &shape);
        bitmap.fill(tag, ACCENT, 1.0, |x, y| (shape(x, y) + 0.5).abs() - 0.5);
        bitmap.text(&mask, tag[0] + 2.0, tag[1], WHITE, 1.0);
        tags.push(tag);
    }
    bitmap
}

fn edges(rect: [u32; 4]) -> [f32; 4] {
    rect.map(|side| side as f32)
}

/// The area two rectangles have in common.
fn shared(a: [f32; 4], b: [f32; 4]) -> f32 {
    (a[2].min(b[2]) - a[0].max(b[0])).max(0.0) * (a[3].min(b[3]) - a[1].max(b[1])).max(0.0)
}

/// Where the tag of mark `at` hides least: text and other tags count most, then controls not
/// much larger than it, its own the least of them, since a tag in it is not taken for another's.
fn tag_place(
    size: (u32, u32),
    marks: &[Boxed],
    at: usize,
    (wide, tall): (f32, f32),
    tags: &[[f32; 4]],
    ink: &dyn Fn([f32; 4]) -> f32,
) -> [f32; 4] {
    let [left, top, right, bottom] = edges(marks[at].rect);
    let room = (size.0 as f32 - wide, size.1 as f32 - tall);
    // Above, below, right and left of it, then inside: at its right end, one tag further in (for
    // rows lower than a tag), and at its left end.
    let places = [
        (left, top - tall),
        (left, bottom),
        (right, top),
        (left - wide, top),
        (right - wide - 1.0, top),
        (right - 2.0 * wide - 2.0, top),
        (left, top),
    ]
    .map(|(x, y)| {
        let (x, y) = (x.min(room.0).max(0.0), y.min(room.1).max(0.0));
        [x, y, x + wide, y + tall]
    });
    let cost = |place: [f32; 4]| {
        let hidden: f32 = marks
            .iter()
            .enumerate()
            .map(|(other, mark)| (other, edges(mark.rect)))
            .filter(|(_, r)| (r[2] - r[0]) * (r[3] - r[1]) < 20.0 * wide * tall)
            .map(|(other, r)| shared(place, r) * if other == at { 0.1 } else { 0.4 })
            .sum();
        hidden + 4.0 * ink(place) + 4.0 * tags.iter().map(|tag| shared(place, *tag)).sum::<f32>()
    };
    let mut best = (cost(places[0]), places[0]);
    for place in &places[1..] {
        let cost = cost(*place);
        if cost < best.0 {
            best = (cost, *place);
        }
    }
    best.1
}

/// The pill at the top of the screen: `azazel is using this screen · [Esc] to stop`.
pub fn pill(scale: f32, text: Text<'_>) -> Bitmap {
    let s = |value: f32| (value * scale).round();
    let said = text("azazel is using this screen  ·", s(14.0), true);
    let key = text("Esc", s(12.0), true);
    let after = text("to stop", s(14.0), false);

    let (margin, height, pad) = (s(14.0), s(36.0), s(16.0));
    let dot = s(8.0);
    let cap = (key.width as f32 + s(14.0), s(22.0));
    let width = pad + dot + s(10.0) + said.width as f32 + s(9.0) + cap.0 + s(7.0) + after.width as f32 + pad;
    let mut bitmap = Bitmap::new((width + 2.0 * margin) as u32, (height + 2.0 * margin) as u32);

    let body = [margin, margin, margin + width, margin + height];
    let shape = rounded(body, height / 2.0);
    let lifted = [body[0], body[1] + s(3.0), body[2], body[3] + s(3.0)];
    bitmap.shadow(lifted, s(11.0), 0.38, rounded(lifted, height / 2.0));
    bitmap.fill(body, SURFACE, 0.95, &shape);
    // A rim in the accent, so that the pill has an edge on dark screens too.
    bitmap.fill(body, ACCENT, 0.85, |x, y| (shape(x, y) + s(0.75)).abs() - s(0.75));

    let middle = margin + height / 2.0;
    let mut at = margin + pad;
    let centre = at + dot / 2.0;
    bitmap.fill(body, ACCENT, 0.28, circle(centre, middle, dot));
    bitmap.fill(body, ACCENT, 1.0, circle(centre, middle, dot / 2.0));
    at += dot + s(10.0);
    let line = |mask: &Mask| middle - mask.height as f32 / 2.0 - s(0.5);
    bitmap.text(&said, at, line(&said), WHITE, 0.96);
    at += said.width as f32 + s(9.0);
    let keycap = [at, middle - cap.1 / 2.0, at + cap.0, middle + cap.1 / 2.0];
    let outline = rounded(keycap, s(6.0));
    bitmap.fill(keycap, WHITE, 0.13, &outline);
    bitmap.fill(keycap, WHITE, 0.34, |x, y| {
        (outline(x, y) + s(0.5)).abs() - s(0.5)
    });
    bitmap.text(
        &key,
        at + (cap.0 - key.width as f32) / 2.0,
        line(&key),
        WHITE,
        1.0,
    );
    at += cap.0 + s(7.0);
    bitmap.text(&after, at, line(&after), WHITE, 0.78);
    bitmap
}

/// How many pixels of `pill`'s bitmap are its shadow above the pill itself.
pub fn pill_margin(scale: f32) -> i32 {
    (14.0 * scale).round() as i32
}

/// What the cursor shows besides its arrow and name.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CursorState {
    /// How far the ripple of a click has spread, 0 to 1.
    pub ripple: Option<f32>,
    /// A button is held down.
    pub drag: bool,
    /// What is being typed or pressed.
    pub keys: Option<String>,
    /// The name goes left of or above the arrow, where the screen ends on the other side.
    pub flip: (bool, bool),
}

fn cut(label: &str) -> String {
    if label.chars().count() <= MAX_LABEL {
        label.to_string()
    } else {
        label.chars().take(MAX_LABEL - 1).chain(['…']).collect()
    }
}

/// The agent's cursor, and where in the bitmap its tip is.
pub fn cursor(name: &str, state: &CursorState, scale: f32, text: Text<'_>) -> (Bitmap, (i32, i32)) {
    let s = |value: f32| value * scale;
    let name = text(&cut(name), s(12.0).round(), true);
    let keys = state
        .keys
        .as_deref()
        .map(|keys| text(&cut(keys), s(12.0).round(), true));

    let (tag_height, pad, gap) = (s(20.0), s(8.0), s(4.0));
    let tag_width = name.width as f32 + 2.0 * pad;
    let chip_width = keys.as_ref().map_or(0.0, |keys| keys.width as f32 + 2.0 * pad);
    let labels = tag_width + if keys.is_some() { gap + chip_width } else { 0.0 };
    // Relative to the tip.
    let tag_left = if state.flip.0 { -labels - s(4.0) } else { s(14.0) };
    let tag_top = if state.flip.1 {
        -tag_height - s(8.0)
    } else {
        s(27.0)
    };

    // Room for the ripple and the arrow round the tip, and for the labels and their shadows.
    let reach = s(34.0);
    let edge = s(6.0);
    let left = (-reach).min(tag_left - edge).floor();
    let top = (-reach).min(tag_top - edge).floor();
    let right = reach.max(tag_left + labels + edge).ceil();
    let bottom = reach.max(tag_top + tag_height + edge).ceil();
    let mut bitmap = Bitmap::new((right - left) as u32, (bottom - top) as u32);
    let (x, y) = (-left, -top);
    let whole = [0.0, 0.0, right - left, bottom - top];

    if state.drag {
        let disc = circle(x, y, s(19.0));
        bitmap.fill(whole, ACCENT, 0.24, &disc);
        bitmap.fill(whole, WHITE, 0.9, |x, y| disc(x, y).abs() - s(2.25));
        bitmap.fill(whole, ACCENT_DEEP, 1.0, |x, y| disc(x, y).abs() - s(1.25));
    }
    if let Some(progress) = state.ripple {
        let progress = progress.clamp(0.0, 1.0);
        let spread = 1.0 - (1.0 - progress).powi(3);
        let left_over = 1.0 - progress * progress;
        let ring = circle(x, y, s(7.0 + 24.0 * spread));
        bitmap.fill(whole, ACCENT, 0.22 * left_over, &ring);
        bitmap.fill(whole, WHITE, 0.8 * left_over, |x, y| ring(x, y).abs() - s(2.5));
        bitmap.fill(whole, ACCENT, left_over, |x, y| ring(x, y).abs() - s(1.5));
    }

    let points: Vec<(f32, f32)> = ARROW.iter().map(|&(ax, ay)| (x + s(ax), y + s(ay))).collect();
    let arrow = polygon(&points);
    let cast = polygon(&points);
    let body = [x, y, x + s(18.0), y + s(27.0)];
    bitmap.shadow(body, s(5.0), 0.34, |px, py| {
        cast(px - s(0.5), py - s(2.0)) - s(1.5)
    });
    bitmap.fill(whole, WHITE, 1.0, |px, py| arrow(px, py) - s(2.0));
    bitmap.fill(whole, ACCENT, 1.0, |px, py| arrow(px, py) - s(0.2));

    let mut chip = |mask: &Mask, at: f32, width: f32, color: Rgb| {
        let rect = [x + at, y + tag_top, x + at + width, y + tag_top + tag_height];
        let shape = rounded(rect, s(7.0));
        let lifted = [rect[0], rect[1] + s(1.5), rect[2], rect[3] + s(1.5)];
        bitmap.shadow(lifted, s(5.0), 0.3, rounded(lifted, s(7.0)));
        bitmap.fill(whole, WHITE, 0.92, |px, py| shape(px, py) - s(1.25));
        bitmap.fill(whole, color, 1.0, &shape);
        let line = rect[1] + (tag_height - mask.height as f32) / 2.0 - s(0.5);
        bitmap.text(mask, rect[0] + pad, line, WHITE, 1.0);
    };
    chip(&name, tag_left, tag_width, ACCENT_DEEP);
    if let Some(keys) = &keys {
        chip(keys, tag_left + tag_width + gap, chip_width, SURFACE);
    }
    (bitmap, (x as i32, y as i32))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in for the font: a solid block per character.
    fn blocks(text: &str, size: f32, _: bool) -> Mask {
        let (width, height) = ((text.chars().count() as f32 * size / 2.0) as u32, size as u32);
        Mask {
            width,
            height,
            coverage: vec![255; (width * height) as usize],
        }
    }

    fn alpha(bitmap: &Bitmap, x: u32, y: u32) -> u8 {
        bitmap.pixels[(y * bitmap.width + x) as usize][3]
    }

    #[test]
    fn the_glow_is_solid_at_the_edge_and_gone_inside() {
        for scale in [1.0, 1.5] {
            let reach = glow_width(scale);
            let strip = glow((800, 600), [0, 0, 800, reach], scale);
            assert_eq!(alpha(&strip, 400, 0), 255);
            assert!(alpha(&strip, 400, reach / 2) < 80);
            assert!(alpha(&strip, 400, reach - 1) < 3);
            // The left strip continues the top one without a seam.
            let side = glow((800, 600), [0, reach, reach, 600 - 2 * reach], scale);
            assert_eq!(alpha(&side, 0, 100), 255);
            assert!(alpha(&side, reach - 1, 100) < 3);
        }
    }

    #[test]
    fn the_cursor_has_its_tip_where_it_says_at_any_scale_and_side() {
        for scale in [1.0, 1.5] {
            for flip in [(false, false), (true, true)] {
                let state = CursorState {
                    ripple: Some(0.5),
                    drag: true,
                    keys: Some("Control+Shift+Something long".to_string()),
                    flip,
                };
                let (bitmap, (x, y)) = cursor("azazel", &state, scale, &blocks);
                // Just inside the arrow, below its tip.
                let inside = (x as u32 + 3, y as u32 + (10.0 * scale) as u32);
                assert_eq!(alpha(&bitmap, inside.0, inside.1), 255);
                // Nothing is cut off at the bitmap's border.
                for column in 0..bitmap.width {
                    assert!(alpha(&bitmap, column, 0) < 16);
                    assert!(alpha(&bitmap, column, bitmap.height - 1) < 16);
                }
            }
        }
    }

    #[test]
    fn tags_keep_off_the_text_of_packed_rows_and_off_each_other() {
        // Rows lower than a tag, filling the picture's width, with text in their left half.
        let rows: Vec<Boxed> = (0..8)
            .map(|row| Boxed {
                rect: [0, row * 13, 200, row * 13 + 13],
                label: Some(format!("e{row}")),
            })
            .collect();
        let words = [2.0, 0.0, 100.0, 104.0];
        let ink = |place: [f32; 4]| shared(place, words) / 4.0;
        let mut tags = Vec::new();
        for at in 0..rows.len() {
            let tag = tag_place((200, 104), &rows, at, (28.0, 15.0), &tags, &ink);
            assert_eq!(shared(tag, words), 0.0, "{at}: {tag:?}");
            assert!(
                tags.iter().all(|other| shared(tag, *other) == 0.0),
                "{at}: {tag:?}"
            );
            // More of it is in its own row than in any other.
            let own = shared(tag, edges(rows[at].rect));
            let less = |(n, row): (usize, &Boxed)| n == at || shared(tag, edges(row.rect)) < own;
            assert!(rows.iter().enumerate().all(less), "{at}: {tag:?}");
            tags.push(tag);
        }

        // With room around it, a control is left whole.
        let button = [Boxed {
            rect: [50, 50, 110, 70],
            label: Some("e1".to_string()),
        }];
        let tag = tag_place((200, 104), &button, 0, (28.0, 15.0), &[], &|_| 0.0);
        assert_eq!(shared(tag, edges(button[0].rect)), 0.0);
    }

    #[test]
    fn long_labels_are_cut() {
        assert_eq!(cut("lead-2"), "lead-2");
        assert_eq!(cut(&"a".repeat(40)).chars().count(), MAX_LABEL);
    }
}
