//! The form an agent's questions are answered in: one question, or several with a row of tabs
//! to move between them and a last tab that shows the answers before they are sent.

use std::cell::RefCell;
use std::ops::Range;

use azazel_core::{AskKind, Excerpt, Question};
use azazel_tui::components::select::ListMouse;
use azazel_tui::components::{code, diff};
use azazel_tui::mouse::MouseKind;
use azazel_tui::{Editor, Glyph, Hint, Line, Role, SelectItem, SelectList, Theme, text};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::overlay::Widget;

/// The most rows the typed answer of a question takes.
const EDITOR_ROWS: usize = 3;
/// Rows of a list a long body always leaves room for.
const KEPT_FOR_LIST: usize = 6;
/// The longest name a question without a `header` gets in the row of tabs.
const TAB_WIDTH: usize = 16;
/// Between two tabs.
const TAB_GAP: &str = "  ";

/// One question and what has been answered to it so far.
struct Field {
    question: Question,
    /// The rows of a choice; empty for a typed answer.
    list: SelectList,
    /// Which options of a `Multiselect` are ticked, the user's own answer after them.
    picked: Vec<bool>,
    /// What the user wrote in place of each option, and last their own answer beside them. Empty
    /// where the question takes no typed answer.
    wording: Vec<Option<String>>,
    /// The answer being typed: to a `Text` question, or for the row `typing` names.
    editor: Editor,
    /// The row whose answer the user is typing: an option they edit, or `Other…`.
    typing: Option<usize>,
    /// `None` until the question is answered.
    answer: Option<Vec<String>>,
}

/// What a key did to a form.
pub enum Step {
    Pending,
    Cancelled,
    /// The answers, one list per question in their order; a question left open has none.
    Done(Vec<Vec<String>>),
}

pub struct Form {
    fields: Vec<Field>,
    /// The tab in view: a question, or `fields.len()` for the tab that sends the answers.
    at: usize,
    /// The row that lets the user type an answer, drawn in the symbols in use: `Other…`.
    other: String,
    /// The columns of each tab in the row of tabs last drawn.
    spans: RefCell<Vec<Range<usize>>>,
}

impl Field {
    fn new(question: Question, other: &str) -> Field {
        let mut field = Field {
            list: SelectList::new(Vec::new()),
            picked: Vec::new(),
            wording: Vec::new(),
            editor: Editor::new(),
            typing: None,
            answer: None,
            question,
        };
        let offered = field.offered();
        if field.question.allow_freeform && field.question.kind != AskKind::Text {
            field.wording = vec![None; offered.len() + 1];
        }
        field.picked = vec![false; offered.len().max(field.wording.len())];
        field.list.set_items(field.items(other));
        // A stray Enter gives the answer the agent would give.
        let start = field
            .question
            .recommended
            .as_ref()
            .and_then(|recommended| offered.iter().position(|option| option == recommended));
        field.list.set_cursor(start.unwrap_or(0));
        field
    }

    /// The answers the rows of the list stand for, in their order.
    fn offered(&self) -> Vec<String> {
        match self.question.kind {
            AskKind::Confirm => vec!["yes".to_string(), "no".to_string()],
            AskKind::Select | AskKind::Multiselect => self.question.options.clone(),
            AskKind::Text => Vec::new(),
        }
    }

    fn items(&self, other: &str) -> Vec<SelectItem> {
        let question = &self.question;
        let recommended = |answer: &str| match &question.recommended {
            Some(recommended) if recommended == answer => "recommended",
            _ => "",
        };
        let own = (!self.wording.is_empty()).then(|| SelectItem::new(other, "type your own answer"));
        match question.kind {
            AskKind::Text => Vec::new(),
            AskKind::Confirm => [
                SelectItem::new("Yes", recommended("yes")),
                SelectItem::new("No", recommended("no")),
            ]
            .into_iter()
            .chain(own)
            .collect(),
            AskKind::Select => question
                .options
                .iter()
                .map(|option| SelectItem::new(option.as_str(), recommended(option)))
                .chain(own)
                .collect(),
            AskKind::Multiselect => {
                let options = question
                    .options
                    .iter()
                    .map(|option| SelectItem::new(option.as_str(), recommended(option)));
                let mut items: Vec<SelectItem> = options
                    .chain(own)
                    .enumerate()
                    .zip(&self.picked)
                    .map(|((row, item), on)| match self.worded(row) {
                        Some(text) => SelectItem::new(text.replace('\n', " "), "").checked(*on),
                        None => item.checked(*on),
                    })
                    .collect();
                items.push(SelectItem::new("Done", "confirm the selection"));
                items
            }
        }
    }

    /// What the user wrote for row `row`, if anything.
    fn worded(&self, row: usize) -> Option<&str> {
        self.wording.get(row)?.as_deref()
    }

    /// Whether keys are typed into the editor rather than moving in the list.
    fn types(&self) -> bool {
        self.question.kind == AskKind::Text || self.typing.is_some()
    }

