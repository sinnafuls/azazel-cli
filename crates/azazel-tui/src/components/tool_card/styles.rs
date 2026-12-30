//! The tool styles other than cards and compact rows: each lays out a call, or a group of calls,
//! its own way. In all of them a call that failed or was refused keeps its name, what it was
//! about and why.
//!
//! ```text
//! elbow                      grouped                  metro
//! ● Read(src/main.rs)        • Explored               ┃
//!   ⎿  Read 42 lines           └ Read main.rs         ●   read   src/main.rs      42 lines
//!                                Search expires       ┣━━● grep  expires         6 matches
//! ```

use std::time::Duration;

use super::{Card, CardState, Spinner};
use crate::components::{format_duration, one_line};
use crate::glyphs::Glyph;
use crate::render::Line;
use crate::text;
use crate::theme::{RESET, Role, Theme};

/// Columns the deepest body rows are set in by; a body is drawn for the rest of the width.
pub const INDENT: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Elbow,
    Grouped,
    Blocks,
    Rail,
    Metro,
    Timeline,
    Ledger,
    Line,
    Hidden,
}

/// What a call does, which decides how some styles word and fold it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    Read,
    Search,
    Edit,
    Run,
    #[default]
    Other,
}

/// One call as the styles see it.
#[derive(Clone, Copy)]
pub struct Step<'a> {
    /// Its state, name, summary and link. `body` holds a diff or the last lines of output,
    /// `facts` what else there is to say of it.
    pub card: Card<'a>,
    pub kind: Kind,
    /// The name as it reads in a sentence: `Read`, `Update`.
    pub verb: &'a str,
    /// What a call that worked came to: `42 lines`, `+1 -1`.
    pub result: &'a str,
    /// Why it failed or did not run.
    pub why: &'a str,
    /// The call worked, but its command ended with an exit code other than 0.
    pub bad_exit: bool,
    /// When it began, counted from the first call of the group; `None` when not recorded.
    pub start: Option<Duration>,
    /// How long it took, or has been running.
    pub took: Option<Duration>,
    /// The clock time it began at; empty when not recorded.
    pub clock: &'a str,
}

impl Step<'_> {
    fn failed(&self) -> bool {
        matches!(self.card.state, CardState::Error | CardState::Warning)
    }

    fn running(&self) -> bool {
        self.card.state == CardState::Running
    }

    fn end(&self) -> Option<Duration> {
        Some(self.start? + self.took.unwrap_or_default())
    }

    fn took_text(&self) -> String {
        self.took.map(format_duration).unwrap_or_default()
    }
}

struct Draw<'a> {
    width: usize,
    theme: &'a Theme,
}

