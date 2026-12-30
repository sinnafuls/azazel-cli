//! `/style`: ready-made looks. A style is a shortcut that writes the separate settings; there is
//! no `tui.style` key. The picker previews the one under the cursor on a small fixed example,
//! drawn by what draws the session.

use std::cell::Cell;
use std::time::{Duration, Instant};

use azazel_agent::ToolOutput;
use azazel_core::config::{
    Indicator, InputShape, MessageStyle, StatusPreset, StatusSeparator, StatuslineConfig, ToolStyle,
};
use azazel_core::{Config, LoadOptions, Paths};
use azazel_tui::components::composer::{self, Footer, Panel, Scene, Shape};
use azazel_tui::components::select::ListMouse;
use azazel_tui::components::shimmer;
use azazel_tui::components::tool_card::styles;
use azazel_tui::mouse::MouseKind;
use azazel_tui::{Composer, Editor, Glyph, Hint, Line, Role, SelectItem, SelectList, Spinner, Theme, text};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::json;

use super::backend::Billing;
use super::overlay::{Overlay, Widget};
use super::running::When;
use super::statusedit::Step;
use super::statusline::{self, Layout};
use super::{Tui, indicator_mode, view};
use crate::settings::store::{Changes, Store, shown};

/// Rows the list keeps when the preview is shown above it.
const LIST_ROWS: usize = 6;
/// The most rows the preview takes, and the fewest it is worth showing in.
const PREVIEW_ROWS: usize = 24;
const PREVIEW_MIN: usize = 8;
/// The rows of the example's message that a cut preview keeps.
const MESSAGE_ROWS: usize = 3;

pub(super) struct Style {
    pub name: &'static str,
    title: &'static str,
    about: &'static str,
    input: InputShape,
    tool_style: ToolStyle,
    indicator: Indicator,
    separator: StatusSeparator,
    message_style: MessageStyle,
    /// The status line preset it brings. None leaves the user's, unless it is one that only
    /// another style sets.
    preset: Option<StatusPreset>,
    theme: &'static str,
}

macro_rules! styles {
    ($($name:literal $title:literal $input:ident $tools:ident $indicator:ident $separator:ident
       $message:ident $preset:ident $theme:literal $about:literal;)+) => {
        pub(super) const STYLES: &[Style] = &[$(Style {
            name: $name,
            title: $title,
            about: $about,
            input: InputShape::$input,
            tool_style: ToolStyle::$tools,
            indicator: Indicator::$indicator,
            separator: StatusSeparator::$separator,
            message_style: MessageStyle::$message,
            preset: styles!(@preset $preset),
            theme: $theme,
        }),+];
    };
    (@preset Keep) => { None };
    (@preset $preset:ident) => { Some(StatusPreset::$preset) };
}

// name, title, input, tool style, indicator, separator, message style, preset, theme
styles! {
    "azazel" "azazel" Rules Card Shimmer Dot Band Keep "dark"
        "Cards for tool calls, and the work shown in the rule above the input.";
    "claude" "Claude" Claude Elbow Star Dot Band Claude "clay"
        "Dots and elbows, a star while it works, plain rules around the input.";
    "codex" "Codex" Codex Grouped Bullet Dot Tall Codex "slate"
        "Reads and searches fold into one step, over a filled input band.";
    "pi" "Pi" Pi Blocks Dots Dot Padded Pi "violet"
        "Each call is a block of colour, with the numbers in the footer.";
    "band" "Status band" Band Compact Shimmer Round Band Keep "dark"
        "A rounded status band hooks down into the prompt.";
    "box" "Rounded box" Box Card Shimmer Chevron Band Keep "nord"
        "The status line is the top edge of a box around the input.";
    "borderless" "Borderless" Bare Compact Kitt Slash Plain Keep "slate"
        "A prompt mark and a status line, with no frame.";
    "top-rule" "Top rule" Dock Elbow Shimmer Dot Plain Keep "gruvbox-dark"
        "One rule with the model on it, open underneath.";
    "field" "Compact field" Field Rail Dots Bar Rail Keep "dracula"
        "A single filled row with coloured ends.";
    "rail" "Accent rail" Rail Rail Shimmer Powerline Rail Keep "dark"
        "One coloured edge runs down the input and the tool calls.";
    "fuse" "Fuse" Fuse Compact Breathe Dot Plain Keep "gruvbox-dark"
        "The line above the input is the context window burning down.";
    "metro" "Metro" Metro Metro Orbit Pills Stop Keep "dark"
        "The run is a line with stops, and your input is the next one.";
    "timeline" "Timeline" Bare Timeline Comet Gauge Plain Keep "nord"
        "Calls are bars on a clock, so slow steps stand out.";
    "cockpit" "Cockpit" Cockpit Rail Dots Dot Plain Keep "slate"
        "A small instrument panel on top of the input.";
    "ledger" "Ledger" Ledger Ledger Breathe Bar Time Keep "phosphor"
        "A log book: the time on the left, the result on the right.";
    "hush" "Hush" Hush Line Breathe Dot Right Keep "light"
        "Almost nothing, until something needs you.";
    "drift" "Drift" Claude Line Tide Pills Band Keep "dark"
        "One line per run of calls and a wave that follows the writing speed.";
}