    /// Lets the user write the answer of row `row`, starting from what the row says. Nothing for
    /// a row that is no answer (`Done`) or a question that takes no typed one.
    fn edit(&mut self, row: usize) {
        if row >= self.wording.len() {
            return;
        }
        let text = match self.worded(row) {
            Some(text) => text.to_string(),
            None => self.offered().get(row).cloned().unwrap_or_default(),
        };
        self.editor.set_text(&text);
        self.typing = Some(row);
    }

    /// Back from the editor to the options. Where one answer is given, what was typed is there
    /// again when the row is opened again; a tick box keeps the text it had.
    fn leave_editor(&mut self) {
        let Some(row) = self.typing.take() else {
            return;
        };
        if self.question.kind != AskKind::Multiselect {
            let text = self.editor.text().trim().to_string();
            self.wording[row] = (!text.is_empty()).then_some(text);
        }
    }

    /// Acts on row `index` of the list. True when the question is answered by it.
    fn choose(&mut self, index: usize, other: &str) -> bool {
        match self.question.kind {
            AskKind::Text => false,
            AskKind::Confirm | AskKind::Select => match self.offered().get(index) {
                Some(answer) => {
                    self.answer = Some(vec![answer.clone()]);
                    true
                }
                None => {
                    // "Other…": the answer is typed instead.
                    self.edit(index);
                    false
                }
            },
            // "Other…" with nothing written yet has nothing to tick.
            AskKind::Multiselect
                if index == self.question.options.len()
                    && index < self.wording.len()
                    && self.worded(index).is_none() =>
            {
                self.list.set_cursor(index);
                self.edit(index);
                false
            }
            AskKind::Multiselect => match self.picked.get_mut(index) {
                Some(flag) => {
                    *flag = !*flag;
                    self.list.set_items(self.items(other));
                    self.list.set_cursor(index);
                    false
                }
                None => {
                    let chosen = (0..self.picked.len())
                        .filter(|row| self.picked[*row])
                        .filter_map(|row| match self.worded(row) {
                            Some(text) => Some(text.to_string()),
                            None => self.question.options.get(row).cloned(),
                        })
                        .collect();
                    self.answer = Some(chosen);
                    true
                }
            },
        }
    }

    /// Takes what is typed. True when the form goes on from this question: always for a `Text`
    /// question, which nothing typed leaves open. Nothing typed for a row of a choice goes back
    /// to the options, and a tick box takes the text and is ticked.
    fn typed(&mut self, other: &str) -> bool {
        let typed = self.editor.text().trim().to_string();
        let Some(row) = self.typing else {
            self.answer = (!typed.is_empty()).then(|| vec![typed]);
            return true;
        };
        if self.question.kind == AskKind::Multiselect {
            let option = self.question.options.get(row);
            if !typed.is_empty() {
                self.picked[row] = true;
            } else if option.is_none() {
                self.picked[row] = false;
            }
            let changed = !typed.is_empty() && option != Some(&typed);
            self.wording[row] = changed.then_some(typed);
            self.typing = None;
            self.list.set_items(self.items(other));
            self.list.set_cursor(row);
            return false;
        }
        if typed.is_empty() {
            self.wording[row] = None;
            self.typing = None;
            return false;
        }
        // `yes` left as it was, or written again, is the plain answer.
        let plain = match self.question.kind {
            AskKind::Confirm => self
                .offered()
                .into_iter()
                .find(|word| word.eq_ignore_ascii_case(&typed)),
            _ => None,
        };
        self.answer = Some(vec![plain.unwrap_or(typed)]);
        true
    }

    /// The name of the question in the row of tabs.
    fn tab(&self, ellipsis: &str) -> String {
        match &self.question.header {
            Some(header) => text::sanitize(header),
            None => {
                let line = text::sanitize(self.question.text.lines().next().unwrap_or_default());
                text::truncate(&line, TAB_WIDTH, ellipsis)
            }
        }
    }

    /// What the question is about and the question itself, as rows `width` wide.
    fn body(&self, width: usize, theme: &Theme) -> Vec<Line> {
        let question = &self.question;
        let mut lines: Vec<Line> = Vec::new();
        let wrapped = |raw: &str, lines: &mut Vec<Line>| {
            for line in raw.lines() {
                match line.is_empty() {
                    true => lines.push(String::new()),
                    false => lines.extend(text::wrap(&text::sanitize(line), width)),
                }
            }
        };
        if let Some(context) = &question.context {
            wrapped(context, &mut lines);
            lines.push(String::new());
        }
        match &question.excerpt {
            Some(Excerpt::Code(source)) => {
                lines.extend(code::listing_wrapped(source.trim_end(), "", 1, width, theme));
                lines.push(String::new());
            }
            Some(Excerpt::Diff(patch)) => {
                lines.extend(diff::render_unified(patch.trim_end(), width, theme));
                lines.push(String::new());
            }
            None => {}
        }
        wrapped(&question.text, &mut lines);
        lines
    }
}

