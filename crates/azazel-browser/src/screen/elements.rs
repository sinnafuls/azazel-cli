//! The elements of a window as the model sees them, and the refs that name them.
//!
//! Every text here comes from another program: it is shown on one line, without control, bidi or
//! invisible characters, and cut short.

use std::collections::{HashMap, HashSet};

use super::cua::{Element, Note, WindowState};
use super::scope::Wanted;
use crate::page;

/// Characters a listing may have, besides [`page::MAX_SNAPSHOT_LINES`].
const MAX_CHARS: usize = 24_000;

/// `text` from another program, as one short line that can stand between double quotes.
pub(super) fn clean(text: &str) -> String {
    page::clip(&visible(text))
}

/// `text` without what draws nothing, its whitespace all spaces.
pub(super) fn visible(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|&c| !c.is_control() && !invisible(c))
        .collect()
}

/// Characters that draw nothing or reorder what is around them.
fn invisible(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
        | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}'
        | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}' | '\u{1bca0}'..='\u{1bca3}'
        | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}')
}

/// The control type as the browser tool names the same thing.
fn role_name(role: &str) -> String {
    let name = match role {
        "Edit" => "textbox",
        "Hyperlink" => "link",
        "ListItem" => "option",
        "List" => "listbox",
        "RadioButton" => "radio",
        "Spinner" => "spinbutton",
        "TabItem" => "tab",
        // Printed outside quotes, so nothing but a plain word.
        other => {
            let name = other.to_ascii_lowercase();
            let plain = name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
            return if plain && !name.is_empty() {
                clean(&name)
            } else {
                "element".to_string()
            };
        }
    };
    name.to_string()
}

/// An element a ref names, and the window it is in.
#[derive(Debug, Clone, PartialEq)]
pub struct Named {
    pub window: u64,
    /// The process and title the window had when it was read.
    pub pid: u32,
    pub title: String,
    pub token: String,
    pub label: String,
    /// The control type as the driver names it.
    control: String,
    automation_id: String,
    frame: Option<(i32, i32, u32, u32)>,
    /// What the driver says of it being a password field; `None` when it does not.
    pub password: Option<bool>,
    /// Where it is in the tree, when its listing showed no other element there.
    place: Option<Place>,
}

/// The role and name of an element and of each it is in, itself first.
type Place = Vec<(String, String)>;

fn place(state: &WindowState, element: &Element) -> Place {
    let by_index: HashMap<u64, &Element> = state.elements.iter().map(|e| (e.index, e)).collect();
    let mut out = Vec::new();
    let mut at = Some(element);
    while let Some(element) = at
        && out.len() <= state.elements.len()
    {
        let mut label = clean(&element.label);
        // The driver names a nameless field by what is in it, which is not shown.
        if closed(element) && label == clean(&element.value) {
            label.clear();
        }
        out.push((element.role.clone(), label));
        at = element.parent.and_then(|parent| by_index.get(&parent).copied());
    }
    out
}

/// The one element of `state` at `place`; `None` when there is none, or another beside it, or
/// not all of the window was read.
fn only<'a>(state: &'a WindowState, place_of: &Place, automation_id: &str) -> Option<&'a Element> {
    if state.truncated || state.msaa {
        return None;
    }
    let mut found = state.elements.iter().filter(|element| {
        element.automation_id == automation_id
            && Some(&element.role) == place_of.first().map(|own| &own.0)
            && place(state, element) == *place_of
    });
    found.next().filter(|_| found.next().is_none())
}

/// Whether an element has an id or a name of its own. Without either, or named only by what is
/// in it, whatever takes its place in the tree looks just like it.
fn told_apart(element: &Element) -> bool {
    let label = clean(&element.label);
    !element.automation_id.is_empty() || (!label.is_empty() && label != clean(&element.value))
}

impl Named {
    /// The middle of the element on screen.
    pub fn centre(&self) -> Option<(i32, i32)> {
        let (x, y, width, height) = self.frame.filter(|f| f.2 > 0 && f.3 > 0)?;
        Some((x + (width / 2) as i32, y + (height / 2) as i32))
    }