impl Draw<'_> {
    fn glyph(&self, glyph: Glyph) -> &'static str {
        self.theme.glyph(glyph)
    }

    fn paint(&self, role: Role, text: &str) -> String {
        self.theme.paint(role, text)
    }

    fn cut(&self, text: &str, width: usize) -> String {
        text::truncate(text, width, self.glyph(Glyph::Ellipsis))
    }

    fn bold(&self, text: &str) -> String {
        format!("\x1b[1m{text}\x1b[22m")
    }

    /// The summary of a call in at most `width` columns, linked to its file.
    fn summary(&self, step: &Step, role: Role, width: usize) -> String {
        let shown = self.paint(role, &self.cut(&one_line(step.card.summary), width));
        match step.card.link {
            Some(url) if !shown.is_empty() => self.theme.link(url, &shown),
            _ => shown,
        }
    }

    fn state_role(state: CardState) -> Role {
        match state {
            CardState::Running => Role::Accent,
            CardState::Success => Role::Success,
            CardState::Warning => Role::Warning,
            CardState::Error => Role::Error,
        }
    }

    /// `symbol` in the colour of the state; a spinner or the icon of what went wrong instead
    /// where the state is one a colour alone should not tell.
    fn mark(&self, step: &Step, symbol: Glyph) -> String {
        let shown = match step.card.state {
            CardState::Running => Spinner::now_in(self.theme.glyphs()),
            CardState::Success => self.glyph(symbol),
            CardState::Warning => self.glyph(Glyph::Warning),
            CardState::Error => self.glyph(Glyph::Fail),
        };
        self.paint(Self::state_role(step.card.state), shown)
    }

    /// The facts of a call, muted, led by the separator.
    fn notes(&self, step: &Step) -> String {
        let separator = self.glyph(Glyph::Separator);
        let notes: String = step
            .card
            .facts
            .iter()
            .map(|fact| format!("{separator}{}", one_line(fact)))
            .collect();
        self.paint(Role::Muted, &notes)
    }

    /// `left`, then `right` against the right edge. The left gives way, but never to less than
    /// half the row.
    fn ends(&self, left: &str, right: &str) -> Line {
        if text::width(right) == 0 {
            return self.cut(left, self.width);
        }
        let room = self
            .width
            .saturating_sub(text::width(left) + 1)
            .max(self.width / 2);
        let right = self.cut(right, room.min(self.width));
        let left = self.cut(left, self.width.saturating_sub(text::width(&right) + 1));
        let gap = self
            .width
            .saturating_sub(text::width(&left) + text::width(&right));
        format!("{left}{}{right}", " ".repeat(gap))
    }

    /// Why a call failed, under `first` and then under `rest`, in two rows at most.
    fn why(&self, step: &Step, first: &str, rest: &str, out: &mut Vec<Line>) {
        if !step.failed() || step.why.is_empty() {
            return;
        }
        let room = self.width.saturating_sub(text::width(first)).max(1);
        let painted = self.paint(Self::state_role(step.card.state), &one_line(step.why));
        let mut rows = text::wrap(&painted, room);
        if rows.len() > 2 {
            rows.truncate(2);
            let ellipsis = self.glyph(Glyph::Ellipsis);
            let kept = room.saturating_sub(text::width(ellipsis));
            rows[1] = format!("{}{ellipsis}", text::truncate(&rows[1], kept, ""));
        }
        for (index, row) in rows.iter().enumerate() {
            let lead = if index == 0 { first } else { rest };
            out.push(format!("{lead}{row}"));
        }
    }

    // ------------------------------------------------------------ elbow

    fn elbow(&self, step: &Step, out: &mut Vec<Line>) {
        let dot = match step.card.state {
            CardState::Running => self.paint(Role::Muted, self.glyph(Glyph::Bullet)),
            _ => self.mark(step, Glyph::Bullet),
        };
        let room = self.width.saturating_sub(text::width(step.verb) + 4);
        out.push(format!(
            "{dot} {}({})",
            self.bold(step.verb),
            self.summary(step, Role::Text, room)
        ));
        let lead = format!("  {}  ", self.paint(Role::Muted, self.glyph(Glyph::Elbow)));
        let under = " ".repeat(text::width(&lead));
        if step.failed() {
            self.why(step, &lead, &under, out);
            return;
        }
        let ellipsis = self.glyph(Glyph::Ellipsis);
        let mut body = step.card.body.iter();
        let said = if step.running() {
            let secs = step.took.unwrap_or_default().as_secs();
            self.paint(Role::Muted, &format!("Running{ellipsis} ({secs}s)"))
        } else {
            match step.kind {
                Kind::Read => format!("Read {}", step.result),
                Kind::Search => format!("Found {}", step.result),
                Kind::Edit => changed(step.result).unwrap_or_else(|| step.result.to_string()),
                _ => match body.next() {
                    Some(row) => row.clone(),
                    None if step.result.is_empty() => "Done".to_string(),
                    None => step.result.to_string(),
                },
            }
        };
        out.push(format!("{lead}{said}{}", self.notes(step)));
        out.extend(body.map(|row| format!("{under}{row}")));
    }

    // ------------------------------------------------------------ grouped

    fn grouped(&self, steps: &[Step], out: &mut Vec<Line>) {
        let folds = |step: &Step| matches!(step.kind, Kind::Read | Kind::Search) && !step.failed();
        let dot = self.theme.glyphs().bullets()[0];
        let corner = format!("  {} ", self.paint(Role::BorderMuted, self.glyph(Glyph::Corner)));
        let mut at = 0;
        while at < steps.len() {
            if at > 0 {
                out.push(String::new());
            }
            let step = &steps[at];
            if folds(step) {
                let run = steps[at..].iter().take_while(|step| folds(step)).count();
                let block = &steps[at..at + run];
                let head = match block.iter().any(Step::running) {
                    true => "Exploring",
                    false => "Explored",
                };
                out.push(format!("{} {}", self.paint(Role::Muted, dot), self.bold(head)));
                for (index, step) in block.iter().enumerate() {
                    let lead = match index {
                        0 => corner.clone(),
                        _ => "    ".to_string(),
                    };
                    let room = self.width.saturating_sub(text::width(step.verb) + 5);
                    // The file's own name is enough under a step that only looks.
                    let summary = match step.kind {
                        Kind::Read => file_name(step.card.summary),
                        _ => step.card.summary,
                    };
                    let card = Card { summary, ..step.card };
                    let about = self.summary(&Step { card, ..*step }, Role::Text, room);
                    let verb = self.paint(Role::Accent, step.verb);
                    out.push(format!("{lead}{verb} {about}{}", self.notes(step)));
                }
                at += run;
                continue;
            }
            at += 1;
            let mark = match step.card.state {
                CardState::Running => self.paint(Role::Muted, dot),
                CardState::Success => self.paint(Role::Success, dot),
                _ => self.mark(step, Glyph::Bullet),
            };
            let word = match (step.kind, step.card.state) {
                (_, CardState::Error) => format!("Failed {}", step.card.name),
                (_, CardState::Warning) => format!("Did not run {}", step.card.name),
                (Kind::Edit, CardState::Running) => agent_word(step, "Editing"),
                (Kind::Edit, _) => agent_word(step, "Edited"),
                (Kind::Run, CardState::Running) => agent_word(step, "Running"),
                (Kind::Run, _) => agent_word(step, "Ran"),
                _ => step.verb.to_string(),
            };
            let changes = match (step.kind, step.result.split_once(' ')) {
                (Kind::Edit, Some((added, removed))) if added.starts_with('+') => format!(
                    " ({} {})",
                    self.paint(Role::Success, added),
                    self.paint(Role::Error, removed)
                ),
                _ => String::new(),
            };
            let room = self
                .width
                .saturating_sub(text::width(&word) + text::width(&changes) + 3);
            out.push(format!(
                "{mark} {} {}{changes}{}",
                self.bold(&word),
                self.summary(step, Role::Text, room),
                self.notes(step)
            ));
            if step.failed() {
                self.why(step, &corner, "    ", out);
            } else if step.kind == Kind::Edit && !step.running() {
                out.extend(step.card.body.iter().map(|row| format!("    {row}")));
            } else if !step.card.body.is_empty() {
                for (index, row) in step.card.body.iter().enumerate() {
                    let lead = if index == 0 { corner.as_str() } else { "    " };
                    out.push(format!("{lead}{row}"));
                }
            } else if step.kind == Kind::Other && !step.result.is_empty() {
                out.push(format!("{corner}{}", self.paint(Role::Muted, step.result)));
            }
        }
    }

    // ------------------------------------------------------------ blocks

    /// `row` on a band of `back` across the width; what resets inside it goes back to the band.
    fn band(&self, back: Role, row: &str) -> Line {
        let back = self.theme.bg(back);
        let row = self.cut(row, self.width);
        let row = text::pad_right(&row, self.width).replace(RESET, &format!("{RESET}{back}"));
        format!("{back}{row}{RESET}")
    }

    fn block(&self, step: &Step, out: &mut Vec<Line>) {
        let back = match step.card.state {
            CardState::Success => Role::DiffAddBg,
            CardState::Error => Role::DiffDelBg,
            CardState::Running | CardState::Warning => Role::Surface,
        };
        let prompt = agent_word(step, "$");
        let name = match (step.kind, step.failed()) {
            (Kind::Run, false) => prompt.as_str(),
            _ => step.card.name,
        };
        let mark = match step.card.state {
            CardState::Success => String::new(),
            _ => format!("{} ", self.mark(step, Glyph::Bullet)),
        };
        let gap = if step.kind == Kind::Run { " " } else { "  " };
        let room = self
            .width
            .saturating_sub(text::width(&mark) + text::width(name) + 4);
        let about = match step.kind {
            Kind::Run => Role::Text,
            _ => Role::Accent,
        };
        out.push(self.band(back, ""));
        out.push(self.band(
            back,
            &format!(
                " {mark}{}{gap}{}",
                self.bold(name),
                self.summary(step, about, room)
            ),
        ));
        if step.failed() {
            let mut why = Vec::new();
            self.why(step, " ", " ", &mut why);
            out.extend(why.iter().map(|row| self.band(back, row)));
        } else if step.card.body.is_empty() && !step.result.is_empty() {
            out.push(self.band(back, &format!(" {}", self.paint(Role::Muted, step.result))));
        } else {
            out.extend(
                step.card
                    .body
                    .iter()
                    .map(|row| self.band(back, &format!(" {row}"))),
            );
        }
        if !step.card.facts.is_empty() {
            out.push(self.band(back, &self.notes(step)));
        }
        out.push(self.band(back, ""));
    }

    // ------------------------------------------------------------ rail

    fn rail(&self, step: &Step, out: &mut Vec<Line>) {
        let bar = self.paint(Self::state_role(step.card.state), self.glyph(Glyph::SideBar));
        let mark = match step.failed() {
            true => format!("{} ", self.mark(step, Glyph::Bullet)),
            false => String::new(),
        };
        let name = format!("{:6}", step.card.name);
        let took = step.took_text();
        let right = match step.card.state {
            CardState::Success => joined(&[step.result, &took], "  "),
            _ => took,
        };
        let used = text::width(&mark) + text::width(&name) + text::width(&right) + 4;
        let left = format!(
            "{bar} {mark}{} {}{}",
            self.bold(&name),
            self.summary(step, Role::Muted, self.width.saturating_sub(used).max(8)),
            self.notes(step)
        );
        out.push(self.ends(&left, &self.paint(Role::Muted, &right)));
        let lead = format!("{bar} ");
        self.why(step, &lead, &lead, out);
        if step.running() {
            out.extend(step.card.body.iter().map(|row| format!("{lead}{row}")));
        }
    }

    // ------------------------------------------------------------ metro

    fn metro(&self, steps: &[Step], out: &mut Vec<Line>) {
        let line = self.paint(Role::Accent, self.glyph(Glyph::MetroLine));
        out.push(line.clone());
        // Until when the call on the line itself runs: what starts before that branches off.
        let mut busy: Option<Duration> = None;
        for step in steps {
            let branch = step.start.zip(busy).is_some_and(|(start, end)| start < end);
            let station = match (step.card.state, step.kind) {
                (CardState::Success, Kind::Read | Kind::Search) => {
                    self.paint(Role::Accent, self.glyph(Glyph::Bullet))
                }
                _ => self.mark(step, Glyph::Bullet),
            };
            let lead = match branch {
                true => format!(
                    "{}{station} ",
                    self.paint(Role::Accent, self.glyph(Glyph::MetroBranch))
                ),
                false => format!("{station}   "),
            };
            let right = match step.card.state {
                CardState::Success => step.result.to_string(),
                CardState::Running if branch => "at the same time".to_string(),
                _ => step.took_text(),
            };
            let name = format!("{:6}", step.card.name);
            let used = text::width(&lead) + text::width(&name) + text::width(&right) + 2;
            let role = if step.running() { Role::Text } else { Role::Muted };
            let left = format!(
                "{lead}{} {}{}",
                self.bold(&name),
                self.summary(step, role, self.width.saturating_sub(used).max(8)),
                self.notes(step)
            );
            out.push(self.ends(&left, &self.paint(Role::Muted, &right)));
            let under = format!("{line}   ");
            self.why(step, &under, &under, out);
            if step.running() && !step.card.body.is_empty() {
                let open = self.paint(Role::Accent, self.glyph(Glyph::MetroOpen));
                out.extend(step.card.body.iter().map(|row| format!("{open}   {row}")));
            } else {
                out.push(line.clone());
            }
            if !branch {
                busy = step.end();
            }
        }
    }

    // ------------------------------------------------------------ timeline

    fn timeline(&self, steps: &[Step], out: &mut Vec<Line>) {
        const TIME: usize = 7;
        const ABOUT: usize = 22;
        let names = steps
            .iter()
            .map(|step| text::width(step.card.name))
            .max()
            .unwrap_or(0)
            .clamp(6, 20);
        let icon = text::width(self.glyph(Glyph::Success));
        // What is left for the summary and the bar beside the icon, the name and the time.
        let changes = steps
            .iter()
            .filter(|step| step.kind == Kind::Edit)
            .map(|step| text::width(step.result) + 1)
            .max()
            .unwrap_or(0);
        let free = self.width.saturating_sub(icon + names + TIME + 3 + changes);
        let span = steps.iter().filter_map(Step::end).max();
        let span = span.map(|span| span.max(Duration::from_millis(1)));
        // The summary gives way to the bar first, and the bar goes when neither has room.
        let about = free.saturating_sub(20).clamp(8, ABOUT);
        let cells = free.saturating_sub(about + 1);
        let cells = if span.is_some() && cells >= 8 { cells } else { 0 };
        let about = if cells == 0 { free.min(ABOUT) } else { about };
        if let Some(span) = span
            && cells > 0
        {
            let mut scale = String::new();
            let quarter = cells / 4;
            for at in 0..4u32 {
                let time = match at {
                    0 => "0s".to_string(),
                    _ => format_duration(span * at / 4),
                };
                let column = quarter * at as usize;
                // A label that would run into the one before it is left out.
                if scale.len() <= column && (at == 0 || time.len() < quarter) {
                    scale.push_str(&" ".repeat(column - scale.len()));
                    scale.push_str(&time);
                    scale.push(' ');
                }
            }
            let lead = " ".repeat(icon + names + about + 3);
            out.push(self.paint(Role::Muted, &format!("{lead}{}", scale.trim_end())));
        }
        for step in steps {
            let mark = match step.card.state {
                CardState::Success => self.paint(Role::Success, self.glyph(Glyph::Success)),
                _ => self.mark(step, Glyph::Success),
            };
            // What a failed call was about matters more than when it ran.
            let wide = step.failed() && cells > 0 && text::width(&one_line(step.card.summary)) >= about;
            let (column, room) = match (wide, cells) {
                (true, _) => (about + cells, about + cells - 1),
                (false, 0) => (about, about),
                _ => (about, about - 1),
            };
            let shown = self.summary(step, Role::Muted, room);
            let shown = text::pad_right(&shown, column);
            let bar = match (span, step.start, step.end()) {
                _ if cells == 0 || wide => String::new(),
                (Some(span), Some(start), Some(end)) => {
                    let at = |time: Duration| {
                        (time.as_secs_f64() / span.as_secs_f64() * cells as f64).round() as usize
                    };
                    let from = at(start).min(cells - 1);
                    let to = at(end).clamp(from + 1, cells);
                    let role = match (step.card.state, step.kind) {
                        (CardState::Success, Kind::Read | Kind::Search) => Role::Accent,
                        (state, _) => Self::state_role(state),
                    };
                    let track = self.glyph(Glyph::Track);
                    format!(
                        "{}{}{}",
                        self.paint(Role::BorderMuted, &track.repeat(from)),
                        self.paint(role, &self.glyph(Glyph::ProgressFull).repeat(to - from)),
                        self.paint(Role::BorderMuted, &track.repeat(cells - to)),
                    )
                }
                // Not recorded: no bar rather than a made-up one.
                _ => " ".repeat(cells),
            };
            let time = self.paint(Role::Muted, &format!("{:>TIME$}", step.took_text()));
            let name = self.cut(step.card.name, names);
            let name = self.bold(&text::pad_right(&name, names));
            let mut notes = self.notes(step);
            if step.kind == Kind::Edit && !step.result.is_empty() {
                notes = format!(" {}{notes}", self.paint(Role::Muted, step.result));
            }
            let row = format!("{mark} {name} {shown}{bar} {time}{notes}");
            out.push(self.cut(&row, self.width));
            let rule = self.paint(Role::BorderMuted, self.glyph(Glyph::TreeLine));
            let lead = format!("  {rule} ");
            self.why(step, &lead, &lead, out);
            if step.running() && step.kind == Kind::Run {
                out.extend(step.card.body.iter().map(|row| format!("{lead}{row}")));
            }
        }
    }

    // ------------------------------------------------------------ ledger

    fn ledger(&self, steps: &[Step], done: bool, out: &mut Vec<Line>) {
        const TOTAL: usize = 18;
        // A narrow window has no column for the clock.
        let clocked = self.width >= 50;
        for step in steps {
            let time = match clocked {
                true => format!("{:8}  ", step.clock),
                false => String::new(),
            };
            let mark = match step.failed() {
                true => format!("{} ", self.mark(step, Glyph::Bullet)),
                false => String::new(),
            };
            let name = format!("{:7}", step.card.name);
            let (role, result) = match step.card.state {
                CardState::Running => (Role::Accent, "running"),
                CardState::Success => (Role::Muted, step.result),
                CardState::Warning => (Role::Warning, "not run"),
                CardState::Error => (Role::Error, "failed"),
            };
            let right = format!("{} {:>7}", self.paint(role, result), step.took_text());
            let used = time.len() + text::width(&mark) + text::width(&name) + text::width(&right);
            let room = self.width.saturating_sub(used + 3).max(8);
            let left = format!(
                "{}{mark}{} {}{}",
                self.paint(Role::Muted, &time),
                self.bold(&name),
                self.summary(step, Role::Text, room),
                self.notes(step)
            );
            let leaders = self
                .width
                .saturating_sub(text::width(&left) + text::width(&right) + 2);
            let left = match leaders {
                0 => left,
                count => format!(
                    "{left} {}",
                    self.paint(Role::BorderMuted, &self.glyph(Glyph::Track).repeat(count))
                ),
            };
            out.push(self.ends(&left, &right));
            let under = " ".repeat(time.len().max(2));
            self.why(step, &under, &under, out);
            if step.running() {
                out.extend(step.card.body.iter().map(|row| format!("{under}{row}")));
            }
        }
        if !done {
            return;
        }
        let rule = self.glyph(Glyph::ProgressEmpty).repeat(TOTAL.min(self.width));
        out.push(self.ends("", &self.paint(Role::BorderMuted, &rule)));
        let count = steps.len();
        let entries = format!("{count} entr{}", if count == 1 { "y" } else { "ies" });
        let total = match total(steps) {
            Some(total) => format!("    {}", self.bold(&format_duration(total))),
            None => String::new(),
        };
        out.push(self.ends("", &format!("{}{total}", self.paint(Role::Muted, &entries))));
    }

    // ------------------------------------------------------------ line and hidden

    /// The calls that failed and the commands that ended badly, which the quietest styles still
    /// show: the first with the reason, the second with the last lines they printed.
    fn failures(&self, steps: &[Step], out: &mut Vec<Line>) {
        for step in steps.iter().filter(|step| step.failed() || step.bad_exit) {
            let mark = match step.failed() {
                true => self.mark(step, Glyph::Fail),
                false => self.paint(Role::Warning, self.glyph(Glyph::Warning)),
            };
            let name = step.card.name;
            let room = self.width.saturating_sub(text::width(name) + 3);
            out.push(format!(
                "{mark} {} {}{}",
                self.bold(name),
                self.summary(step, Role::Muted, room),
                self.notes(step)
            ));
            self.why(step, "  ", "  ", out);
            if step.bad_exit {
                out.extend(step.card.body.iter().map(|row| format!("  {row}")));
            }
        }
    }

    fn quiet(&self, steps: &[Step], done: bool, out: &mut Vec<Line>) {
        self.failures(steps, out);
        if done {
            let count = steps.len();
            let mut said = format!("{count} step{}", if count == 1 { "" } else { "s" });
            if let Some(total) = total(steps) {
                said.push_str(&format!(", {}", format_duration(total)));
            }
            out.push(self.paint(Role::Muted, &said));
            return;
        }
        let finished = steps.iter().filter(|step| !step.running()).count();
        let note = match finished {
            0 => String::new(),
            count => format!("   {count} done"),
        };
        let what = match steps.iter().rev().find(|step| step.running()) {
            Some(step) => {
                let verb = match step.kind {
                    Kind::Read => agent_word(step, "reading"),
                    Kind::Search => agent_word(step, "searching"),
                    Kind::Edit => agent_word(step, "editing"),
                    Kind::Run => agent_word(step, "running"),
                    Kind::Other => step.card.name.to_string(),
                };
                format!("{verb} {}", one_line(step.card.summary))
            }
            None => "thinking".to_string(),
        };
        let what = self.cut(&what, self.width.saturating_sub(note.len()));
        out.push(format!("{what}{}", self.paint(Role::Muted, &note)));
    }
}