impl Form {
    /// A form for `questions`. `other` is the row that lets the user type an answer where a
    /// choice allows it.
    pub fn new(questions: Vec<Question>, other: &str) -> Form {
        Form {
            fields: questions
                .into_iter()
                .map(|question| Field::new(question, other))
                .collect(),
            at: 0,
            other: other.to_string(),
            spans: RefCell::new(Vec::new()),
        }
    }

    /// Every option of every list that takes several ticked, and the row that confirms them
    /// under the cursor: a form whose usual answer is "all of it".
    pub fn all_picked(mut self) -> Form {
        let other = self.other.clone();
        for field in &mut self.fields {
            if field.question.kind == AskKind::Multiselect {
                field.picked.fill(true);
                field.list.set_items(field.items(&other));
                field.list.set_cursor(field.picked.len());
            }
        }
        self
    }

    /// Only the first `rows` options of question `at` ticked, a list that takes several.
    pub fn first_picked(mut self, at: usize, rows: usize) -> Form {
        let other = self.other.clone();
        if let Some(field) = self.fields.get_mut(at) {
            let cursor = field.list.selected().unwrap_or(0);
            for (row, on) in field.picked.iter_mut().enumerate() {
                *on = row < rows;
            }
            field.list.set_items(field.items(&other));
            field.list.set_cursor(cursor);
        }
        self
    }

    /// Whether the form has more than one question, and with them tabs and a tab to send from.
    fn several(&self) -> bool {
        self.fields.len() > 1
    }

    fn field(&self) -> Option<&Field> {
        self.fields.get(self.at)
    }

    /// The tab in view: a question, or the number of questions for the tab that sends.
    pub fn tab(&self) -> usize {
        self.at
    }

    /// Whether the tab in view is the one that sends the answers, which has no options.
    pub fn on_send_tab(&self) -> bool {
        self.field().is_none()
    }

    /// How many rows the options of the tab in view have.
    pub fn list_len(&self) -> usize {
        self.field().map_or(0, |field| field.list.len())
    }

    /// The selected option written out in full, when its row cut it.
    pub fn peek(&self, width: usize, theme: &Theme) -> Vec<Line> {
        match self.field() {
            Some(field) if !field.types() && field.question.kind != AskKind::Text => {
                super::overlay::choice_rows(&field.list, width, theme)
            }
            _ => Vec::new(),
        }
    }

    /// Whether the tab in view takes typed text: the UI offers the user's own editor for it.
    pub fn is_typing(&self) -> bool {
        self.field().is_some_and(Field::types)
    }

    /// The editor of the tab in view, when it takes typed text.
    pub fn editor_mut(&mut self) -> Option<&mut Editor> {
        self.fields
            .get_mut(self.at)
            .filter(|field| field.types())
            .map(|field| &mut field.editor)
    }

    fn answers(&self) -> Vec<Vec<String>> {
        self.fields
            .iter()
            .map(|field| field.answer.clone().unwrap_or_default())
            .collect()
    }

    /// After an answer: a single question is done; among several the next one still open
    /// comes into view, or the tab that sends them once none is.
    fn advance(&mut self) -> Step {
        if !self.several() {
            return Step::Done(self.answers());
        }
        let count = self.fields.len();
        let open = (1..=count)
            .map(|step| (self.at + step) % count)
            .find(|at| self.fields[*at].answer.is_none());
        self.at = open.unwrap_or(count);
        Step::Pending
    }

    fn turn(&mut self, forward: bool) {
        // The tabs of the questions, and the one that sends.
        let tabs = self.fields.len() + 1;
        self.at = match forward {
            true => (self.at + 1) % tabs,
            false => (self.at + tabs - 1) % tabs,
        };
    }

    pub fn on_key(&mut self, key: &KeyEvent) -> Step {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('c') {
            return Step::Cancelled;
        }
        let several = self.several();
        match key.code {
            KeyCode::Tab if several => {
                self.turn(true);
                return Step::Pending;
            }
            KeyCode::BackTab if several => {
                self.turn(false);
                return Step::Pending;
            }
            _ => {}
        }
        let other = self.other.clone();
        let Some(field) = self.fields.get_mut(self.at) else {
            // The tab that sends the answers.
            return match key.code {
                KeyCode::Esc => Step::Cancelled,
                KeyCode::Enter => Step::Done(self.answers()),
                KeyCode::Left => {
                    self.turn(false);
                    Step::Pending
                }
                KeyCode::Right => {
                    self.turn(true);
                    Step::Pending
                }
                _ => Step::Pending,
            };
        };
        field.list.clear_hover();
        if field.types() {
            match key.code {
                // Back to the options; a question that only takes text is dismissed.
                KeyCode::Esc if field.typing.is_some() => field.leave_editor(),
                KeyCode::Esc => return Step::Cancelled,
                KeyCode::Enter if key.modifiers.contains(KeyModifiers::SHIFT) => {
                    field.editor.insert_newline()
                }
                KeyCode::Enter => {
                    return match field.typed(&other) {
                        true => self.advance(),
                        false => Step::Pending,
                    };
                }
                _ => {
                    field.editor.handle_key(key);
                }
            }
            return Step::Pending;
        }
        let chosen = match key.code {
            KeyCode::Esc => return Step::Cancelled,
            KeyCode::Up => {
                field.list.move_up();
                None
            }
            KeyCode::Down | KeyCode::Tab => {
                field.list.move_down();
                None
            }
            KeyCode::PageUp => {
                field.list.page_up();
                None
            }
            KeyCode::PageDown => {
                field.list.page_down();
                None
            }
            KeyCode::Left if several => {
                self.turn(false);
                return Step::Pending;
            }
            KeyCode::Right if several => {
                self.turn(true);
                return Step::Pending;
            }
            KeyCode::Enter => field.list.selected(),
            KeyCode::Char('e') if !ctrl => {
                if let Some(row) = field.list.selected() {
                    field.edit(row);
                }
                None
            }
            KeyCode::Char(' ') if field.question.kind == AskKind::Multiselect => {
                field.list.selected().filter(|index| *index < field.picked.len())
            }
            // Digits pick a row directly.
            KeyCode::Char(c @ '1'..='9') => {
                let index = c as usize - '1' as usize;
                (index < field.list.items().len()).then_some(index)
            }
            _ => None,
        };
        match chosen {
            Some(index) if field.choose(index, &other) => self.advance(),
            _ => Step::Pending,
        }
    }