    /// The same element in a later reading of its window, when it is certain which it is: one
    /// element had its role, name and place then, and one has them now.
    pub(super) fn in_reading(&self, title: &str, state: &WindowState) -> Option<Named> {
        let place = self.place.as_ref()?;
        let element = only(state, place, &self.automation_id)?;
        (!secret(element) && !element.token.is_empty()).then(|| Named {
            title: clean(title),
            token: element.token.clone(),
            frame: element.frame,
            password: element.password,
            ..self.clone()
        })
    }

    /// What to find it by without the driver.
    pub fn wanted(&self) -> Wanted {
        Wanted {
            control: self.control.clone(),
            frame: self.frame,
            automation_id: self.automation_id.clone(),
        }
    }
}

/// One listing of one window.
struct Reading {
    /// The first and last number it gave out.
    numbers: (u32, u32),
    window: u64,
    title: String,
    epoch: u64,
    /// The element of each number; emptied when a later reading of the window replaces this one.
    elements: HashMap<u32, Named>,
}

/// The refs given out. Numbers rise for as long as this lives and are never used again, so an old
/// ref names its element or nothing.
#[derive(Default)]
pub struct Refs {
    last: u32,
    readings: Vec<Reading>,
}

impl Refs {
    /// Ends the refs of `window`.
    pub fn retire(&mut self, window: u64) {
        for reading in self.readings.iter_mut().filter(|r| r.window == window) {
            reading.elements = HashMap::new();
        }
    }

    /// The element `reference` (`e12`) names. `epoch` is [`super::cua::Cua::epoch`].
    pub fn find(&self, reference: &str, epoch: u64) -> Result<Named, String> {
        let number: Option<u32> = reference.strip_prefix('e').and_then(|n| n.parse().ok());
        let reading = number.and_then(|number| {
            self.readings
                .iter()
                .find(|r| (r.numbers.0..=r.numbers.1).contains(&number))
                .map(|reading| (number, reading))
        });
        let Some((number, reading)) = reading else {
            return Err(format!(
                "there is no element `{}`; `elements` lists them",
                clean(reference)
            ));
        };
        match reading.elements.get(&number) {
            Some(named) if reading.epoch == epoch => Ok(named.clone()),
            _ => Err(format!(
                "e{number} is from an earlier reading of \"{}\"; run `elements` again",
                reading.title
            )),
        }
    }

    /// The text of [`Refs::list_marked`].
    #[cfg(test)]
    pub fn list(
        &mut self,
        window: u64,
        pid: u32,
        title: &str,
        epoch: u64,
        state: &WindowState,
        query: Option<&str>,
    ) -> String {
        self.list_marked(window, pid, title, epoch, state, query).0
    }

    /// The listing of a fresh reading of `window`, which replaces its earlier refs, and what of
    /// it can be boxed in a picture of the same reading. `query` keeps the rows that show it,
    /// with what they are in.
    pub fn list_marked(
        &mut self,
        window: u64,
        pid: u32,
        title: &str,
        epoch: u64,
        state: &WindowState,
        query: Option<&str>,
    ) -> (String, Vec<Mark>) {
        let mut marks = Vec::new();
        self.retire(window);
        let title = clean(title);
        let first = self.last + 1;
        let mut out = Listing::default();
        let mut named = HashMap::new();
        for row in matching(rows(state), state, query) {
            let number = row
                .element
                .filter(|e| !state.msaa && !secret(e) && !e.token.is_empty());
            let number = number.map(|element| (self.last + 1, element));
            let mut line = format!("{}{}", "  ".repeat(row.depth), row.text);
            if let Some((number, _)) = number {
                line.push_str(&format!(" [ref=e{number}]"));
            }
            let listed = out.push(&line);
            // A password field has no ref, and is boxed without one.
            if listed && let Some(element) = row.element.filter(|e| number.is_some() || secret(e)) {
                marks.push(Mark {
                    number: number.map(|n| n.0),
                    frame: element.frame,
                });
            }
            if listed && let Some((number, element)) = number {
                self.last = number;
                named.insert(
                    number,
                    Named {
                        window,
                        pid,
                        title: title.clone(),
                        token: element.token.clone(),
                        label: row.label,
                        control: element.role.clone(),
                        automation_id: element.automation_id.clone(),
                        frame: element.frame,
                        password: element.password,
                        place: Some(place(state, element)).filter(|at| {
                            told_apart(element) && only(state, at, &element.automation_id).is_some()
                        }),
                    },
                );
            }
        }
        if self.last >= first {
            self.readings.push(Reading {
                numbers: (first, self.last),
                window,
                title: title.clone(),
                epoch,
                elements: named,
            });
        }
        let mut text = format!("elements of \"{title}\" (window {window}):\n{}", out.text);
        if out.lines == 0 {
            text.push_str("none found; `capture` shows the window\n");
        }
        if out.omitted > 0 {
            text.push_str(&format!(
                "… {} more lines left out; narrow the list with `query`\n",
                out.omitted
            ));
        }
        if state.msaa {
            text.push_str(
                "no refs: only an older accessibility interface answered, on which a click by \
                 ref would move your pointer; use pixels of a `capture`\n",
            );
        }
        if state.truncated {
            text.push_str("the window was too large to read to the end\n");
        }
        (text, marks)
    }
}

