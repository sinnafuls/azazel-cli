//! The other shapes the input can take. Each draws the input, what the lead is doing and the
//! status line in one piece, so the status line is on screen once whichever shape it is.
//!
//! Every shape carries the colour of [`Composer::rule`] or [`Composer::prompt_role`] on its
//! frame or its mark, which is how the permission mode and a `!` command stay visible. A
//! window that is too narrow or too short for a shape gets the two rules instead.

use super::{Composer, input, more, render, rule};
use crate::components::editor::Editor;
use crate::components::status::{self, Segment, Separator};
use crate::components::{format_tokens, one_line};
use crate::glyphs::Glyph;
use crate::render::Line;
use crate::text;
use crate::theme::{RESET, Role, Theme};

/// Columns of the `speed` and of the `context` cell of the cockpit.
const CELL: usize = 21;
/// Speeds the cockpit draws as bars.
const BARS: usize = 12;
/// A window shorter than this has no room for the cockpit.
const COCKPIT_ROWS: usize = 16;

/// How the input looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Shape {
    /// Two rules, with what the lead is doing in the upper one.
    #[default]
    Rules,
    /// Two rules, the status line as a hint below.
    Claude,
    /// A filled band.
    Codex,
    /// Two rules and no prompt mark.
    Pi,
    /// The status line on top, hooking down into the input.
    Band,
    /// A rounded box with the status line as its top edge.
    Box,
    /// No frame.
    Bare,
    /// One rule on top with the right side of the status line set into it.
    Dock,
    /// One filled row with coloured ends.
    Field,
    /// A coloured edge on the left.
    Rail,
    /// The rule above the input is the context window burning down.
    Fuse,
    /// The next stop of a line.
    Metro,
    /// The next entry of a log.
    Ledger,
    /// Nothing but the text.
    Hush,
    /// A small instrument panel on top of the input.
    Cockpit,
}

impl Shape {
    pub const ALL: [Shape; 15] = [
        Shape::Rules,
        Shape::Claude,
        Shape::Codex,
        Shape::Pi,
        Shape::Band,
        Shape::Box,
        Shape::Bare,
        Shape::Dock,
        Shape::Field,
        Shape::Rail,
        Shape::Fuse,
        Shape::Metro,
        Shape::Ledger,
        Shape::Hush,
        Shape::Cockpit,
    ];

    /// The narrowest window the shape is drawn in.
    fn min_width(self) -> usize {
        match self {
            Shape::Rules => 0,
            Shape::Hush => 8,
            Shape::Box => 32,
            Shape::Ledger => 40,
            Shape::Cockpit => 2 * CELL + 4 + 20,
            _ => 24,
        }
    }
}

/// The segments of the status line, for a shape to set where it has them.
#[derive(Debug, Clone, Copy)]
pub struct Footer<'a> {
    pub left: &'a [Segment],
    pub right: &'a [Segment],
    pub separator: Separator,
    /// Tokens in the context window and its size, while the size is known.
    pub context: Option<(u64, u64)>,
}

impl Footer<'_> {
    /// Both sides on one line.
    pub fn line(&self, width: usize, theme: &Theme) -> Line {
        match self.separator {
            Separator::Gauge => status::gauge(self.left, self.right, self.context, width, theme),
            separator => status::render(self.left, self.right, separator, width, theme),
        }
    }

    /// The separator for one side set on its own: a gauge is one bar, and a part is none.
    fn part(&self) -> Separator {
        match self.separator {
            Separator::Gauge => Separator::Space,
            separator => separator,
        }
    }

    /// One side alone in at most `room` columns, with the columns it takes.
    fn side(&self, right: bool, room: usize, theme: &Theme) -> (Line, usize) {
        let segments = if right { self.right } else { self.left };
        let width = status::side_width(segments, self.part(), right, theme).min(room);
        let line = match right {
            true => status::render(&[], segments, self.part(), width, theme),
            false => status::render(segments, &[], self.part(), width, theme),
        };
        // Segments that did not fit leave the right side short: no padding goes into a frame.
        let line = line.trim_start_matches(' ').to_string();
        let width = text::width(&line);
        (line, width)
    }
}

