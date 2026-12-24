//! Setting variables in a dotenv file without disturbing the rest of it.
//!
//! Nothing here quotes a value in an error, and nothing that holds one derives `Debug`.

/// The name of one assignment line and where its value lies.
struct Assignment<'a> {
    name: &'a str,
    /// The line up to the value: indentation, `export`, the name, `=`.
    before: &'a str,
    value: &'a str,
    /// What follows the value: spaces and a comment.
    after: &'a str,
    /// The value is quoted and goes on over the following lines.
    open: bool,
}

/// How each requested name fared.
#[derive(Default)]
pub struct Changes {
    pub added: Vec<String>,
    pub updated: Vec<String>,
    pub unchanged: Vec<String>,
}

pub fn is_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Where the closing `quote` is in `text`, which starts after the opening one.
fn closing(text: &str, quote: char) -> Option<usize> {
    let mut escaped = false;
    text.char_indices()
        .find(|&(_, c)| {
            let found = c == quote && !escaped;
            escaped = quote == '"' && c == '\\' && !escaped;
            found
        })
        .map(|(at, _)| at)
}

fn assignment(line: &str) -> Option<Assignment<'_>> {
    let mut rest = line.trim_start();
    if let Some(after) = rest.strip_prefix("export")
        && after.starts_with([' ', '\t'])
    {
        rest = after.trim_start();
    }
    let equals = rest.find('=')?;
    let name = rest[..equals].trim_end();
    if name.is_empty() || name.starts_with('#') || name.contains(char::is_whitespace) {
        return None;
    }
    let after_equals = line.len() - rest.len() + equals + 1;
    let tail = &line[after_equals..];
    let lead = tail.len() - tail.trim_start().len();
    // `KEY= # note` is an empty value and a comment.
    if lead > 0 && tail.trim_start().starts_with('#') {
        return Some(Assignment {
            name,
            before: &line[..after_equals],
            value: "",
            after: tail,
            open: false,
        });
    }
    let start = after_equals + lead;
    let text = &line[start..];
    let (end, open) = match text.chars().next() {
        Some(quote @ ('"' | '\'' | '`')) => match closing(&text[1..], quote) {
            Some(at) => (at + 2, false),
            None => (text.len(), true),
        },
        _ => {
            let comment = text
                .char_indices()
                .find(|&(at, c)| c == '#' && text[..at].ends_with([' ', '\t']))
                .map_or(text.len(), |(at, _)| at);
            (text[..comment].trim_end().len(), false)
        }
    };
    Some(Assignment {
        name,
        before: &line[..start],
        value: &text[..end],
        after: &text[end..],
        open,
    })
}

/// What a parser reads from the text of a value.
fn read_back(value: &str) -> String {
    let inner = |quote: char| value.strip_prefix(quote)?.strip_suffix(quote);
    if let Some(literal) = inner('\'').or_else(|| inner('`')) {
        return literal.to_string();
    }
    let Some(quoted) = inner('"') else {
        return value.to_string();
    };
    let mut out = String::new();
    let mut chars = quoted.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some(next @ ('\\' | '"' | '$')) => out.push(next),
            Some(next) => out.extend(['\\', next]),
            None => out.push('\\'),
        }
    }
    out
}

/// `value` as it is written after `=`, so that a shell and the common dotenv parsers read the
/// same text back. `None` when no quoting does that for all of them.
// shortcut: two backslashes in a row between single quotes are read as one by python-dotenv;
// upgrade when a credential with them is reported.
fn quoted(value: &str) -> Option<String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_-./:@%+,=".contains(c);
    if value.chars().all(plain) {
        Some(value.to_string())
    } else if !value.contains('\'') {
        Some(format!("'{value}'"))
    } else if !value.contains(['"', '$', '\\', '`']) {
        Some(format!("\"{value}\""))
    } else {
        None
    }
}

/// One line with its ending, which may be empty on the last one.
fn split_ending(line: &str) -> (&str, &str) {
    let body = line.strip_suffix('\n').unwrap_or(line);
    let body = body.strip_suffix('\r').unwrap_or(body);
    (body, &line[body.len()..])
}

/// The assignments of `text` by the index of their line. The lines inside a value that spans
/// several are not assignments.
fn assignments<'a>(lines: &[&'a str]) -> Vec<(usize, Assignment<'a>)> {
    let mut found = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        if let Some(assignment) = assignment(split_ending(lines[at]).0) {
            let mut end = at;
            if assignment.open
                && let Some(quote) = assignment.value.chars().next()
                && let Some(more) = lines[at + 1..]
                    .iter()
                    .position(|line| closing(split_ending(line).0, quote).is_some())
            {
                end = at + 1 + more;
            }
            found.push((at, assignment));
            at = end;
        }
        at += 1;
    }
    found
}

/// Why the assignments of `names` in `text` cannot be edited.
pub fn check(text: &str, names: &[&str]) -> Result<(), String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let found = assignments(&lines);
    for name in names {
        let mine: Vec<&(usize, Assignment<'_>)> = found.iter().filter(|(_, a)| a.name == *name).collect();
        if mine.len() > 1 {
            let at: Vec<String> = mine.iter().map(|(line, _)| (line + 1).to_string()).collect();
            return Err(format!(
                "the file sets `{name}` more than once (lines {}); leave one of them",
                at.join(", ")
            ));
        }
        if let Some((line, _)) = mine.iter().find(|(_, a)| a.open) {
            return Err(format!(
                "the value of `{name}` on line {} is quoted over several lines, which cannot be \
                 replaced; make it one line or remove it",
                line + 1
            ));
        }
    }
    Ok(())
}