/// A control of a listing as it is boxed in a picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mark {
    /// The number of its ref.
    pub number: Option<u32>,
    /// Where on screen it is: `x`, `y`, width, height.
    pub frame: Option<(i32, i32, u32, u32)>,
}

/// One line of a listing, before it has a ref.
pub(super) struct Row<'a> {
    /// The element of the line, or the one the text of the line is in.
    at: Option<u64>,
    depth: usize,
    /// The role as it is shown.
    pub(super) role: String,
    text: String,
    pub(super) element: Option<&'a Element>,
    pub(super) label: String,
}

/// Every line `state` may show, in its order.
pub(super) fn rows(state: &WindowState) -> Vec<Row<'_>> {
    let parents: HashMap<u64, Option<u64>> = state.elements.iter().map(|e| (e.index, e.parent)).collect();
    // What is in a closed field is not shown, whichever of the two the driver lists first.
    let closed: HashSet<u64> = state
        .elements
        .iter()
        .filter(|e| closed(e))
        .map(|e| e.index)
        .collect();
    let inside = |mut parent: Option<u64>| {
        for _ in 0..parents.len() {
            let Some(at) = parent else { break };
            if closed.contains(&at) {
                return true;
            }
            parent = parents.get(&at).copied().flatten();
        }
        false
    };
    // How deep each listed element is.
    let mut depths: HashMap<u64, usize> = HashMap::new();
    // The nearest listed ancestor's depth plus one.
    let depth_under = |depths: &HashMap<u64, usize>, mut parent: Option<u64>| {
        for _ in 0..parents.len() {
            let Some(at) = parent else { break };
            if let Some(depth) = depths.get(&at) {
                return depth + 1;
            }
            parent = parents.get(&at).copied().flatten();
        }
        0
    };
    let note = |depths: &HashMap<u64, usize>, note: &Note| {
        let label = clean(&note.label);
        // A text field's label can be what is in it, and a note does not say what it hides.
        if label.is_empty() || note.role == "Edit" || inside(note.parent) {
            return None;
        }
        let role = role_name(&note.role);
        Some(Row {
            at: note.parent,
            depth: depth_under(depths, note.parent),
            text: format!("- {role} \"{label}\""),
            role,
            element: None,
            label,
        })
    };
    let mut notes: HashMap<u64, Vec<&Note>> = HashMap::new();
    let mut orphans = Vec::new();
    for found in &state.notes {
        match found.parent.filter(|p| parents.contains_key(p)) {
            Some(parent) => notes.entry(parent).or_default().push(found),
            // The window itself, which the heading already names.
            None if found.parent.is_none() && found.role == "Window" => {}
            None => orphans.push(found),
        }
    }
    let mut out = Vec::new();
    for element in &state.elements {
        if inside(element.parent) {
            continue;
        }
        let role = role_name(&element.role);
        let mut label = clean(&element.label);
        // The driver names a nameless field by what is in it.
        if closed.contains(&element.index) && label == clean(&element.value) {
            label.clear();
        }
        if secret(element) || page::interactive(&role) || !label.is_empty() {
            let depth = depth_under(&depths, element.parent);
            depths.insert(element.index, depth);
            out.push(Row {
                at: Some(element.index),
                depth,
                text: format!("- {role} \"{label}\"{}", describe(element, &label)),
                role,
                element: Some(element),
                label,
            });
        }
        for child in notes.get(&element.index).into_iter().flatten() {
            out.extend(note(&depths, child));
        }
    }
    for orphan in orphans {
        out.extend(note(&depths, orphan));
    }
    out
}