/// Presets that only a style sets: another style takes them off again.
fn borrowed(preset: StatusPreset) -> bool {
    matches!(
        preset,
        StatusPreset::Claude | StatusPreset::Codex | StatusPreset::Pi
    )
}

impl Style {
    /// The preset picking this style writes while `now` is set; none when it leaves it alone.
    fn preset_from(&self, now: StatusPreset) -> Option<StatusPreset> {
        self.preset
            .or_else(|| borrowed(now).then_some(StatusPreset::Default))
    }

    /// What picking the style writes, as `(key, value)`; the theme, when asked for, is last.
    fn changes(&self, preset: StatusPreset, colours: bool) -> Vec<(&'static str, String)> {
        let mut out = vec![
            ("tui.input", self.input.as_str()),
            ("tui.tool_style", self.tool_style.as_str()),
            ("tui.message_style", self.message_style.as_str()),
            ("tui.indicator", self.indicator.as_str()),
            ("statusline.separator", self.separator.as_str()),
        ];
        if let Some(preset) = self.preset_from(preset) {
            out.push(("statusline.preset", preset.as_str()));
        }
        if colours {
            out.push(("tui.theme", self.theme));
        }
        out.into_iter()
            .map(|(key, value)| (key, value.to_string()))
            .collect()
    }

    /// Whether the settings are the ones the style makes. Colours are not looked at.
    fn matches(&self, config: &Config) -> bool {
        let (tui, line) = (&config.tui, &config.statusline);
        tui.input == self.input
            && tui.tool_style == self.tool_style
            && tui.message_style == self.message_style
            && tui.indicator == self.indicator
            && line.separator == self.separator
            && match self.preset {
                Some(preset) => line.preset == preset,
                None => !borrowed(line.preset),
            }
    }
}

/// The style the settings are, when they are one.
fn current(config: &Config) -> Option<usize> {
    STYLES.iter().position(|style| style.matches(config))
}

/// The rows that complete `/style <name>`.
pub(super) fn completions() -> Vec<SelectItem> {
    STYLES
        .iter()
        .map(|style| SelectItem::new(format!("/style {}", style.name), style.about))
        .collect()
}

/// What `/style <args>` asks for: a style, and whether with its colours.
fn parse(args: &str) -> Result<(usize, bool), String> {
    let mut words = args.split_whitespace();
    let name = words.next().unwrap_or_default();
    let index = STYLES
        .iter()
        .position(|style| style.name == name)
        .ok_or_else(|| {
            let names: Vec<&str> = STYLES.iter().map(|style| style.name).collect();
            format!("no style named `{name}`; there are: {}", names.join(", "))
        })?;
    let colours = match (words.next(), words.next()) {
        (None, _) => false,
        (Some("colours" | "colors"), None) => true,
        _ => return Err(format!("usage: /style {name} [colours]")),
    };
    Ok((index, colours))
}