    /// The mouse over the form: `tab` is its column when it is on the row of tabs, `row` the
    /// row of the list or input it is on. A press on a tab brings that question into view; in
    /// a list a press selects an option and a press on the selected one answers with it, while
    /// a check box toggles at the first press; the wheel moves through the options.
    pub fn on_mouse(&mut self, kind: MouseKind, tab: Option<usize>, row: Option<usize>) -> Step {
        if let Some(column) = tab {
            let spans = self.spans.borrow();
            if kind == MouseKind::Press
                && let Some(at) = spans.iter().position(|span| span.contains(&column))
            {
                self.at = at;
            }
            return Step::Pending;
        }
        let other = self.other.clone();
        // The tab that sends, and a question being typed: their keys go to the input.
        let Some(field) = self.fields.get_mut(self.at).filter(|field| !field.types()) else {
            return Step::Pending;
        };
        let multiple = field.question.kind == AskKind::Multiselect;
        let chosen = match field.list.on_mouse(kind, row) {
            ListMouse::Again(index) => Some(index),
            ListMouse::Selected(index) if multiple && index < field.picked.len() => Some(index),
            ListMouse::Selected(_) | ListMouse::Nothing => None,
        };
        match chosen {
            Some(index) if field.choose(index, &other) => self.advance(),
            _ => Step::Pending,
        }
    }

    pub fn on_paste(&mut self, pasted: &str) {
        if let Some(editor) = self.editor_mut() {
            editor.insert_str(pasted);
        }
    }

    /// The row of tabs and the blank row under it; nothing for a single question. The tab in
    /// view is bold in the accent colour, an answered one carries a tick.
    pub fn tabs(&self, width: usize, theme: &Theme) -> Vec<Line> {
        if !self.several() {
            return Vec::new();
        }
        let ellipsis = theme.glyph(Glyph::Ellipsis);
        let tab = |at: usize, name: &str, answered: bool| {
            let tick = match answered {
                true => format!(" {}", theme.paint(Role::Success, theme.glyph(Glyph::Success))),
                false => String::new(),
            };
            match at == self.at {
                true => format!("\x1b[1m{}{name}\x1b[22m{tick}", theme.fg(Role::Accent)),
                false => format!("{}{tick}", theme.paint(Role::Muted, name)),
            }
        };
        let row = |named: bool| {
            let mut parts: Vec<String> = self
                .fields
                .iter()
                .enumerate()
                .map(|(at, field)| {
                    let name = match named {
                        true => format!("{} {}", at + 1, field.tab(ellipsis)),
                        false => (at + 1).to_string(),
                    };
                    tab(at, &name, field.answer.is_some())
                })
                .collect();
            parts.push(tab(self.fields.len(), "Send", false));
            parts
        };
        // The names give way to the numbers alone where the row is too narrow for them.
        let joined = |parts: &[String]| parts.join(&theme.paint(Role::BorderMuted, TAB_GAP));
        let mut parts = row(true);
        if text::width(&joined(&parts)) > width {
            parts = row(false);
        }
        let mut start = 0;
        let spans = parts
            .iter()
            .map(|part| {
                let end = start + text::width(part);
                let span = start.min(width)..end.min(width);
                start = end + TAB_GAP.len();
                span
            })
            .collect();
        self.spans.replace(spans);
        vec![text::truncate(&joined(&parts), width, ellipsis), String::new()]
    }