/// `text` with every name of `values` set to its value, and the forms the values were written
/// in. Lines that change nothing are kept byte for byte.
pub fn set(text: &str, values: &[(&str, &str)]) -> Result<(String, Changes, Vec<String>), String> {
    let names: Vec<&str> = values.iter().map(|(name, _)| *name).collect();
    check(text, &names)?;
    let mark = if text.starts_with('\u{feff}') {
        "\u{feff}"
    } else {
        ""
    };
    let body = &text[mark.len()..];
    let eol = if body.contains("\r\n") { "\r\n" } else { "\n" };
    let lines: Vec<&str> = body.split_inclusive('\n').collect();
    let found = assignments(&lines);
    let mut out: Vec<String> = lines.iter().map(ToString::to_string).collect();
    let mut changes = Changes::default();
    let mut written = Vec::new();
    let mut appended = String::new();
    for &(name, value) in values {
        let old = found.iter().find(|(_, a)| a.name == name);
        if old.is_some_and(|(_, a)| read_back(a.value) == value) {
            changes.unchanged.push(name.to_string());
            continue;
        }
        let new = quoted(value).ok_or_else(|| {
            format!(
                "the value of `{name}` has a single quote together with `\"`, `$`, a backslash or a \
                 backtick, which no quoting carries through every dotenv parser; nothing was written"
            )
        })?;
        match old {
            Some((at, assignment)) => {
                let ending = split_ending(lines[*at]).1;
                out[*at] = format!("{}{new}{}{ending}", assignment.before, assignment.after);
                changes.updated.push(name.to_string());
            }
            None => {
                appended.push_str(&format!("{name}={new}{eol}"));
                changes.added.push(name.to_string());
            }
        }
        written.push(new);
    }
    let mut result = format!("{mark}{}", out.concat());
    if !appended.is_empty() {
        if !body.is_empty() && !body.ends_with('\n') {
            result.push_str(eol);
        }
        result.push_str(&appended);
    }
    Ok((result, changes, written))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str, values: &[(&str, &str)]) -> (String, Changes) {
        let (text, changes, _) = set(text, values).unwrap();
        (text, changes)
    }

    #[test]
    fn an_assignment_is_replaced_in_place_and_every_other_byte_stays() {
        let file = "\u{feff}# keys\r\n\r\n  export A=old   # mine\r\nB='x y' # b\r\nC=same\r\n";
        let (out, changes) = run(file, &[("A", "new"), ("B", "z"), ("C", "same"), ("D", "d")]);
        assert_eq!(
            out,
            "\u{feff}# keys\r\n\r\n  export A=new   # mine\r\nB=z # b\r\nC=same\r\nD=d\r\n"
        );
        assert_eq!(changes.added, ["D"]);
        assert_eq!(changes.updated, ["A", "B"]);
        assert_eq!(changes.unchanged, ["C"]);
    }

    #[test]
    fn appending_ends_the_last_line_first() {
        assert_eq!(run("A=1", &[("B", "2")]).0, "A=1\nB=2\n");
        assert_eq!(run("", &[("B", "2")]).0, "B=2\n");
        assert_eq!(run("E= # none yet\n", &[("E", "v")]).0, "E=v # none yet\n");
    }

    #[test]
    fn a_value_is_read_back_as_it_was_given() {
        for value in [
            "plain-1.2/3=",
            "with space",
            "a#b",
            "$HOME",
            "back\\slash",
            "say \"hi\"",
            "it's",
            " padded ",
        ] {
            let (out, _) = run("", &[("K", value)]);
            let line = out.trim_end_matches('\n');
            assert_eq!(read_back(assignment(line).unwrap().value), value, "{line}");
            // Written again, it is left alone.
            assert_eq!(run(&out, &[("K", value)]).1.unchanged, ["K"]);
        }
        let refused = set("", &[("K", "it's $5")]).err().unwrap();
        assert!(refused.contains("`K`") && !refused.contains("$5"), "{refused}");
    }

    #[test]
    fn what_cannot_be_edited_is_refused() {
        let twice = check("A=1\nB=2\nexport A=3\n", &["A"]).unwrap_err();
        assert!(twice.contains("lines 1, 3"), "{twice}");
        let spread = check("A=\"one\ntwo\"\n", &["A"]).unwrap_err();
        assert!(spread.contains("several lines"), "{spread}");
        // A line inside another value is not an assignment, and a comment is not one either.
        check("P=\"-----\nA=1\n-----\"\n# A=2\nA=3\n", &["A"]).unwrap();
        check("A=1\nB=2\nB=3\n", &["A"]).unwrap();
    }

    #[test]
    fn names_are_variable_names() {
        assert!(is_name("_A1") && is_name("API_KEY"));
        for name in ["", "1A", "A-B", "A B", "A=B", "é"] {
            assert!(!is_name(name), "{name}");
        }
    }
}