/// The rows that show `query`, ignoring case, `a|b` for either, and the elements they are in.
/// Only what is shown is searched: a match on a hidden value would tell it.
fn matching<'a>(rows: Vec<Row<'a>>, state: &WindowState, query: Option<&str>) -> Vec<Row<'a>> {
    let Some(query) = query.map(str::to_lowercase).filter(|q| !q.is_empty()) else {
        return rows;
    };
    let wanted: Vec<&str> = query.split('|').filter(|part| !part.is_empty()).collect();
    let shows = |row: &Row| {
        let text = row.text.to_lowercase();
        wanted.iter().any(|part| text.contains(part))
    };
    let parents: HashMap<u64, Option<u64>> = state.elements.iter().map(|e| (e.index, e.parent)).collect();
    let mut kept: HashSet<u64> = HashSet::new();
    for row in rows.iter().filter(|row| shows(row)) {
        let mut at = row.at;
        while let Some(index) = at.filter(|&index| kept.insert(index)) {
            at = parents.get(&index).copied().flatten();
        }
    }
    rows.into_iter()
        .filter(|row| shows(row) || row.element.is_some_and(|e| kept.contains(&e.index)))
        .collect()
}

/// Whether the element can hold what a user typed.
pub(super) fn may_hold(element: &Element) -> bool {
    !element.value.is_empty() || matches!(element.role.as_str(), "Edit" | "Document" | "ComboBox" | "Custom")
}

/// Whether it is a password field, as far as the driver or azazel's own question tells.
fn known(element: &Element) -> Option<bool> {
    element.password.or(element.asked)
}

fn secret(element: &Element) -> bool {
    known(element) == Some(true)
}

/// Whether nothing of what is in an element may be shown: a password field, or a field of which
/// neither the driver nor UI Automation says.
pub(super) fn closed(element: &Element) -> bool {
    known(element).unwrap_or_else(|| may_hold(element))
}

/// What follows the name of an element. Its value is shown only when it is known to be no
/// password field.
fn describe(element: &Element, label: &str) -> String {
    let mut out = String::new();
    let value = clean(&element.value);
    if secret(element) {
        out.push_str(" (password)");
    } else if known(element) == Some(false) && !value.is_empty() && value != label {
        out.push_str(&format!(" value=\"{value}\""));
    }
    if element.disabled {
        out.push_str(" (disabled)");
    }
    if element.selected {
        out.push_str(" (selected)");
    }
    out
}

#[derive(Default)]
struct Listing {
    text: String,
    lines: usize,
    omitted: usize,
}