    /// The text of the tab in view: what the question is about and the question, or on the
    /// last tab the answers as they will be sent.
    pub fn body(&self, width: usize, theme: &Theme) -> Vec<Line> {
        if let Some(field) = self.field() {
            return field.body(width, theme);
        }
        let ellipsis = theme.glyph(Glyph::Ellipsis);
        let mut lines = Vec::new();
        for (at, field) in self.fields.iter().enumerate() {
            let asked = text::sanitize(field.question.text.lines().next().unwrap_or_default());
            lines.push(text::truncate(&format!("{}. {asked}", at + 1), width, ellipsis));
            match field.answer.as_ref().filter(|answer| !answer.is_empty()) {
                Some(answer) => {
                    for line in answer.iter().flat_map(|answer| answer.lines()) {
                        for row in text::wrap(&text::sanitize(line), width.saturating_sub(3).max(1)) {
                            lines.push(format!("   {}", theme.paint(Role::Accent, &row)));
                        }
                    }
                }
                None => lines.push(format!("   {}", theme.paint(Role::Warning, "no answer"))),
            }
        }
        lines
    }

    /// The same text for the full-screen viewer, when the box cannot hold it.
    pub fn body_text(&self) -> String {
        let Some(field) = self.field() else {
            return String::new();
        };
        let question = &field.question;
        let mut parts: Vec<&str> = Vec::new();
        parts.extend(question.context.as_deref());
        parts.extend(question.excerpt.as_ref().map(|excerpt| excerpt.text().trim_end()));
        parts.push(&question.text);
        parts.join("\n\n")
    }

    /// Rows the list or the input keeps whatever the text above it needs.
    pub fn kept(&self) -> usize {
        match self.field() {
            None => 1,
            Some(field) if field.question.kind == AskKind::Text => EDITOR_ROWS,
            Some(field) => {
                let typing = if field.typing.is_some() { EDITOR_ROWS } else { 0 };
                field.list.len().clamp(1, KEPT_FOR_LIST) + typing
            }
        }
    }

    /// The list or the input of the tab in view, in at most `room` rows.
    pub fn widget(&self, width: usize, room: usize, prompt: &str, theme: &Theme) -> Widget {
        let Some(field) = self.field() else {
            let open = self.fields.iter().filter(|field| field.answer.is_none()).count();
            let line = match open {
                0 => theme.paint(Role::Muted, "enter sends these answers"),
                1 => theme.paint(
                    Role::Warning,
                    "1 question is open; enter sends the answers as they are",
                ),
                open => theme.paint(
                    Role::Warning,
                    &format!("{open} questions are open; enter sends the answers as they are"),
                ),
            };
            return Widget {
                lines: vec![text::truncate(&line, width, theme.glyph(Glyph::Ellipsis))],
                cursor: None,
                scroll: None,
            };
        };
        if field.question.kind == AskKind::Text {
            let view = field
                .editor
                .view(width, room.clamp(1, EDITOR_ROWS), theme, prompt);
            return Widget {
                cursor: Some((usize::from(view.cursor.0), usize::from(view.cursor.1))),
                lines: view.lines,
                scroll: None,
            };
        }
        let typing_rows = if field.typing.is_some() {
            EDITOR_ROWS.min(room / 2)
        } else {
            0
        };
        let view = field
            .list
            .view(width, room.saturating_sub(typing_rows).max(1), theme);
        let mut widget = Widget {
            scroll: view.scroll.map(|scroll| (0, scroll)),
            lines: view.lines,
            cursor: None,
        };
        if typing_rows > 0 {
            let typed = field.editor.view(width, typing_rows, theme, prompt);
            widget.cursor = Some((
                widget.lines.len() + usize::from(typed.cursor.0),
                usize::from(typed.cursor.1),
            ));
            widget.lines.extend(typed.lines);
        }
        widget
    }

    /// The key hints for the bottom edge of the box.
    pub fn hints(&self, theme: &Theme) -> Vec<Hint> {
        let mut hints = Vec::new();
        let arrows = format!("{}{}", theme.glyph(Glyph::MoreUp), theme.glyph(Glyph::MoreDown));
        match self.field() {
            None => hints.push(Hint::new("enter", "send")),
            Some(field) if field.types() => {
                let enter = match field.question.kind {
                    AskKind::Multiselect => "add",
                    _ if self.several() => "next",
                    _ => "confirm",
                };
                hints.push(Hint::new("enter", enter));
                if field.typing.is_some() {
                    hints.push(Hint::new("esc", "options"));
                }
            }
            Some(field) if field.question.kind == AskKind::Multiselect => {
                hints.push(Hint::new(arrows, "move"));
                hints.push(Hint::new("enter", "tick"));
            }
            Some(_) => {
                hints.push(Hint::new(arrows, "move"));
                hints.push(Hint::new("enter", "pick"));
            }
        }
        if self
            .field()
            .is_some_and(|field| !field.types() && !field.wording.is_empty())
        {
            hints.push(Hint::new("e", "edit"));
        }
        if self.several() {
            hints.push(Hint::new("tab", "next question"));
        }
        hints
    }
}