/// From the first start to the last end, when every call says when it ran.
fn total(steps: &[Step]) -> Option<Duration> {
    let mut first = None::<Duration>;
    let mut last = Duration::ZERO;
    for step in steps {
        let start = step.start?;
        first = Some(first.map_or(start, |first| first.min(start)));
        last = last.max(step.end()?);
    }
    Some(last.saturating_sub(first?))
}

/// `word` with the sub-agent's name before it, when the call is one of a sub-agent.
fn agent_word(step: &Step, word: &str) -> String {
    match step.verb.rsplit_once("] ") {
        Some((agent, _)) => format!("{agent}] {word}"),
        None => word.to_string(),
    }
}

/// `+1 -2` in words.
fn changed(result: &str) -> Option<String> {
    let (added, removed) = result.split_once(' ')?;
    let lines = |count: &str| if count == "1" { "line" } else { "lines" };
    let (added, removed) = (added.strip_prefix('+')?, removed.strip_prefix('-')?);
    Some(format!(
        "Added {added} {}, removed {removed} {}",
        lines(added),
        lines(removed)
    ))
}

fn file_name(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['/', '\\']);
    match trimmed.rsplit(['/', '\\']).next() {
        Some(name) if !name.is_empty() && !path.contains("://") => name,
        _ => path,
    }
}