impl Listing {
    /// Adds the line if there is room; false when it was left out.
    fn push(&mut self, line: &str) -> bool {
        let full = self.lines == page::MAX_SNAPSHOT_LINES
            || self.text.chars().count() + line.chars().count() >= MAX_CHARS;
        // Once one line was left out, so are the rest: refs stay in the order of the window.
        if full || self.omitted > 0 {
            self.omitted += 1;
            return false;
        }
        self.text.push_str(line);
        self.text.push('\n');
        self.lines += 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn element(index: u64, role: &str, label: &str) -> Element {
        Element {
            index,
            role: role.to_string(),
            label: label.to_string(),
            token: format!("s1:{index}"),
            password: (role == "Edit").then_some(false),
            ..Element::default()
        }
    }

    fn state(elements: Vec<Element>) -> WindowState {
        WindowState {
            elements,
            ..WindowState::default()
        }
    }

    #[test]
    fn a_window_is_listed_with_refs_by_parent() {
        let pane = element(0, "Pane", "");
        let mut group = element(1, "Group", "Login");
        group.parent = Some(0);
        let mut name = element(2, "Edit", "Name");
        name.parent = Some(1);
        name.value = "ada".to_string();
        let mut state = state(vec![pane, group, name]);
        state.notes = vec![
            Note {
                parent: None,
                role: "Window".to_string(),
                label: "App".to_string(),
            },
            Note {
                parent: Some(1),
                role: "Text".to_string(),
                label: "Sign in".to_string(),
            },
        ];
        let text = Refs::default().list(7, 4, "App", 1, &state, None);
        assert_eq!(
            text,
            "elements of \"App\" (window 7):\n- group \"Login\" [ref=e1]\n  - text \"Sign in\"\n  \
             - textbox \"Name\" value=\"ada\" [ref=e2]\n"
        );
    }

    #[test]
    fn a_password_field_has_no_ref_and_shows_nothing_of_what_is_in_it() {
        let mut password = element(0, "Edit", "Password");
        password.password = Some(true);
        password.value = "hunter2".to_string();
        let mut inside = element(1, "Text", "hunter2");
        inside.parent = Some(0);
        let mut unknown = element(2, "Edit", "Other");
        unknown.password = None;
        unknown.value = "maybe-secret".to_string();
        let mut nameless = element(3, "Edit", "another-secret");
        nameless.password = None;
        nameless.value = "another-secret".to_string();
        let mut state = state(vec![password, inside, unknown, nameless]);
        state.notes = vec![
            Note {
                parent: Some(0),
                role: "Text".to_string(),
                label: "hunter2".to_string(),
            },
            Note {
                parent: None,
                role: "Edit".to_string(),
                label: "typed".to_string(),
            },
        ];
        let text = Refs::default().list(7, 4, "App", 1, &state, None);
        assert_eq!(
            text,
            "elements of \"App\" (window 7):\n- textbox \"Password\" (password)\n\
             - textbox \"Other\" [ref=e1]\n- textbox \"\" [ref=e2]\n"
        );
    }

    #[test]
    fn a_ref_keeps_what_the_driver_says_of_passwords_and_where_the_element_is() {
        let mut unknown = element(1, "Edit", "B");
        unknown.password = None;
        unknown.frame = Some((10, 20, 30, 40));
        let mut refs = Refs::default();
        let rows = vec![element(0, "Edit", "A"), unknown];
        refs.list(7, 4, "App", 1, &state(rows), None);
        let named = |r: &str| refs.find(r, 1).unwrap();
        assert_eq!(named("e1").password, Some(false));
        assert_eq!(named("e2").password, None);
        assert_eq!(named("e2").centre(), Some((25, 40)));
        assert_eq!(named("e1").centre(), None);
    }

    #[test]
    fn text_from_another_program_cannot_break_its_line() {
        let hostile = "Save\"\r\n- button \u{202e}evil\u{200b}\u{e0041}\u{7}\u{1b}[31m";
        let mut row = element(0, "Button", hostile);
        row.password = Some(false);
        row.value = "x".repeat(500);
        let text = Refs::default().list(7, 4, hostile, 1, &state(vec![row]), None);
        assert_eq!(text.lines().count(), 2, "{text}");
        assert!(
            text.contains("- button \"Save' - button evil[31m\" value=\""),
            "{text}"
        );
        assert!(
            text.chars()
                .all(|c| c == '\n' || (!c.is_control() && !invisible(c)))
        );
        assert!(text.chars().count() < 500, "{text}");
    }

    #[test]
    fn a_new_reading_or_driver_ends_the_earlier_refs_and_numbers_are_not_reused() {
        let mut refs = Refs::default();
        let one = state(vec![element(0, "Button", "A")]);
        refs.list(1, 4, "One", 1, &one, None);
        refs.list(2, 4, "Two", 1, &one, None);
        assert_eq!(refs.find("e1", 1).unwrap().window, 1);
        assert!(refs.list(1, 4, "One", 1, &one, None).contains("[ref=e3]"));
        assert_eq!(
            refs.find("e1", 1).unwrap_err(),
            "e1 is from an earlier reading of \"One\"; run `elements` again"
        );
        assert_eq!(refs.find("e2", 1).unwrap().token, "s1:0");
        refs.retire(2);
        assert!(refs.find("e2", 1).is_err());
        assert!(refs.find("e3", 2).unwrap_err().contains("earlier reading"));
        assert!(refs.find("e99", 1).unwrap_err().contains("there is no element"));
    }

    #[test]
    fn a_long_window_is_cut_and_says_so() {
        let many = (0..600).map(|i| element(i, "Button", "b")).collect();
        let mut refs = Refs::default();
        let text = refs.list(7, 4, "App", 1, &state(many), None);
        assert!(text.contains("200 more lines left out"), "{text}");
        assert!(refs.find("e400", 1).is_ok() && refs.find("e401", 1).is_err());

        let long = (0..400).map(|i| element(i, "Button", &"w".repeat(200))).collect();
        let text = refs.list(7, 4, "App", 1, &state(long), None);
        assert!(text.chars().count() < MAX_CHARS + 200, "{}", text.len());
        assert!(text.contains("more lines left out"));
    }

    #[test]
    fn nothing_of_a_field_nobody_can_tell_about_is_shown_whatever_its_kind_or_order() {
        // The child before its parent, which the driver does not rule out.
        let mut child = element(1, "Button", "inside-secret");
        child.parent = Some(0);
        let mut unknown = element(0, "Document", "Notes");
        unknown.value = "doc-secret".to_string();
        let mut combo = element(2, "ComboBox", "choice-secret");
        combo.value = "choice-secret".to_string();
        let mut state = state(vec![child, unknown, combo]);
        state.notes = vec![Note {
            parent: Some(0),
            role: "Text".to_string(),
            label: "text-secret".to_string(),
        }];
        let text = Refs::default().list(7, 4, "App", 1, &state, None);
        assert!(!text.contains("secret"), "{text}");
        assert!(!text.contains("value="), "{text}");

        // UI Automation says it is none.
        state.elements[1].asked = Some(false);
        let text = Refs::default().list(7, 4, "App", 1, &state, None);
        assert!(text.contains("value=\"doc-secret\""), "{text}");
        assert!(
            text.contains("inside-secret") && text.contains("text-secret"),
            "{text}"
        );

        state.elements[1].asked = Some(true);
        let text = Refs::default().list(7, 4, "App", 1, &state, None);
        assert!(text.contains("\"Notes\" (password)\n"), "{text}");
        assert!(
            !text.contains("doc-secret") && !text.contains("text-secret"),
            "{text}"
        );
    }

    #[test]
    fn a_query_finds_only_what_is_shown() {
        let pane = element(0, "Group", "Login");
        let mut field = element(1, "Edit", "Password");
        field.parent = Some(0);
        field.password = None;
        field.value = "hunter2".to_string();
        let other = element(2, "Button", "Cancel");
        let state = state(vec![pane, field, other]);
        let mut refs = Refs::default();
        let text = refs.list(7, 4, "App", 1, &state, Some("hunt"));
        assert!(text.contains("none found"), "{text}");
        let text = refs.list(7, 4, "App", 1, &state, Some("PASSW|nothing"));
        assert!(text.contains("Login") && text.contains("Password"), "{text}");
        assert!(!text.contains("Cancel"), "{text}");
    }

    #[test]
    fn a_reading_through_msaa_gives_no_ref() {
        let mut state = state(vec![element(0, "Button", "A")]);
        state.msaa = true;
        let text = Refs::default().list(7, 4, "App", 1, &state, None);
        assert!(!text.contains("[ref="), "{text}");
        assert!(text.contains("no refs"), "{text}");
    }

    #[test]
    fn a_role_that_is_no_plain_word_is_not_printed() {
        let row = element(0, "Button\" [ref=e1]", "A");
        let text = Refs::default().list(7, 4, "App", 1, &state(vec![row]), None);
        assert!(text.contains("- element \"A\""), "{text}");
    }
}