#[cfg(test)]
mod tests {
    use crossterm::event::{KeyEventKind, KeyEventState};

    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }

    fn question(text: &str, kind: AskKind, options: &[&str]) -> Question {
        Question {
            kind,
            options: options.iter().map(|option| option.to_string()).collect(),
            ..Question::text(text)
        }
    }

    fn type_text(form: &mut Form, typed: &str) {
        for c in typed.chars() {
            assert!(matches!(form.on_key(&key(KeyCode::Char(c))), Step::Pending));
        }
    }

    fn done(step: Step) -> Vec<Vec<String>> {
        match step {
            Step::Done(answers) => answers,
            Step::Pending => panic!("the form is still open"),
            Step::Cancelled => panic!("the form was dismissed"),
        }
    }

    fn plain(lines: &[Line]) -> Vec<String> {
        lines.iter().map(|line| text::strip_ansi(line)).collect()
    }

    #[test]
    fn a_single_question_is_answered_by_the_first_pick() {
        let mut form = Form::new(
            vec![question("Which?", AskKind::Select, &["red", "blue"])],
            "Other…",
        );
        assert!(
            form.tabs(60, &Theme::dark()).is_empty(),
            "one question has no tabs"
        );
        assert!(matches!(form.on_key(&key(KeyCode::Down)), Step::Pending));
        assert_eq!(done(form.on_key(&key(KeyCode::Enter))), [["blue"]]);

        // A digit picks its row; a digit beyond the rows does nothing.
        let mut form = Form::new(
            vec![question("Which?", AskKind::Select, &["red", "blue"])],
            "Other…",
        );
        assert!(matches!(form.on_key(&key(KeyCode::Char('3'))), Step::Pending));
        assert_eq!(done(form.on_key(&key(KeyCode::Char('1')))), [["red"]]);

        let mut form = Form::new(vec![question("Sure?", AskKind::Confirm, &[])], "Other…");
        assert!(matches!(form.on_key(&key(KeyCode::Down)), Step::Pending));
        assert_eq!(done(form.on_key(&key(KeyCode::Enter))), [["no"]]);

        let mut form = Form::new(vec![Question::text("Why?")], "Other…");
        assert!(form.is_typing());
        type_text(&mut form, "because");
        assert_eq!(done(form.on_key(&key(KeyCode::Enter))), [["because"]]);

        // Nothing typed is no answer, and esc dismisses.
        let mut form = Form::new(vec![Question::text("Why?")], "Other…");
        assert_eq!(done(form.on_key(&key(KeyCode::Enter))), [Vec::<String>::new()]);
        let mut form = Form::new(vec![Question::text("Why?")], "Other…");
        assert!(matches!(form.on_key(&key(KeyCode::Esc)), Step::Cancelled));
    }

    #[test]
    fn the_selection_starts_on_the_recommended_option_which_says_so() {
        let mut asked = question("Which?", AskKind::Select, &["sqlite", "postgres", "mysql"]);
        asked.recommended = Some("postgres".to_string());
        let mut form = Form::new(vec![asked], "Other…");
        let theme = Theme::dark();
        let rows = plain(&form.widget(60, 8, "> ", &theme).lines);
        assert!(rows[0].starts_with("  sqlite"), "{rows:?}");
        assert!(
            rows[1].starts_with("▌ postgres") && rows[1].contains("recommended"),
            "{rows:?}"
        );
        assert!(!rows[2].contains("recommended"), "{rows:?}");
        assert_eq!(done(form.on_key(&key(KeyCode::Enter))), [["postgres"]]);

        let mut sure = question("Drop it?", AskKind::Confirm, &[]);
        sure.recommended = Some("no".to_string());
        let mut form = Form::new(vec![sure], "Other…");
        assert_eq!(done(form.on_key(&key(KeyCode::Enter))), [["no"]]);
    }

    #[test]
    fn several_options_are_ticked_and_confirmed_on_done() {
        let mut form = Form::new(
            vec![question("Which?", AskKind::Multiselect, &["a", "b", "c"])],
            "Other…",
        );
        let theme = Theme::dark();
        // Enter and space tick the row the selection is on, which stays there.
        assert!(matches!(form.on_key(&key(KeyCode::Enter)), Step::Pending));
        for _ in 0..2 {
            form.on_key(&key(KeyCode::Down));
        }
        assert!(matches!(form.on_key(&key(KeyCode::Char(' '))), Step::Pending));
        let rows = plain(&form.widget(40, 8, "> ", &theme).lines);
        assert_eq!(
            rows.iter().map(|row| row.trim_end()).collect::<Vec<_>>(),
            ["  ▣ a", "  □ b", "▌ ▣ c", "  Done  confirm the selection"]
        );
        // Ticking again unticks; space on Done does nothing.
        assert!(matches!(form.on_key(&key(KeyCode::Char(' '))), Step::Pending));
        form.on_key(&key(KeyCode::Down));
        assert!(matches!(form.on_key(&key(KeyCode::Char(' '))), Step::Pending));
        assert_eq!(done(form.on_key(&key(KeyCode::Enter))), [["a"]]);
    }

    #[test]
    fn other_takes_a_typed_answer_and_esc_returns_to_the_options() {
        let mut asked = question("Which?", AskKind::Select, &["red", "blue"]);
        asked.allow_freeform = true;
        let mut form = Form::new(vec![asked], "Other…");
        let theme = Theme::dark();
        let rows = plain(&form.widget(60, 8, "> ", &theme).lines);
        assert!(rows[2].contains("Other…") && rows[2].contains("type your own answer"));

        assert!(matches!(form.on_key(&key(KeyCode::Char('3'))), Step::Pending));
        assert!(form.is_typing());
        let widget = form.widget(60, 8, "> ", &theme);
        assert_eq!(widget.lines.len(), 4, "the input stands under the options");
        assert_eq!(widget.cursor, Some((3, 2)));
        // Esc leaves the input, not the question; digits are text while typing.
        assert!(matches!(form.on_key(&key(KeyCode::Esc)), Step::Pending));
        assert!(!form.is_typing());
        form.on_key(&key(KeyCode::Down));
        form.on_key(&key(KeyCode::Down));
        assert!(matches!(form.on_key(&key(KeyCode::Enter)), Step::Pending));
        type_text(&mut form, "teal 1");
        assert_eq!(done(form.on_key(&key(KeyCode::Enter))), [["teal 1"]]);
    }

    fn open(kind: AskKind, options: &[&str]) -> Form {
        let mut asked = question("Which?", kind, options);
        asked.allow_freeform = true;
        Form::new(vec![asked], "Other…")
    }

    #[test]
    fn e_edits_the_selected_option_and_sends_what_it_became() {
        let mut form = open(AskKind::Select, &["red", "blue"]);
        form.on_key(&key(KeyCode::Down));
        form.on_key(&key(KeyCode::Char('e')));
        assert!(form.is_typing());
        type_text(&mut form, ", but darker");
        // What was typed is still there after a look at the options, which are as they were.
        form.on_key(&key(KeyCode::Esc));
        assert!(!form.is_typing());
        form.on_key(&key(KeyCode::Char('e')));
        assert_eq!(done(form.on_key(&key(KeyCode::Enter))), [["blue, but darker"]]);

        let mut form = open(AskKind::Confirm, &[]);
        form.on_key(&key(KeyCode::Char('e')));
        type_text(&mut form, ", after the backup");
        assert_eq!(
            done(form.on_key(&key(KeyCode::Enter))),
            [["yes, after the backup"]]
        );

        // Where the question takes no typed answer, there is nothing to edit.
        let mut form = Form::new(
            vec![question("Which?", AskKind::Select, &["red", "blue"])],
            "Other…",
        );
        form.on_key(&key(KeyCode::Char('e')));
        assert!(!form.is_typing());
    }

    #[test]
    fn a_multi_choice_takes_an_own_answer_and_edited_options_beside_the_ticks() {
        let mut form = open(AskKind::Multiselect, &["tests", "docs"]);
        let theme = Theme::dark();
        form.on_key(&key(KeyCode::Enter));
        form.on_key(&key(KeyCode::Down));
        form.on_key(&key(KeyCode::Char('e')));
        type_text(&mut form, " only");
        assert!(matches!(form.on_key(&key(KeyCode::Enter)), Step::Pending));
        form.on_key(&key(KeyCode::Down));
        // Nothing written yet: enter opens the input, and an empty one ticks nothing.
        form.on_key(&key(KeyCode::Enter));
        assert!(form.is_typing());
        form.on_key(&key(KeyCode::Enter));
        assert!(!form.is_typing());
        form.on_key(&key(KeyCode::Enter));
        type_text(&mut form, "a changelog");
        form.on_key(&key(KeyCode::Enter));
        let rows = plain(&form.widget(40, 8, "> ", &theme).lines);
        assert_eq!(
            rows.iter().map(|row| row.trim_end()).collect::<Vec<_>>(),
            [
                "  ▣ tests",
                "  ▣ docs only",
                "▌ ▣ a changelog",
                "  Done  confirm the selection"
            ]
        );
        form.on_key(&key(KeyCode::Down));
        assert_eq!(
            done(form.on_key(&key(KeyCode::Enter))),
            [["tests", "docs only", "a changelog"]]
        );
    }

    fn three() -> Form {
        let mut store = question("Which store?", AskKind::Select, &["sqlite", "postgres"]);
        store.header = Some("Store".to_string());
        let mut auth = question("Add sign-in now?", AskKind::Confirm, &[]);
        auth.header = Some("Auth".to_string());
        let notes = Question::text("Anything else I should know before starting?");
        Form::new(vec![store, auth, notes], "Other…")
    }

    #[test]
    fn answers_move_to_the_next_open_question_and_are_sent_from_the_last_tab() {
        let mut form = three();
        let theme = Theme::dark();
        let tabs = |form: &Form| plain(&form.tabs(70, &theme))[0].clone();
        assert_eq!(tabs(&form), "1 Store  2 Auth  3 Anything else I…  Send");

        // Answering the first brings the second into view; its tab has a tick now.
        assert!(matches!(form.on_key(&key(KeyCode::Enter)), Step::Pending));
        assert_eq!(tabs(&form), "1 Store ✔  2 Auth  3 Anything else I…  Send");
        assert_eq!(plain(&form.body(60, &theme)), ["Add sign-in now?"]);

        // Tab skips ahead without answering; the third is typed.
        assert!(matches!(form.on_key(&key(KeyCode::Tab)), Step::Pending));
        assert!(form.is_typing());
        type_text(&mut form, "ship it");
        // The only open question is the second: that is where the form goes.
        assert!(matches!(form.on_key(&key(KeyCode::Enter)), Step::Pending));
        assert_eq!(plain(&form.body(60, &theme)), ["Add sign-in now?"]);
        assert!(matches!(form.on_key(&key(KeyCode::Char('2'))), Step::Pending));

        // Everything answered: the last tab shows the answers, and enter sends them.
        assert_eq!(
            plain(&form.body(60, &theme)),
            [
                "1. Which store?",
                "   sqlite",
                "2. Add sign-in now?",
                "   no",
                "3. Anything else I should know before starting?",
                "   ship it",
            ]
        );
        assert_eq!(
            plain(&form.widget(60, 4, "> ", &theme).lines),
            ["enter sends these answers"]
        );
        assert_eq!(
            done(form.on_key(&key(KeyCode::Enter))),
            [vec!["sqlite"], vec!["no"], vec!["ship it"]]
        );
    }

    #[test]
    fn a_form_can_be_sent_with_questions_open_and_says_which() {
        let mut form = three();
        let theme = Theme::dark();
        // Shift+tab from the first question goes round to the tab that sends.
        assert!(matches!(form.on_key(&key(KeyCode::BackTab)), Step::Pending));
        let body = plain(&form.body(60, &theme));
        assert_eq!(body[1], "   no answer");
        assert_eq!(
            plain(&form.widget(60, 4, "> ", &theme).lines),
            ["3 questions are open; enter sends the answers as they are"]
        );
        // Left and right turn the tabs where nothing is typed.
        assert!(matches!(form.on_key(&key(KeyCode::Left)), Step::Pending));
        assert!(form.is_typing(), "the third question takes text");
        assert!(matches!(form.on_key(&key(KeyCode::Tab)), Step::Pending));
        let answers = done(form.on_key(&key(KeyCode::Enter)));
        assert_eq!(answers, vec![Vec::<String>::new(); 3]);

        let mut form = three();
        assert!(matches!(form.on_key(&key(KeyCode::Esc)), Step::Cancelled));
    }

    #[test]
    fn the_body_shows_the_context_the_excerpt_and_the_question() {
        let mut asked = question("Apply it?", AskKind::Confirm, &[]);
        asked.context = Some("The parser drops the last token.".to_string());
        asked.excerpt = Some(Excerpt::Diff(
            "--- a/src/lex.rs\n+++ b/src/lex.rs\n@@ -1,2 +1,2 @@\n fn next() {\n-    old();\n+    new();\n"
                .to_string(),
        ));
        let form = Form::new(vec![asked], "Other…");
        let theme = Theme::dark();
        let body = plain(&form.body(50, &theme));
        assert_eq!(body[0], "The parser drops the last token.");
        assert_eq!(body[1], "");
        assert!(body.iter().any(|row| row.contains("-    old();")), "{body:?}");
        assert!(body.iter().any(|row| row.contains("+    new();")), "{body:?}");
        assert_eq!(body.last().map(String::as_str), Some("Apply it?"));
        assert_eq!(
            form.body_text(),
            "The parser drops the last token.\n\n--- a/src/lex.rs\n+++ b/src/lex.rs\n@@ -1,2 +1,2 @@\n fn \
             next() {\n-    old();\n+    new();\n\nApply it?"
        );

        let mut asked = question("Keep this?", AskKind::Confirm, &[]);
        asked.excerpt = Some(Excerpt::Code("fn main() {\n    run();\n}\n".to_string()));
        let form = Form::new(vec![asked], "Other…");
        let body = plain(&form.body(50, &theme));
        // Code is numbered, as a file that was read is.
        assert!(
            body[0].trim_start().starts_with('1') && body[0].contains("fn main() {"),
            "{body:?}"
        );
        assert!(body[1].contains("run();"), "{body:?}");
        for width in 1..60 {
            for row in form.body(width, &theme) {
                assert!(text::width(&row) <= width, "width {width}: {row:?}");
            }
        }
    }

    #[test]
    fn the_tabs_fall_back_to_numbers_and_never_exceed_the_width() {
        let form = three();
        let theme = Theme::dark();
        assert_eq!(plain(&form.tabs(24, &theme))[0], "1  2  3  Send");
        for width in 1..80 {
            for row in form.tabs(width, &theme) {
                assert!(text::width(&row) <= width, "width {width}: {row:?}");
            }
            for row in form.widget(width, 6, "> ", &theme).lines {
                assert!(text::width(&row) <= width, "width {width}: {row:?}");
            }
        }
        let ascii = Theme::dark().with_glyphs(azazel_tui::GlyphLevel::Ascii);
        let mut form = three();
        form.on_key(&key(KeyCode::Enter));
        for row in form.tabs(70, &ascii) {
            assert!(text::strip_ansi(&row).is_ascii(), "{row:?}");
        }
    }
}