/// What the cockpit shows. Every number is a measured one.
#[derive(Debug, Clone, Copy, Default)]
pub struct Panel<'a> {
    /// The step in progress, such as the command that runs and for how long.
    pub step: Option<&'a str>,
    /// Output tokens per second of the lead while it works.
    pub speed: Option<f64>,
    /// The speeds measured before, oldest first.
    pub speeds: &'a [f64],
    /// Tokens sent and received in this session.
    pub tokens: (u64, u64),
    /// Money spent, as it is written, when that is known.
    pub cost: Option<&'a str>,
}

/// What a shape draws beside the input. `composer.status` is what the lead is doing.
#[derive(Debug, Clone, Copy)]
pub struct Scene<'a> {
    /// The status line; none leaves it out.
    pub footer: Option<Footer<'a>>,
    /// Tokens in the context window and its size, while the size is known.
    pub context: Option<(u64, u64)>,
    /// The lead is at work.
    pub busy: bool,
    /// The transcript has something above the input.
    pub above: bool,
    /// The local time as hours and minutes.
    pub clock: (u8, u8),
    pub panel: Panel<'a>,
}

/// The input in `shape` with everything that belongs to it, in a window `width` columns wide
/// and `height` rows tall, and the cursor as `(row, column)` in those lines.
pub fn render_shape(
    shape: Shape,
    editor: &Editor,
    composer: &Composer,
    scene: &Scene,
    width: usize,
    height: usize,
    theme: &Theme,
) -> (Vec<Line>, (u16, u16)) {
    let tall_enough = shape != Shape::Cockpit || height >= COCKPIT_ROWS;
    if shape != Shape::Rules && width >= shape.min_width() && tall_enough {
        let (lines, cursor) = draw(shape, editor, composer, scene, width, theme);
        // A row is left for the transcript and one to set the input apart from it.
        if lines.len() + 2 <= height {
            return (lines, cursor);
        }
    }
    let (mut lines, cursor) = render(editor, composer, width, theme);
    if let Some(footer) = &scene.footer {
        lines.push(footer.line(width, theme));
    }
    (lines, cursor)
}

/// `line` cut to `width` columns and padded to them, with its colours switched off.
fn fit(line: &str, width: usize, theme: &Theme) -> String {
    let mut out = text::truncate(line, width, theme.glyph(Glyph::Ellipsis));
    if out.contains('\x1b') && !out.ends_with(RESET) {
        out.push_str(RESET);
    }
    text::pad_right(&out, width)
}

/// `line` on the background of `bg`, over the whole width.
fn on(bg: Role, line: &str, width: usize, theme: &Theme) -> Line {
    let fill = theme.bg(bg);
    let line = fit(line, width, theme).replace(RESET, &format!("{RESET}{fill}"));
    format!("{fill}{line}{RESET}")
}

/// A row that only counts hidden input, the count in the middle of `width` columns.
fn counted(note: &str, width: usize, theme: &Theme) -> String {
    let note = text::truncate(note, width, "");
    let left = (width - text::width(&note)) / 2;
    format!("{}{}", " ".repeat(left), theme.paint(Role::Muted, &note))
}