/// The values the configuration now has for what was written, and a line for each that another
/// layer (the project's config, the environment, `--set`) keeps as it is.
fn in_effect(
    paths: &Paths,
    options: LoadOptions,
    changes: Vec<(&'static str, String)>,
) -> (Vec<(&'static str, String)>, Vec<String>) {
    let Ok(store) = Store::open(paths.clone(), options, None, None, Changes::default()) else {
        return (changes, Vec::new());
    };
    let mut kept = Vec::new();
    let values = changes
        .into_iter()
        .map(|(key, wanted)| match store.value(key) {
            Some(toml::Value::String(now)) if *now != wanted => {
                let who = store.sources(key).first().map(|source| source.phrase());
                kept.push(format!(
                    "{key} stays {}, {}",
                    shown(store.value(key)),
                    who.unwrap_or_else(|| "set elsewhere".to_string())
                ));
                (key, now.clone())
            }
            _ => (key, wanted),
        })
        .collect();
    (values, kept)
}

/// The shape `tui.input` names; both lists are in one order.
fn shape(input: InputShape) -> Shape {
    let at = InputShape::ALL.iter().position(|other| *other == input);
    at.and_then(|at| Shape::ALL.get(at).copied()).unwrap_or_default()
}

/// The layout of a tool style that is not cards or compact rows.
fn layout(style: ToolStyle) -> Option<styles::Style> {
    match style {
        ToolStyle::Card | ToolStyle::Compact => None,
        ToolStyle::Elbow => Some(styles::Style::Elbow),
        ToolStyle::Grouped => Some(styles::Style::Grouped),
        ToolStyle::Blocks => Some(styles::Style::Blocks),
        ToolStyle::Rail => Some(styles::Style::Rail),
        ToolStyle::Metro => Some(styles::Style::Metro),
        ToolStyle::Timeline => Some(styles::Style::Timeline),
        ToolStyle::Ledger => Some(styles::Style::Ledger),
        ToolStyle::Line => Some(styles::Style::Line),
        ToolStyle::Hidden => Some(styles::Style::Hidden),
    }
}

/// A finished read, a finished edit and a running command, in the tool style `style`.
fn example_calls(style: ToolStyle, width: usize, theme: &Theme) -> Vec<Line> {
    let now = Instant::now();
    let ago = |seconds| now.checked_sub(Duration::from_secs(seconds)).unwrap_or(now);
    // A time of the example's own, so that it is never taken for the session's.
    let at = jiff::civil::date(2026, 1, 1)
        .at(14, 5, 9, 0)
        .to_zoned(jiff::tz::TimeZone::system())
        .map(|zoned| zoned.timestamp())
        .unwrap_or_default();
    let when = |began, ended| When { began, at, ended };
    let read_input = json!({"path": "src/cart.rs"});
    let read = ToolOutput::text("1\tpub fn total(items: &[Item]) -> u64 {\n2\t    0\n3\t}");
    let edit_input = json!({"path": "src/cart.rs"});
    let edit = ToolOutput::text("edited src/cart.rs").with_details(json!({
        "diff": "--- a/src/cart.rs\n+++ b/src/cart.rs\n@@ -2 +2 @@\n-    0\n+    items.iter().sum()\n",
    }));
    let finished = [
        ("read", &read_input, &read, when(ago(15), Some(ago(14)))),
        ("edit", &edit_input, &edit, when(ago(14), Some(ago(12)))),
    ];
    let shell = json!({"command": "cargo test"});
    let tail = ["running 12 tests".to_string()];
    let running = when(ago(12), None);
    let show = view::Show::default();
    let mut lines = Vec::new();
    if style == ToolStyle::Card {
        for (name, input, output, when) in finished {
            let call = view::Call {
                agent: None,
                name,
                input,
                output,
                elapsed: when.ended.map(|end| end.duration_since(when.began)),
            };
            lines.push(String::new());
            lines.extend(view::tool_card(call, show, width, theme));
        }
        lines.push(String::new());
        let elapsed = running.began.elapsed();
        lines.extend(view::tool_running(
            "shell", &shell, &tail, elapsed, false, width, theme,
        ));
        return lines;
    }
    let layout = layout(style);
    let mut drawn: Vec<view::Drawn> = finished
        .into_iter()
        .map(|(name, input, output, when)| {
            let call = view::Call {
                agent: None,
                name,
                input,
                output,
                elapsed: when.ended.map(|end| end.duration_since(when.began)),
            };
            match layout {
                None => view::tool_row(call, show, width, theme),
                Some(_) => view::tool_step(call, show, Some(when), width, theme),
            }
        })
        .collect();
    drawn.push(match layout {
        None => view::running_row("shell", &shell, &tail, running.began.elapsed(), false, theme),
        Some(_) => view::running_step(None, "shell", &shell, &tail, running, false, theme),
    });
    // Grouped calls are one block; the others are a block each.
    let size = if style.groups() { drawn.len() } else { 1 };
    for (at, block) in drawn.chunks(size).enumerate() {
        let rows = match layout {
            Some(layout) => view::step_rows(layout, block, false, width, theme),
            None => view::tool_rows(block, width, theme),
        };
        if !rows.is_empty() && (at == 0 || style != ToolStyle::Rail) {
            lines.push(String::new());
        }
        lines.extend(rows);
    }
    lines
}

/// The example in the look of `style`: a message, three calls and the input with its status
/// line. `status` is the user's `[statusline]`, whose own segments a style keeps.
fn example(style: &Style, status: &StatuslineConfig, width: usize, theme: &Theme) -> Vec<Line> {
    let mut lines = view::message(
        style.message_style,
        "fix the failing test",
        width,
        theme,
        &[],
        Some("14:05:09"),
    );
    lines.extend(example_calls(style.tool_style, width, theme));
    lines.push(String::new());

    let mut config = status.clone();
    config.separator = style.separator;
    config.preset = style.preset_from(status.preset).unwrap_or(status.preset);
    let (layout, _) = Layout::new(&config);
    let billing = Billing::Metered;
    let sample = statusline::sample(&billing);
    let (left, right) = sample.sides(&layout, None, width, theme);
    let working = shimmer::Working {
        mode: indicator_mode(style.indicator),
        tick: 12,
        pass: 12,
        spinner: Spinner::now_in(theme.glyphs()),
        wave: 1.0,
        running: 1,
        accent: None,
    };
    let what = "running shell";
    let activity = format!(
        "{}{}",
        working.line(what, text::width(what) + 10, theme),
        theme.paint(Role::Muted, &format!("{}12s", theme.glyph(Glyph::Separator))),
    );
    let prompt = theme.glyphs().prefix(Glyph::Prompt);
    let composer = Composer {
        prompt: &prompt,
        prompt_role: Role::ModeEdits,
        placeholder: "Ask anything",
        rule: Role::ModeEdits,
        status: Some(&activity),
        max_rows: 1,
    };
    let scene = Scene {
        // `hush` shows a status line only when something needs the user.
        footer: (style.input != InputShape::Hush).then_some(Footer {
            left: &left,
            right: &right,
            separator: layout.separator,
            context: sample.context,
        }),
        context: sample.context,
        busy: true,
        above: true,
        clock: (14, 5),
        panel: Panel {
            step: Some("shell cargo test 12s"),
            speed: Some(48.0),
            speeds: &[31.0, 44.0, 52.0, 48.0],
            tokens: (12_400, 1_200),
            cost: Some("$0.42"),
        },
    };
    let editor = Editor::new();
    let (input, _) = composer::render_shape(shape(style.input), &editor, &composer, &scene, width, 40, theme);
    lines.extend(input);
    lines
}

/// `line` cut to `width` columns, with its colours switched off behind the cut.
fn fit(line: Line, width: usize, theme: &Theme) -> Line {
    if text::width(&line) <= width {
        return line;
    }
    let mut cut = text::truncate(&line, width, theme.glyph(Glyph::Ellipsis));
    if cut.contains('\x1b') {
        cut.push_str("\x1b[0m");
    }
    cut
}

pub(super) struct StylePicker {
    list: SelectList,
    /// Take the colours of the style too.
    colours: bool,
    /// `[statusline]` as it is, for the preview.
    status: StatuslineConfig,
    /// The terminal's background is light, for themes with two palettes.
    light: Option<bool>,
    /// The row of the last widget the switch was on, right above the list.
    switch_at: Cell<Option<usize>>,
}

impl StylePicker {
    fn new(config: &Config, light: Option<bool>, theme: &Theme) -> StylePicker {
        let now = current(config);
        let mark = theme.glyph(Glyph::RadioOn);
        let blank = " ".repeat(text::width(mark));
        let items = STYLES
            .iter()
            .enumerate()
            .map(|(at, style)| {
                let mark = if now == Some(at) { mark } else { &blank };
                SelectItem::new(style.name, format!("{mark} {}", style.about))
            })
            .collect();
        let mut list = SelectList::new(items);
        list.set_cursor(now.unwrap_or(0));
        StylePicker {
            list,
            colours: false,
            status: config.statusline.clone(),
            light,
            switch_at: Cell::new(None),
        }
    }

    /// The style under the cursor, and whether its colours are wanted.
    pub fn choice(&self) -> (usize, bool) {
        (self.list.selected().unwrap_or(0), self.colours)
    }

    pub fn on_key(&mut self, key: &KeyEvent) -> Step {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        self.list.clear_hover();
        match key.code {
            KeyCode::Esc => return Step::Cancelled,
            KeyCode::Char('c') if ctrl => return Step::Cancelled,
            KeyCode::Char('c') => self.colours = !self.colours,
            KeyCode::Enter => return Step::Save,
            KeyCode::Up => self.list.move_up(),
            KeyCode::Down => self.list.move_down(),
            KeyCode::PageUp => self.list.page_up(),
            KeyCode::PageDown => self.list.page_down(),
            _ => {}
        }
        Step::Pending
    }

    /// The mouse over the widget: a press selects a row, a second press on it picks it, and a
    /// press on the switch turns it.
    pub fn on_mouse(&mut self, kind: MouseKind, row: Option<usize>) -> Step {
        let switch = self.switch_at.get();
        if kind == MouseKind::Press && switch.is_some() && row == switch {
            self.colours = !self.colours;
            return Step::Pending;
        }
        let first = switch.map_or(0, |at| at + 1);
        let row = row.and_then(|row| row.checked_sub(first));
        match self.list.on_mouse(kind, row) {
            ListMouse::Again(_) => Step::Save,
            _ => Step::Pending,
        }
    }

    pub fn hints(&self, theme: &Theme) -> Vec<Hint> {
        let arrows = format!("{}{}", theme.glyph(Glyph::MoreUp), theme.glyph(Glyph::MoreDown));
        vec![
            Hint::new(arrows, "move"),
            Hint::new("c", "colours"),
            Hint::new("enter", "use it"),
            Hint::new("esc", "cancel"),
        ]
    }

    /// The preview of the style under the cursor, the colour switch and the list, in `rows`.
    pub fn widget(&self, width: usize, rows: usize, theme: &Theme) -> Widget {
        let mut lines = Vec::new();
        let (at, _) = self.choice();
        // The preview gives way to the list when the box is small. Its height does not change
        // with the style, so that the list stays where it is.
        let budget = rows.saturating_sub(LIST_ROWS + 2).min(PREVIEW_ROWS);
        if budget >= PREVIEW_MIN
            && let Some(style) = STYLES.get(at)
        {
            let own = self
                .colours
                .then(|| Theme::builtin_for(style.theme, self.light))
                .flatten()
                .map(|own| own.with_depth(theme.depth()).with_glyphs(theme.glyphs().level()));
            let title = format!("example: {}", style.title);
            lines.push(composer::rule(width, Some(&title), None, Role::Muted, theme));
            let mut body = example(style, &self.status, width, own.as_ref().unwrap_or(theme));
            // What does not fit goes from the tool calls, so that the message above them and
            // the input below stay in view.
            let room = budget - 1;
            let from = MESSAGE_ROWS.min(room / 3);
            let excess = body.len().saturating_sub(room);
            body.drain(from..from + excess);
            body.resize(room, String::new());
            lines.extend(body);
            lines.push(String::new());
        }
        // The switch goes too when there is only room for a row of the list.
        let switch = (rows > lines.len() + 1).then_some(lines.len());
        self.switch_at.set(switch);
        if switch.is_some() {
            let tick = theme.glyph(match self.colours {
                true => Glyph::CheckOn,
                false => Glyph::CheckOff,
            });
            lines.push(format!("{tick} use its colours too (c)"));
        }
        let first = lines.len();
        let mut lines: Vec<Line> = lines.into_iter().map(|line| fit(line, width, theme)).collect();
        let view = self.list.view(width, rows.saturating_sub(first).max(1), theme);
        lines.extend(view.lines);
        Widget {
            lines,
            cursor: None,
            scroll: view.scroll.map(|scroll| (first, scroll)),
        }
    }
}

impl Tui {
    /// `/style`: the picker.
    pub(super) fn open_style_picker(&mut self) {
        let config = &self.env.config;
        let picker = StylePicker::new(config, self.light_terminal, &self.theme);
        let now = match current(config).and_then(|at| STYLES.get(at)) {
            Some(style) => format!("current: {}", style.name),
            None => "current: your own mix".to_string(),
        };
        self.overlay = Some(Overlay::style(picker, now));
    }

    /// `/style <name> [colours]`.
    pub(super) fn style_command(&mut self, args: &str) {
        match parse(args) {
            Ok((index, colours)) => self.apply_style(index, colours),
            Err(why) => self.fail(&why),
        }
    }

    /// Writes the settings of a style to `~/.azazel/config.toml`, all at once, and draws with
    /// them from now on.
    pub(super) fn apply_style(&mut self, index: usize, colours: bool) {
        let Some(style) = STYLES.get(index) else {
            return;
        };
        let changes = style.changes(self.env.config.statusline.preset, colours);
        let values = changes
            .iter()
            .map(|(key, value)| (key.split('.').collect(), toml_edit::value(value.as_str())))
            .collect();
        let saved = crate::init::set_config_values(&self.env.paths.home_config(), values);
        let (values, kept) = match &saved {
            Ok(()) => {
                let options = match self.backend.local() {
                    Some(local) => local.app.load_options.clone(),
                    None => LoadOptions {
                        env: std::env::vars().collect(),
                        ..LoadOptions::default()
                    },
                };
                in_effect(&self.env.paths, options, changes)
            }
            Err(_) => (changes, Vec::new()),
        };
        // The theme first: what a change of tool style writes out is drawn in it.
        for (key, value) in values.into_iter().rev() {
            self.apply_setting(key, &toml::Value::String(value));
        }
        let what = match colours {
            true => format!("style: {}, with its colours", style.name),
            false => format!("style: {}", style.name),
        };
        match saved {
            Ok(()) if kept.is_empty() => self.info(&what),
            Ok(()) => self.warn(&format!("{what}; {}", kept.join("; "))),
            Err(e) => self.warn(&format!("{what}, for this session only: {e:#}")),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use azazel_tui::GlyphLevel;

    use super::*;

    fn config(toml: &str) -> Config {
        let table: toml::Table = toml::from_str(toml).unwrap();
        let mut config = Config::default();
        if let Some(tui) = table.get("tui") {
            config.tui = tui.clone().try_into().unwrap();
        }
        if let Some(line) = table.get("statusline") {
            config.statusline = line.clone().try_into().unwrap();
        }
        config
    }

    fn style(name: &str) -> &'static Style {
        &STYLES[parse(name).unwrap().0]
    }

    /// Writes a style into a scratch config holding `before`, and gives the file back.
    fn picked(before: &str, name: &str, colours: bool) -> toml::Table {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(&file, before).unwrap();
        let changes = style(name).changes(config(before).statusline.preset, colours);
        let values = changes
            .iter()
            .map(|(key, value)| (key.split('.').collect(), toml_edit::value(value.as_str())))
            .collect();
        crate::init::set_config_values(&file, values).unwrap();
        toml::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap()
    }

    #[test]
    fn every_style_names_what_exists_and_is_recognised() {
        assert_eq!(STYLES.len(), 17);
        for (at, style) in STYLES.iter().enumerate() {
            assert!(Theme::is_builtin(style.theme), "{}", style.theme);
            let written = picked("", style.name, false);
            let config = config(&written.to_string());
            assert_eq!(current(&config), Some(at), "{}", style.name);
        }
        assert_eq!(current(&Config::default()), Some(0));
        assert_eq!(current(&config("[tui]\ntool_style = \"hidden\"")), None);
    }

    #[test]
    fn every_input_shape_is_the_one_of_its_name() {
        for input in InputShape::ALL {
            let shape = format!("{:?}", shape(*input)).to_lowercase();
            assert_eq!(shape, input.as_str());
        }
    }

    #[test]
    fn picking_writes_its_keys_and_leaves_colours_and_the_rest_alone() {
        let before = "[tui]\ntheme = \"nord\"\nredact = false\n[statusline]\nleft = [\"mode\"]\n";
        let after = picked(before, "fuse", false);
        let expected: toml::Table = toml::from_str(
            "[tui]\ntheme = \"nord\"\nredact = false\ninput = \"fuse\"\ntool_style = \"compact\"\n\
             message_style = \"plain\"\nindicator = \"breathe\"\n\
             [statusline]\nleft = [\"mode\"]\nseparator = \"dot\"\n",
        )
        .unwrap();
        assert_eq!(after, expected);
        let coloured = picked(before, "fuse", true);
        assert_eq!(coloured["tui"]["theme"].as_str(), Some("gruvbox-dark"));
    }

    #[test]
    fn a_borrowed_preset_goes_back_to_the_default_and_your_own_stays() {
        let claude = picked("", "claude", false).to_string();
        let fuse = picked(&claude, "fuse", false);
        assert_eq!(fuse["statusline"]["preset"].as_str(), Some("default"));
        let own = picked("[statusline]\npreset = \"lean\"\n", "fuse", false);
        assert_eq!(own["statusline"]["preset"].as_str(), Some("lean"));
    }

    #[test]
    fn a_write_that_fails_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(&file, "tui = 3\n").unwrap();
        let values = vec![
            (vec!["statusline", "separator"], toml_edit::value("bar")),
            (vec!["tui", "input"], toml_edit::value("fuse")),
        ];
        assert!(crate::init::set_config_values(&file, values).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "tui = 3\n");
    }

    #[test]
    fn a_key_another_layer_sets_is_named_and_stays() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let project = dir.path().join("proj");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(project.join(".azazel")).unwrap();
        std::fs::write(project.join(".azazel/config.toml"), "[tui]\ninput = \"box\"\n").unwrap();
        let paths = Paths::discover(&project, Some(&home.to_string_lossy()));
        let options = LoadOptions {
            trusted: true,
            ..LoadOptions::default()
        };
        let changes = style("fuse").changes(StatusPreset::Default, false);
        let values = changes
            .iter()
            .map(|(key, value)| (key.split('.').collect(), toml_edit::value(value.as_str())))
            .collect();
        crate::init::set_config_values(&paths.home_config(), values).unwrap();
        let (values, kept) = in_effect(&paths, options, changes);
        assert!(values.contains(&("tui.input", "box".to_string())));
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert!(kept[0].contains("tui.input") && kept[0].contains("project"));
    }

    #[test]
    fn the_command_takes_a_name_and_colours() {
        assert!(!parse("fuse").unwrap().1);
        assert!(parse("fuse colours").unwrap().1);
        assert!(parse("fuse colors").unwrap().1);
        assert!(parse("fuse please").is_err());
        assert!(parse("nope").unwrap_err().contains("drift"));
    }

    fn picker(config: &Config) -> StylePicker {
        StylePicker::new(config, None, &Theme::dark())
    }

    fn press(picker: &mut StylePicker, code: KeyCode) -> Step {
        picker.on_key(&KeyEvent::new(code, KeyModifiers::NONE))
    }

    #[test]
    fn the_cursor_starts_on_the_present_style_and_colours_are_off() {
        let fuse = parse("fuse").unwrap().0;
        let mut picker = picker(&config(&picked("", "fuse", false).to_string()));
        assert_eq!(picker.choice(), (fuse, false));
        press(&mut picker, KeyCode::Char('c'));
        press(&mut picker, KeyCode::Down);
        assert_eq!(picker.choice(), (fuse + 1, true));
        assert!(matches!(press(&mut picker, KeyCode::Esc), Step::Cancelled));
    }

    #[test]
    fn the_picker_and_every_preview_fit_every_size() {
        for level in GlyphLevel::ALL {
            let theme = Theme::dark().with_glyphs(level);
            let mut picker = picker(&Config::default());
            picker.colours = true;
            for (at, style) in STYLES.iter().enumerate() {
                picker.list.set_cursor(at);
                for width in 0..=120 {
                    for rows in [1, 2, 5, 16, 24, 60] {
                        let widget = picker.widget(width, rows, &theme);
                        assert!(widget.lines.len() <= rows, "{at} {width}x{rows}");
                        for line in &widget.lines {
                            assert!(
                                text::width(line) <= width,
                                "{} {level:?} {width}x{rows}: {:?}",
                                style.name,
                                text::strip_ansi(line)
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_small_box_keeps_the_list_and_drops_the_preview() {
        let theme = Theme::dark();
        let picker = picker(&Config::default());
        let all = |rows| -> String {
            let lines = picker.widget(100, rows, &theme).lines;
            text::strip_ansi(&lines.join("\n")).to_string()
        };
        assert!(all(40).contains("fix the failing test"));
        assert!(all(40).contains("cargo test"));
        // A cut preview loses tool calls, not the message or the input.
        assert!(all(24).contains("fix the failing test"));
        assert!(all(24).contains("Ask anything"));
        assert!(!all(10).contains("fix the failing test"));
        assert!(all(10).contains("claude"));
    }
}