fn joined(parts: &[&str], between: &str) -> String {
    let parts: Vec<&str> = parts.iter().copied().filter(|part| !part.is_empty()).collect();
    parts.join(between)
}

/// A group of calls in `style`, without the blank row above it. `done` says the group is over;
/// `elbow`, `blocks` and `rail` are handed their calls one at a time. No row is wider than
/// `width`, and `hidden` gives no row at all for calls that did not fail.
pub fn render(style: Style, steps: &[Step], done: bool, width: usize, theme: &Theme) -> Vec<Line> {
    let draw = Draw { width, theme };
    let mut out = Vec::new();
    if steps.is_empty() || width == 0 {
        return out;
    }
    match style {
        Style::Elbow => steps.iter().for_each(|step| draw.elbow(step, &mut out)),
        Style::Blocks => steps.iter().for_each(|step| draw.block(step, &mut out)),
        Style::Rail => steps.iter().for_each(|step| draw.rail(step, &mut out)),
        Style::Grouped => draw.grouped(steps, &mut out),
        Style::Metro => draw.metro(steps, &mut out),
        Style::Timeline => draw.timeline(steps, &mut out),
        Style::Ledger => draw.ledger(steps, done, &mut out),
        Style::Line => draw.quiet(steps, done, &mut out),
        Style::Hidden => draw.failures(steps, &mut out),
    }
    for row in &mut out {
        if text::width(row) > width {
            *row = draw.cut(row, width);
        }
    }
    out
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::glyphs::GlyphLevel;

    const STYLES: [Style; 9] = [
        Style::Elbow,
        Style::Grouped,
        Style::Blocks,
        Style::Rail,
        Style::Metro,
        Style::Timeline,
        Style::Ledger,
        Style::Line,
        Style::Hidden,
    ];

    /// A call; `times` are when it began and how long it took, in milliseconds.
    fn step<'a>(
        state: CardState,
        kind: Kind,
        name: &'a str,
        summary: &'a str,
        times: Option<(u64, u64)>,
    ) -> Step<'a> {
        Step {
            card: Card {
                state,
                name,
                summary,
                link: None,
                body: &[],
                facts: &[],
            },
            kind,
            verb: name,
            result: "",
            why: "",
            bad_exit: false,
            start: times.map(|(start, _)| Duration::from_millis(start)),
            took: times.map(|(_, took)| Duration::from_millis(took)),
            clock: if times.is_some() { "14:05:01" } else { "" },
        }
    }

    fn plain(rows: &[Line]) -> Vec<String> {
        rows.iter().map(|row| text::strip_ansi(row)).collect()
    }

    /// Calls of every kind and state; the last still runs.
    fn mixed<'a>(body: &'a [Line], facts: &'a [String], times: bool) -> Vec<Step<'a>> {
        let at = |start, took| times.then_some((start, took));
        let mut read = step(
            CardState::Success,
            Kind::Read,
            "read",
            "src/auth/login.rs",
            at(0, 800),
        );
        read.result = "214 lines";
        let mut search = step(CardState::Success, Kind::Search, "grep", "expires", at(200, 1100));
        search.result = "6 matches";
        let mut edit = step(
            CardState::Success,
            Kind::Edit,
            "edit",
            "src/auth/login.rs",
            at(1700, 800),
        );
        edit.result = "+1 -1";
        edit.card.body = body;
        edit.card.facts = facts;
        let mut failed = step(CardState::Error, Kind::Read, "read", "missing.rs", at(2600, 3));
        failed.why = "no such file";
        let mut refused = step(
            CardState::Warning,
            Kind::Run,
            "shell",
            "rm -rf target",
            at(2700, 1),
        );
        refused.why = "permission denied by the user";
        let mut running = step(
            CardState::Running,
            Kind::Run,
            "[scout] shell",
            "cargo test --workspace",
            at(2800, 90_000),
        );
        running.card.body = body;
        vec![read, search, edit, failed, refused, running]
    }

    #[test]
    fn every_style_fits_every_width_at_every_glyph_level() {
        let body = ["1 +a line of output that is long enough to be cut somewhere".to_string()];
        let facts = ["1 secret redacted".to_string()];
        for level in [GlyphLevel::Unicode, GlyphLevel::Nerd, GlyphLevel::Ascii] {
            let theme = Theme::dark().with_glyphs(level);
            for times in [true, false] {
                let steps = mixed(&body, &facts, times);
                for style in STYLES {
                    for width in 0..=120 {
                        for done in [true, false] {
                            for row in render(style, &steps, done, width, &theme) {
                                assert!(text::width(&row) <= width, "{style:?} {level} {width}: {row:?}");
                                assert!(
                                    level != GlyphLevel::Ascii || text::strip_ansi(&row).is_ascii(),
                                    "{style:?} {width}: {row:?}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_call_that_failed_or_was_refused_is_shown_with_its_reason_in_every_style() {
        let theme = Theme::dark();
        let steps = mixed(&[], &[], true);
        for style in STYLES {
            for width in [40, 100] {
                for done in [true, false] {
                    let shown = plain(&render(style, &steps, done, width, &theme)).join("\n");
                    for wanted in [
                        "read",
                        "missing.rs",
                        "no such file",
                        "shell",
                        "rm -rf",
                        "permission",
                    ] {
                        assert!(shown.contains(wanted), "{style:?} {width}: {wanted}\n{shown}");
                    }
                }
            }
        }
    }

    #[test]
    fn calls_that_overlap_are_overlapping_bars_and_a_branch() {
        let theme = Theme::dark();
        let at = |name, start, took| step(CardState::Success, Kind::Other, name, "x", Some((start, took)));
        let steps = [at("one", 0, 1000), at("two", 500, 1000), at("three", 1500, 500)];
        let shown = plain(&render(Style::Timeline, &steps, true, 80, &theme));
        let bar = |row: &str| {
            let cells: Vec<usize> = row
                .chars()
                .enumerate()
                .filter(|(_, c)| *c == '━')
                .map(|(column, _)| column)
                .collect();
            (cells[0], cells[cells.len() - 1])
        };
        let (one, two, three) = (bar(&shown[1]), bar(&shown[2]), bar(&shown[3]));
        assert!(two.0 > one.0 && two.0 <= one.1, "{shown:#?}");
        assert!(three.0 > two.1, "{shown:#?}");
        // The scale is that of the calls' own span.
        assert!(
            shown[0].contains("0s") && shown[0].contains("500ms"),
            "{shown:#?}"
        );

        let metro = plain(&render(Style::Metro, &steps, true, 80, &theme));
        let branches: Vec<&String> = metro.iter().filter(|row| row.starts_with('┣')).collect();
        assert_eq!(branches.len(), 1, "{metro:#?}");
        assert!(branches[0].contains("two"), "{metro:#?}");
    }

    #[test]
    fn a_call_without_a_time_has_no_bar_and_no_clock() {
        let theme = Theme::dark();
        let steps = [step(CardState::Success, Kind::Read, "read", "a.rs", None)];
        let timeline = plain(&render(Style::Timeline, &steps, true, 80, &theme));
        assert_eq!(timeline.len(), 1, "{timeline:?}");
        assert!(
            !timeline[0].contains('━') && timeline[0].contains("a.rs"),
            "{timeline:?}"
        );
        let ledger = plain(&render(Style::Ledger, &steps, true, 80, &theme));
        assert!(ledger[0].starts_with("          read"), "{ledger:?}");
        // Nor a total that would be made up.
        let quiet = plain(&render(Style::Line, &steps, true, 80, &theme));
        assert_eq!(quiet, ["1 step"]);
        assert!(render(Style::Hidden, &steps, true, 80, &theme).is_empty());
    }
}