fn draw(
    shape: Shape,
    editor: &Editor,
    composer: &Composer,
    scene: &Scene,
    width: usize,
    theme: &Theme,
) -> (Vec<Line>, (u16, u16)) {
    let paint = |role: Role, s: &str| theme.paint(role, s);
    let glyph = |glyph: Glyph| theme.glyph(glyph);
    let border = theme.glyphs().border();
    let dash = border.horizontal;
    let mark = |g: Glyph| paint(composer.prompt_role, &format!("{} ", glyph(g)));
    let dashes = |role: Role, n: usize| paint(role, &dash.repeat(n));
    let frame = composer.rule;

    // What stands before the first row of the input, before every other row, and behind all.
    let (first, rest, tail) = match shape {
        Shape::Claude | Shape::Bare | Shape::Dock | Shape::Fuse => {
            let first = mark(Glyph::Prompt);
            (first, "  ".to_string(), String::new())
        }
        Shape::Codex => {
            let first = format!("\x1b[1m{}{RESET}", mark(Glyph::Step));
            (first, "  ".to_string(), String::new())
        }
        Shape::Pi => (" ".to_string(), " ".to_string(), String::new()),
        Shape::Band => (
            paint(frame, &format!("{}{dash} ", border.bottom_left)),
            "   ".to_string(),
            String::new(),
        ),
        // The corners are set on the last row below, which the others do not know of.
        Shape::Box => {
            let side = format!("{}  ", paint(frame, border.vertical));
            (side.clone(), side, format!("  {}", paint(frame, border.vertical)))
        }
        Shape::Field => {
            let left = format!("{} ", paint(composer.prompt_role, glyph(Glyph::FieldLeft)));
            let right = format!(" {}", paint(composer.prompt_role, glyph(Glyph::FieldRight)));
            (left.clone(), left, right)
        }
        Shape::Rail => (mark(Glyph::InputRail), mark(Glyph::InputRail), String::new()),
        Shape::Metro => {
            let first = format!("{}   ", paint(composer.prompt_role, glyph(Glyph::MetroStop)));
            (first, "    ".to_string(), String::new())
        }
        Shape::Ledger => {
            let time = format!("{:02}:{:02}", scene.clock.0, scene.clock.1);
            let first = format!(
                "{}{}",
                paint(Role::Muted, &format!("{time:<10}")),
                paint(composer.prompt_role, "you     ")
            );
            (first, " ".repeat(18), String::new())
        }
        // A mark only when there is a mode to tell.
        Shape::Hush if composer.prompt_role == Role::Accent => (String::new(), String::new(), String::new()),
        Shape::Hush => (mark(Glyph::Prompt), "  ".to_string(), String::new()),
        Shape::Cockpit => {
            let side = paint(frame, border.vertical);
            let first = format!("{side} {}", mark(Glyph::Prompt));
            (first, format!("{side}   "), format!(" {side}"))
        }
        Shape::Rules => unreachable!("drawn by `render`"),
    };
    let lead = text::width(&first);
    let inner = width.saturating_sub(lead + text::width(&tail)).max(1);
    let view = input(editor, composer, inner, "", theme);
    let above = more(glyph(Glyph::MoreUp), view.above);
    let below = more(glyph(Glyph::MoreDown), view.below);
    let count = view.lines.len();
    // The last row of the box is its bottom edge, unless the edge has to count hidden rows.
    let closes = below.is_none();
    let rows = view.lines.iter().enumerate().map(|(at, line)| {
        let before = if at == 0 { &first } else { &rest };
        let line = fit(line, inner, theme);
        match shape {
            Shape::Box if closes && at + 1 == count => format!(
                "{}{line} {}",
                paint(frame, &format!("{}{dash} ", border.bottom_left)),
                paint(frame, &format!("{dash}{}", border.bottom_right)),
            ),
            Shape::Field => format!(
                "{}{}{}",
                paint(composer.prompt_role, glyph(Glyph::FieldLeft)),
                on(Role::Surface, &format!(" {line}"), width - 2, theme),
                paint(composer.prompt_role, glyph(Glyph::FieldRight)),
            ),
            Shape::Rail => on(Role::Surface, &format!("{before}{line}"), width, theme),
            Shape::Codex => on(Role::UserBg, &format!("{before}{line}"), width, theme),
            _ => format!("{before}{line}{tail}"),
        }
    });
    let rows: Vec<Line> = rows.collect();

    let mut lines: Vec<Line> = Vec::with_capacity(count + 8);
    // What the lead is doing, on a row of its own where no rule takes it.
    if let Some(status) = composer.status.filter(|status| !status.is_empty())
        && shape != Shape::Cockpit
    {
        lines.push(text::truncate(status, width, glyph(Glyph::Ellipsis)));
        if shape != Shape::Metro {
            lines.push(String::new());
        }
    }
    let footer = scene.footer.as_ref();
    let status = |lines: &mut Vec<Line>, indent: usize| {
        if let Some(footer) = footer {
            let line = footer.line(width.saturating_sub(2 * indent), theme);
            lines.push(format!("{}{line}", " ".repeat(indent)));
        }
    };
    // A count on a row of its own, for the shapes without a rule to set it in.
    let loose = |lines: &mut Vec<Line>, note: &Option<String>| {
        if let Some(note) = note {
            lines.push(counted(note, width, theme));
        }
    };
    let ruled = |note: &Option<String>| rule(width, None, note.as_deref(), frame, theme);
    let input_at;
    macro_rules! place {
        () => {
            input_at = lines.len();
            lines.extend(rows);
        };
    }

    match shape {
        Shape::Claude | Shape::Pi => {
            lines.push(ruled(&above));
            place!();
            lines.push(ruled(&below));
            status(&mut lines, if shape == Shape::Claude { 2 } else { 0 });
        }
        Shape::Codex => {
            let fill = |note: &Option<String>| {
                let note = note.as_deref().map(|note| counted(note, width, theme));
                on(Role::UserBg, note.as_deref().unwrap_or_default(), width, theme)
            };
            lines.push(fill(&above));
            place!();
            lines.push(fill(&below));
            status(&mut lines, 2);
        }
        Shape::Band => {
            status(&mut lines, 0);
            loose(&mut lines, &above);
            place!();
            loose(&mut lines, &below);
        }
        Shape::Box => {
            lines.push(box_top(width, footer, frame, theme));
            let framed = |lines: &mut Vec<Line>, note: &Option<String>| {
                if let Some(note) = note {
                    let side = paint(frame, border.vertical);
                    let note = text::pad_right(&counted(note, width - 2, theme), width - 2);
                    lines.push(format!("{side}{note}{side}"));
                }
            };
            framed(&mut lines, &above);
            place!();
            if let Some(note) = &below {
                lines.push(format!(
                    "{}{}{}",
                    paint(frame, border.bottom_left),
                    rule(width - 2, None, Some(note), frame, theme),
                    paint(frame, border.bottom_right)
                ));
            }
        }
        Shape::Bare => {
            loose(&mut lines, &above);
            place!();
            loose(&mut lines, &below);
            status(&mut lines, 0);
        }
        Shape::Dock => {
            // Room is left for the count of hidden rows, when there is one.
            let kept = if above.is_some() { 24 } else { 12 };
            let (right, taken) = footer.map_or_else(Default::default, |footer| {
                footer.side(true, width.saturating_sub(kept), theme)
            });
            lines.push(match taken {
                0 => ruled(&above),
                _ => format!(
                    "{} {right} {}",
                    rule(width - taken - 3, None, above.as_deref(), frame, theme),
                    dashes(frame, 1)
                ),
            });
            place!();
            loose(&mut lines, &below);
            lines.push(String::new());
            if let Some(footer) = footer {
                lines.push(footer.side(false, width, theme).0);
            }
        }
        Shape::Field | Shape::Rail | Shape::Metro => {
            if shape == Shape::Metro && scene.above {
                lines.push(paint(composer.prompt_role, glyph(Glyph::MetroLine)));
            }
            loose(&mut lines, &above);
            place!();
            loose(&mut lines, &below);
            lines.push(String::new());
            status(&mut lines, 0);
        }
        Shape::Fuse => {
            lines.push(fuse(width, scene, frame, theme));
            loose(&mut lines, &above);
            place!();
            loose(&mut lines, &below);
            lines.push(String::new());
            if let Some(footer) = footer {
                let mut right = Vec::with_capacity(footer.right.len() + 1);
                if let Some((used, window)) = scene.context {
                    let left = format!("{} left", format_tokens(window.saturating_sub(used)));
                    right.push(Segment::new(Role::Accent, left).priority(96));
                }
                right.extend_from_slice(footer.right);
                lines.push(
                    Footer {
                        right: &right,
                        ..*footer
                    }
                    .line(width, theme),
                );
            }
        }
        Shape::Ledger => {
            let double = paint(Role::BorderMuted, &glyph(Glyph::DoubleRule).repeat(width));
            match &above {
                Some(_) => lines.push(ruled(&above)),
                None => lines.push(double),
            }
            place!();
            lines.push(match &below {
                Some(_) => ruled(&below),
                None => dashes(Role::BorderMuted, width),
            });
            status(&mut lines, 0);
        }
        Shape::Hush => {
            loose(&mut lines, &above);
            place!();
            loose(&mut lines, &below);
            match footer {
                Some(_) => status(&mut lines, 0),
                None => lines.push(String::new()),
            }
        }
        Shape::Cockpit => {
            cockpit(&mut lines, width, composer, scene, theme);
            if let Some(note) = &above {
                let side = paint(frame, border.vertical);
                let note = text::pad_right(&counted(note, width - 2, theme), width - 2);
                lines.push(format!("{side}{note}{side}"));
            }
            place!();
            let corners = (border.bottom_left, border.bottom_right);
            let note = below.as_deref();
            lines.push(format!(
                "{}{}{}",
                paint(frame, corners.0),
                rule(width - 2, None, note, frame, theme),
                paint(frame, corners.1)
            ));
            status(&mut lines, 1);
        }
        Shape::Rules => unreachable!("drawn by `render`"),
    }
    let row = u16::try_from(input_at).unwrap_or(u16::MAX);
    let column = u16::try_from(lead).unwrap_or(u16::MAX);
    let cursor = (
        view.cursor.0.saturating_add(row),
        view.cursor.1.saturating_add(column),
    );
    (lines, cursor)
}

