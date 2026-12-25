//! The form `request_secret` shows: one hidden field per name. What is typed here is drawn as
//! dots unless the user asks to see it, and goes nowhere but to whoever asked.

use azazel_core::ui::{SecretField, secret_value_problem};
use azazel_tui::{Editor, Glyph, Hint, Line, Role, Scroll, Theme, text};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::overlay::Widget;

/// Rows a field takes: its name and its value.
const FIELD_ROWS: usize = 2;

pub struct SecretFields {
    fields: Vec<(SecretField, Editor)>,
    at: usize,
    shown: bool,
    /// Why the form was not sent; never quotes a value.
    problem: Option<String>,
}

pub enum SecretStep {
    Pending,
    Cancelled,
    Done(Vec<String>),
}

impl SecretFields {
    pub fn new(fields: Vec<SecretField>) -> Self {
        SecretFields {
            fields: fields.into_iter().map(|field| (field, Editor::new())).collect(),
            at: 0,
            shown: false,
            problem: None,
        }
    }

    fn move_to(&mut self, at: usize) {
        self.at = at;
        // Only the field being typed in is ever in the clear.
        self.shown = false;
    }

    pub fn on_key(&mut self, key: &KeyEvent) -> SecretStep {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let count = self.fields.len();
        match key.code {
            KeyCode::Esc => return SecretStep::Cancelled,
            KeyCode::Char('c') if ctrl => return SecretStep::Cancelled,
            KeyCode::Char('r') if ctrl => self.shown = !self.shown,
            KeyCode::Tab | KeyCode::Down => self.move_to((self.at + 1) % count),
            KeyCode::BackTab | KeyCode::Up => self.move_to((self.at + count - 1) % count),
            KeyCode::Enter => return self.send(),
            _ => {
                self.problem = None;
                if let Some((_, editor)) = self.fields.get_mut(self.at) {
                    editor.handle_key(key);
                }
            }
        }
        SecretStep::Pending
    }

    /// The next empty field, or every value once none is left to fill in.
    fn send(&mut self) -> SecretStep {
        let wrong = self.fields.iter().enumerate().find_map(|(at, (field, editor))| {
            secret_value_problem(editor.text()).map(|problem| (at, field.name.clone(), problem))
        });
        let Some((at, name, problem)) = wrong else {
            return SecretStep::Done(
                self.fields
                    .iter()
                    .map(|(_, editor)| editor.text().to_string())
                    .collect(),
            );
        };
        // `enter` on a filled field goes on to the next one that needs something.
        let filled_here = self
            .fields
            .get(self.at)
            .is_some_and(|(_, editor)| !editor.text().is_empty());
        if at == self.at || !filled_here {
            self.problem = Some(format!("{name}: the value {problem}"));
        }
        self.move_to(at);
        SecretStep::Pending
    }

    pub fn on_paste(&mut self, pasted: &str) {
        self.problem = None;
        if let Some((_, editor)) = self.fields.get_mut(self.at) {
            // A copied value often ends in a newline; one inside it is reported on `enter`.
            editor.insert_str(pasted.trim_end_matches(['\r', '\n']));
        }
    }

    /// The rows the box keeps for the fields.
    pub fn kept(&self) -> usize {
        // A row more for each field with a description, which may wrap.
        let described = self
            .fields
            .iter()
            .filter(|(field, _)| field.description.is_some())
            .count();
        self.fields.len() * FIELD_ROWS + described + usize::from(self.problem.is_some())
    }

    pub fn hints(&self) -> Vec<Hint> {
        let show = if self.shown { "hide" } else { "show" };
        let mut hints = vec![Hint::new("ctrl+r", show)];
        if self.fields.len() > 1 {
            hints.push(Hint::new("tab", "move"));
        }
        hints.push(Hint::new("enter", "save"));
        hints.push(Hint::new("esc", "cancel"));
        hints
    }

    pub fn widget(&self, width: usize, room: usize, prompt: &str, theme: &Theme) -> Widget {
        let lead = text::width(prompt);
        let space = width.saturating_sub(lead + 1).max(1);
        let mut lines: Vec<Line> = Vec::new();
        let mut cursor = (0, lead);
        // Where each field starts and ends in `lines`.
        let mut spans = Vec::with_capacity(self.fields.len());
        for (at, (field, editor)) in self.fields.iter().enumerate() {
            let start = lines.len();
            let mut label = field.name.clone();
            if !field.redact {
                label.push_str("  (not hidden from the model)");
            }
            if let Some(description) = &field.description {
                label.push_str("  ");
                label.push_str(&text::sanitize(description).replace('\n', " "));
            }
            let role = if at == self.at { Role::Accent } else { Role::Muted };
            for part in text::wrap(&label, width.max(1)) {
                lines.push(theme.paint(role, &part));
            }
            let value = editor.text();
            let before = value[..editor.cursor()].chars().count();
            // The part of a long value around the cursor.
            let from = if at == self.at {
                before.saturating_sub(space)
            } else {
                0
            };
            let part: String = if self.shown && at == self.at {
                value
                    .chars()
                    .skip(from)
                    .take(space)
                    .map(|c| if c.is_control() { ' ' } else { c })
                    .collect()
            } else {
                let dots = value.chars().count().saturating_sub(from).min(space);
                theme.glyph(Glyph::Bullet).repeat(dots)
            };
            let mark = if at == self.at {
                cursor = (lines.len(), lead + before - from);
                prompt.to_string()
            } else {
                " ".repeat(lead)
            };
            lines.push(format!("{mark}{part}"));
            spans.push((start, lines.len()));
        }
        // The focused field stays in view in a box too small for all of them.
        let total = lines.len();
        let room = room.max(1);
        let problem = self.problem.as_ref().filter(|_| room > FIELD_ROWS);
        let visible = room - usize::from(problem.is_some());
        let (start, end) = spans.get(self.at).copied().unwrap_or_default();
        // The value being typed is in view even when its description is longer than the box.
        let offset = end
            .saturating_sub(visible)
            .min(total.saturating_sub(visible))
            .max(start.min(end.saturating_sub(visible)));
        let mut lines: Vec<Line> = lines.into_iter().skip(offset).take(visible).collect();
        let scroll = (total > visible).then_some((
            0,
            Scroll {
                offset,
                visible,
                total,
            },
        ));
        let row = cursor.0.saturating_sub(offset);
        if let Some(problem) = problem {
            lines.push(theme.paint(Role::Warning, &text::truncate(problem, width, "")));
        }
        Widget {
            lines,
            cursor: Some((row, cursor.1)),
            scroll,
        }
    }
}