/// The top edge of the box, with the two sides of the status line set into it.
fn box_top(width: usize, footer: Option<&Footer>, frame: Role, theme: &Theme) -> Line {
    let border = theme.glyphs().border();
    let dash = border.horizontal;
    let paint = |s: &str| theme.paint(frame, s);
    let (right, right_width) =
        footer.map_or_else(Default::default, |footer| footer.side(true, width / 2 - 4, theme));
    let (tail, tail_width) = match right_width {
        0 => (paint(&format!("{dash}{}", border.top_right)), 2),
        taken => (format!(" {right} {}", paint(border.top_right)), taken + 3),
    };
    // Two cells of the edge stay between the sides.
    let room = width.saturating_sub(tail_width + 6);
    let (left, left_width) = footer.map_or_else(Default::default, |footer| footer.side(false, room, theme));
    let fill = width.saturating_sub(4 + left_width + tail_width);
    format!(
        "{}{left} {}{tail}",
        paint(&format!("{}{dash} ", border.top_left)),
        paint(&dash.repeat(fill))
    )
}

/// The context window as a fuse: burnt as far as it is full. A plain rule while its size is
/// unknown.
fn fuse(width: usize, scene: &Scene, frame: Role, theme: &Theme) -> Line {
    let Some((used, window)) = scene.context.filter(|(_, window)| *window > 0) else {
        return rule(width, None, None, frame, theme);
    };
    let cells = u64::try_from(width.saturating_sub(1)).unwrap_or(0);
    let burnt = usize::try_from(used.min(window).saturating_mul(cells) / window).unwrap_or(0);
    let spark = match scene.busy {
        true => theme.paint(Role::Warning, theme.glyph(Glyph::FuseSpark)),
        false => theme.paint(Role::Accent, theme.glyph(Glyph::FuseEnd)),
    };
    let left = status::context_role(used.saturating_mul(100) / window).unwrap_or(Role::Accent);
    format!(
        "{}\x1b[1m{spark}{}",
        theme.paint(Role::Muted, &theme.glyph(Glyph::FuseBurnt).repeat(burnt)),
        theme.paint(
            left,
            &theme
                .glyph(Glyph::ProgressFull)
                .repeat(width.saturating_sub(burnt + 1))
        )
    )
}

/// The cockpit above its input: the top edge with the names of the cells, two rows of them and
/// the rule that closes them.
fn cockpit(lines: &mut Vec<Line>, width: usize, composer: &Composer, scene: &Scene, theme: &Theme) {
    let border = theme.glyphs().border();
    let table = theme.glyphs().table();
    let dash = border.horizontal;
    let frame = |s: &str| theme.paint(composer.rule, s);
    let muted = |s: &str| theme.paint(Role::Muted, s);
    // The corners and the three inner edges leave the rest to `now`.
    let now = width - 2 * CELL - 4;
    let title = |name: &str, n: usize| {
        format!(
            "{}{}",
            muted(&format!(" {name} ")),
            frame(&dash.repeat(n.saturating_sub(name.len() + 2)))
        )
    };
    lines.push(format!(
        "{}{}{}{}{}{}{}",
        frame(border.top_left),
        title("now", now),
        frame(table.top[1]),
        title("speed", CELL),
        frame(table.top[1]),
        title("context", CELL),
        frame(border.top_right)
    ));
    let side = frame(border.vertical);
    let row = |a: &str, b: &str, c: &str| {
        let cell = |content: &str, n: usize| format!(" {}", fit(content, n - 1, theme));
        format!(
            "{side}{}{side}{}{side}{}{side}",
            cell(a, now),
            cell(b, CELL),
            cell(c, CELL)
        )
    };

    let panel = &scene.panel;
    let doing = match composer.status.filter(|status| !status.is_empty()) {
        Some(status) => status.to_string(),
        None => theme.paint(Role::Success, "ready"),
    };
    // Bars of the speeds measured, against the fastest of them.
    let speeds = &panel.speeds[panel.speeds.len().saturating_sub(BARS)..];
    let fastest = speeds.iter().copied().fold(0.0, f64::max);
    let levels: Vec<char> = theme.glyph(Glyph::Spark).chars().collect();
    let bars: String = speeds
        .iter()
        .map(|speed| {
            let top = levels.len().saturating_sub(1);
            let level = match fastest > 0.0 {
                true => (speed / fastest * top as f64).round() as usize,
                false => 0,
            };
            levels[level.min(top)]
        })
        .collect();
    let speed = match panel.speed {
        Some(speed) => format!("{speed:.0} t/s"),
        None => "idle".to_string(),
    };
    let speed = format!("{} {}", theme.paint(Role::Accent, &bars), muted(&speed));

    const METER: usize = 14;
    let empty = theme.glyph(Glyph::ProgressEmpty);
    let meter = match scene.context.filter(|(_, window)| *window > 0) {
        Some((used, window)) => {
            let percent = used.saturating_mul(100) / window;
            let full = (percent.min(100) as usize * METER + 50) / 100;
            let role = status::context_role(percent).unwrap_or(Role::Accent);
            format!(
                "{}{} {}",
                theme.paint(role, &theme.glyph(Glyph::ProgressFull).repeat(full)),
                muted(&empty.repeat(METER - full)),
                theme.paint(Role::Text, &format!("{percent}%"))
            )
        }
        None => muted(&empty.repeat(METER)),
    };
    lines.push(row(&doing, &speed, &meter));

    let step = panel.step.map(one_line).unwrap_or_default();
    let step = muted(&step);
    let tokens = muted(&format!(
        "{} in  {} out",
        format_tokens(panel.tokens.0),
        format_tokens(panel.tokens.1)
    ));
    let left = scene
        .context
        .map(|(used, window)| muted(&format!("{} left", format_tokens(window.saturating_sub(used)))));
    let cost = panel.cost.map(|cost| theme.paint(Role::Text, cost));
    let money: Vec<String> = cost.into_iter().chain(left).collect();
    lines.push(row(&step, &tokens, &money.join("   ")));
    lines.push(frame(&format!(
        "{}{}{}{}{}{}{}",
        table.middle[0],
        dash.repeat(now),
        table.bottom[1],
        dash.repeat(CELL),
        table.bottom[1],
        dash.repeat(CELL),
        table.middle[2]
    )));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glyphs::GlyphLevel;

    const STATUS: &str = "zz-status";
    const SPEEDS: [f64; 3] = [20.0, 80.0, 40.0];

    fn composer(rule: Role, status: Option<&'static str>) -> Composer<'static> {
        Composer {
            prompt: "> ",
            prompt_role: rule,
            placeholder: "Ask anything",
            rule,
            status,
            max_rows: 5,
        }
    }

    /// The shape drawn around `text`, with a status line of one segment on each side.
    fn drawn(
        shape: Shape,
        text: &str,
        rule: Role,
        status: Option<&'static str>,
        (width, height): (usize, usize),
        theme: &Theme,
    ) -> (Vec<Line>, (u16, u16)) {
        let mut editor = Editor::new();
        editor.set_text(text);
        let left = [Segment::new(Role::Muted, STATUS)];
        let right = [Segment::new(Role::Muted, "zz-model")];
        let context = Some((84_000, 200_000));
        let scene = Scene {
            footer: Some(Footer {
                left: &left,
                right: &right,
                separator: Separator::Dot,
                context,
            }),
            context,
            busy: true,
            above: true,
            clock: (14, 5),
            panel: Panel {
                step: Some("cargo test 4s"),
                speed: Some(40.0),
                speeds: &SPEEDS,
                tokens: (1200, 300),
                cost: Some("$0.42"),
            },
        };
        render_shape(
            shape,
            &editor,
            &composer(rule, status),
            &scene,
            width,
            height,
            theme,
        )
    }

    fn plain(lines: &[Line]) -> Vec<String> {
        lines.iter().map(|line| text::strip_ansi(line)).collect()
    }

    const TEXTS: [&str; 5] = [
        "",
        "fix it",
        "one\ntwo\nthree",
        "日本語のテキストはここで折り返すはずです end",
        "1\n2\n3\n4\n5\n6\n7\n8\n9\nlast",
    ];

    #[test]
    fn every_shape_fits_every_width_at_every_glyph_level() {
        for level in GlyphLevel::ALL {
            let theme = Theme::dark().with_glyphs(level);
            for shape in Shape::ALL {
                for text in TEXTS {
                    // `set_text` leaves what is typed as it is: only the frame is checked for
                    // ASCII where the text is not.
                    let ascii = level == GlyphLevel::Ascii && text.is_ascii();
                    for width in 0..=120 {
                        let (lines, (row, column)) =
                            drawn(shape, text, Role::Border, Some("working 3s"), (width, 40), &theme);
                        for line in &lines {
                            assert!(
                                text::width(line) <= width.max(1),
                                "{shape:?} {level} {width}: {line:?}"
                            );
                            if ascii {
                                let line = text::strip_ansi(line);
                                assert!(line.is_ascii(), "{shape:?} {width}: {line:?}");
                            }
                        }
                        assert!(usize::from(row) < lines.len(), "{shape:?} {width}");
                        assert!(usize::from(column) <= width.max(2), "{shape:?} {width}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_cursor_is_behind_the_typed_text() {
        let theme = Theme::dark();
        for shape in Shape::ALL {
            for text in ["fix it", "one\ntwo", "日本語 end", "1\n2\n3\n4\n5\n6\n7\nlast"] {
                let (lines, (row, column)) = drawn(shape, text, Role::Border, None, (90, 40), &theme);
                let line = text::strip_ansi(&lines[usize::from(row)]);
                let last = text.lines().last().unwrap();
                let at = line.find(last).unwrap_or_else(|| panic!("{shape:?}: {line:?}"));
                assert_eq!(
                    usize::from(column),
                    text::width(&line[..at]) + text::width(last),
                    "{shape:?} {text:?}: {line:?}"
                );
            }
            // With nothing typed the cursor stands where the placeholder begins.
            let (lines, (row, column)) = drawn(shape, "", Role::Border, None, (90, 40), &theme);
            let line = text::strip_ansi(&lines[usize::from(row)]);
            let at = line.find("Ask anything").unwrap();
            assert_eq!(usize::from(column), text::width(&line[..at]), "{shape:?}");
        }
    }

    #[test]
    fn mode_colour_hidden_rows_and_status_show_in_every_shape() {
        let theme = Theme::dark();
        let tall = "1\n2\n3\n4\n5\n6\n7\n8";
        for shape in Shape::ALL {
            for role in [Role::Error, Role::Bash, Role::ModePlan] {
                let (lines, _) = drawn(shape, "x", role, None, (90, 40), &theme);
                assert!(lines.concat().contains(&theme.fg(role)), "{shape:?} {role:?}");
            }
            let mut editor = Editor::new();
            editor.set_text(tall);
            let (lines, _) = drawn(shape, tall, Role::Border, Some("working 3s"), (90, 40), &theme);
            let shown = plain(&lines).join("\n");
            assert!(shown.contains("↑ 3 more"), "{shape:?}:\n{shown}");
            assert_eq!(shown.matches("working 3s").count(), 1, "{shape:?}:\n{shown}");
            assert_eq!(shown.matches(STATUS).count(), 1, "{shape:?}:\n{shown}");
            assert_eq!(shown.matches("zz-model").count(), 1, "{shape:?}:\n{shown}");

            // Scrolled back to the top, what is below is counted.
            let up = crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Up,
                crossterm::event::KeyModifiers::NONE,
            );
            for _ in 0..7 {
                editor.handle_key(&up);
            }
            let scene = Scene {
                footer: None,
                context: None,
                busy: false,
                above: false,
                clock: (0, 0),
                panel: Panel::default(),
            };
            let composer = composer(Role::Border, None);
            let (lines, _) = render_shape(shape, &editor, &composer, &scene, 90, 40, &theme);
            let shown = plain(&lines).join("\n");
            assert!(shown.contains("↓ 3 more"), "{shape:?}:\n{shown}");
        }
    }

    #[test]
    fn a_window_too_small_for_a_shape_gets_the_two_rules() {
        let theme = Theme::dark();
        for shape in Shape::ALL {
            for (width, height) in [(20, 40), (90, 3)] {
                if shape == Shape::Hush && height > 3 {
                    continue;
                }
                let small = drawn(shape, "hi", Role::Border, None, (width, height), &theme);
                let rules = drawn(Shape::Rules, "hi", Role::Border, None, (width, height), &theme);
                // A shape of few enough rows may stay where only the height is short.
                if small.0.len() + 2 > height {
                    assert_eq!(small, rules, "{shape:?} {width}x{height}");
                }
            }
        }
    }
}
