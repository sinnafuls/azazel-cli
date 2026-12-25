//! What the lead proposes, and the checks it passes before anything starts.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path};

use azazel_core::PermissionState;
use azazel_core::paths::canonical;
use azazel_core::permissions::pc_protected;
use serde::{Deserialize, Serialize};

use crate::team::{LEAD, valid_id};

/// The user approves a plan by reading all of it, so a plan too large to read is refused.
const MAX_PARTS: usize = 32;
const MAX_CONTRACTS: usize = 20;
/// Check commands of one part, and of the merged tree.
const MAX_CHECKS: usize = 10;
const MAX_OWNS: usize = 20;
const MAX_NAME_CHARS: usize = 200;
const MAX_COMMAND_CHARS: usize = 500;
const MAX_GOAL_CHARS: usize = 2000;
const MAX_BRIEF_CHARS: usize = 4000;
const MAX_CONTRACT_CHARS: usize = 16_000;
const MAX_PLAN_CHARS: usize = 64_000;
/// Longest `owns` glob that is looked at.
const MAX_GLOB_CHARS: usize = 512;
/// Most alternatives a `{a,b}` glob is expanded into before its braces count as `*`.
const MAX_ALTERNATIVES: usize = 64;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub goal: String,
    #[serde(default)]
    pub contracts: Vec<Contract>,
    pub parts: Vec<Part>,
    /// Commands run on the merged tree after each merge.
    #[serde(default)]
    pub checks: Vec<String>,
    /// What the verifier checks the whole against.
    #[serde(default)]
    pub final_check: String,
}

/// A file the lead writes before the fan-out.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Contract {
    pub path: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Part {
    pub id: String,
    pub title: String,
    pub brief: String,
    /// Path globs of the files the part may change.
    #[serde(default)]
    pub owns: Vec<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub checks: Vec<String>,
    /// The agent definition that builds it; `coder` when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

impl Part {
    /// The agent definition that builds this part.
    pub fn agent(&self) -> &str {
        self.agent.as_deref().unwrap_or("coder")
    }
}

impl Plan {
    fn check_size(&self) -> Result<(), String> {
        let mut total = 0;
        let mut text = |what: &str, value: &str, most: usize| {
            let length = value.chars().count();
            total += length;
            if length > most {
                return Err(format!(
                    "{what} has {length} characters; at most {most} are allowed: the user has to read the \
                     whole plan"
                ));
            }
            Ok(())
        };
        let count = |what: &str, length: usize, most: usize| match length > most {
            true => Err(format!("{what}: {length}, at most {most}")),
            false => Ok(()),
        };
        count("parts", self.parts.len(), MAX_PARTS)?;
        count("contracts", self.contracts.len(), MAX_CONTRACTS)?;
        count("checks of the merged tree", self.checks.len(), MAX_CHECKS)?;
        text("the goal", &self.goal, MAX_GOAL_CHARS)?;
        text("`final_check`", &self.final_check, MAX_GOAL_CHARS)?;
        for check in &self.checks {
            text("a check command", check, MAX_COMMAND_CHARS)?;
        }
        for contract in &self.contracts {
            text("a contract path", &contract.path, MAX_NAME_CHARS)?;
            text("a contract", &contract.content, MAX_CONTRACT_CHARS)?;
        }
        for part in &self.parts {
            count("checks of one part", part.checks.len(), MAX_CHECKS)?;
            count("`owns` globs of one part", part.owns.len(), MAX_OWNS)?;
            count("dependencies of one part", part.depends_on.len(), MAX_PARTS)?;
            text("a part id", &part.id, MAX_NAME_CHARS)?;
            text("a title", &part.title, MAX_NAME_CHARS)?;
            text("an agent name", part.agent(), MAX_NAME_CHARS)?;
            text("a brief", &part.brief, MAX_BRIEF_CHARS)?;
            for glob in &part.owns {
                text("an `owns` glob", glob, MAX_GLOB_CHARS)?;
            }
            for name in &part.depends_on {
                text("a dependency", name, MAX_NAME_CHARS)?;
            }
            for check in &part.checks {
                text("a check command", check, MAX_COMMAND_CHARS)?;
            }
        }
        if total > MAX_PLAN_CHARS {
            return Err(format!(
                "the plan has {total} characters; at most {MAX_PLAN_CHARS} are allowed: the user has to \
                 read the whole plan"
            ));
        }
        Ok(())
    }

    /// Refuses a plan that could not be run: fewer than two parts, ids that are unusable or used
    /// twice, unknown or circular dependencies, parts that may run at the same time and own the
    /// same files, and contract paths that leave the project or name a protected or secret file.
    pub fn validate(&self, project_root: &Path, permissions: &PermissionState) -> Result<(), String> {
        if self.parts.len() < 2 {
            return Err("a swarm needs at least two parts".to_string());
        }
        self.check_size()?;
        let mut index = HashMap::new();
        let mut folded = HashSet::new();
        for (at, part) in self.parts.iter().enumerate() {
            let id = part.id.as_str();
            if !valid_id(id)
                || !id.starts_with(|c: char| c.is_ascii_alphanumeric())
                || is_device(id)
                || [LEAD, "parent", "all"].contains(&id.to_ascii_lowercase().as_str())
            {
                return Err(format!(
                    "`{id}` is not a usable part id: start with a letter or digit, use letters, digits, `-` \
                     and `_`, and not `lead`, `parent`, `all` or a device name of Windows"
                ));
            }
            // Ids name agents and branches, which some file systems do not tell apart by case.
            if !folded.insert(id.to_ascii_lowercase()) {
                return Err(format!("two parts are called `{id}`"));
            }
            index.insert(id, at);
        }
        let mut deps = Vec::new();
        for part in &self.parts {
            let mut own = Vec::new();
            for wanted in &part.depends_on {
                let at = index
                    .get(wanted.as_str())
                    .ok_or_else(|| format!("part `{}` depends on `{wanted}`, which is no part", part.id))?;
                own.push(*at);
            }
            deps.push(own);
        }
        // Everything each part comes after, directly or not.
        let after: Vec<HashSet<usize>> = (0..self.parts.len())
            .map(|start| {
                let mut seen = HashSet::new();
                let mut next: Vec<usize> = deps[start].clone();
                while let Some(at) = next.pop() {
                    if seen.insert(at) {
                        next.extend(&deps[at]);
                    }
                }
                seen
            })
            .collect();
        if let Some(at) = (0..self.parts.len()).find(|&at| after[at].contains(&at)) {
            return Err(format!(
                "part `{}` depends on itself through its dependencies",
                self.parts[at].id
            ));
        }
        let root = canonical(project_root);
        let owned = self
            .parts
            .iter()
            .map(|part| {
                if part.owns.is_empty() {
                    return Err(format!(
                        "part `{}` owns no files, so nothing of it could be merged",
                        part.id
                    ));
                }
                part.owns
                    .iter()
                    .map(|glob| {
                        patterns(glob)
                            .and_then(|patterns| {
                                check_owned(&patterns, &root, permissions)?;
                                Ok((glob, patterns))
                            })
                            .map_err(|why| format!("part `{}` owns `{glob}`: {why}", part.id))
                    })
                    .collect::<Result<Vec<_>, _>>()
            })
            .collect::<Result<Vec<_>, _>>()?;
        for a in 0..self.parts.len() {
            for b in a + 1..self.parts.len() {
                if after[a].contains(&b) || after[b].contains(&a) {
                    continue;
                }
                for (first, ours) in &owned[a] {
                    for (second, theirs) in &owned[b] {
                        if ours.iter().any(|x| theirs.iter().any(|y| intersect(x, y))) {
                            return Err(format!(
                                "parts `{}` and `{}` may run at the same time and both own files (`{first}` and \
                                 `{second}`): narrow one, or make one depend on the other",
                                self.parts[a].id, self.parts[b].id
                            ));
                        }
                    }
                }
            }
        }
        let mut contracts = HashSet::new();
        for contract in &self.contracts {
            if !contracts.insert(contract.path.replace('\\', "/").to_lowercase()) {
                return Err(format!("two contracts write `{}`", contract.path));
            }
            check_contract(&contract.path, project_root, permissions)
                .map_err(|why| format!("contract `{}`: {why}", contract.path))?;
        }
        Ok(())
    }
}

fn check_contract(path: &str, project_root: &Path, permissions: &PermissionState) -> Result<(), String> {
    let relative = Path::new(path);
    let inside = !path.is_empty()
        && relative
            .components()
            .all(|part| matches!(part, Component::Normal(_) | Component::CurDir));
    // Spellings Windows treats as another name: a stream (`x:y`), trailing dots and spaces.
    let plain = path
        .split(['/', '\\'])
        .all(|part| part == "." || (!part.contains(':') && !part.ends_with(['.', ' ']) && !is_device(part)));
    if !inside || !plain || path.ends_with(['/', '\\']) {
        return Err("it must be the relative path of a file inside the project".to_string());
    }
    let root = canonical(project_root);
    let written = root.join(relative);
    let real = canonical(&written);
    if !real.starts_with(&root) || real == root {
        return Err("it leads outside the project".to_string());
    }
    if pc_protected(path)
        || [&written, &real]
            .iter()
            .any(|p| permissions.is_protected("write", p))
    {
        return Err("it is a protected path".to_string());
    }
    if permissions.is_secret(&written) || permissions.is_secret(&real) {
        return Err("it is a file that holds secrets".to_string());
    }
    Ok(())
}

/// Whether Windows takes `name` for a device, with or without an extension.
fn is_device(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_lowercase();
    matches!(
        stem.as_str(),
        "con" | "prn" | "aux" | "nul" | "conin$" | "conout$"
    ) || stem
        .strip_prefix("com")
        .or_else(|| stem.strip_prefix("lpt"))
        .is_some_and(|n| n.len() == 1 && n.starts_with(|c: char| c.is_ascii_digit()))
}

/// Refuses a glob whose fixed beginning is a protected or secret path.
fn check_owned(patterns: &[Vec<String>], root: &Path, permissions: &PermissionState) -> Result<(), String> {
    for pattern in patterns {
        let fixed: Vec<&str> = pattern
            .iter()
            .map(String::as_str)
            .take_while(|segment| !segment.contains(['*', '?']))
            .collect();
        if fixed.is_empty() {
            continue;
        }
        let path = fixed.join("/");
        let full = root.join(&path);
        if pc_protected(&path) || permissions.is_protected("write", &full) {
            return Err(format!("`{path}` is a protected path"));
        }
        if permissions.is_secret(&full) {
            return Err(format!("`{path}` holds secrets"));
        }
    }
    Ok(())
}

/// A segment of a glob that stands for any number of path segments.
const ANY_DEPTH: &str = "**";

/// A glob as [`intersect`] compares it: its alternatives, each the list of its path segments,
/// made of literal characters, `?` and `*`. As the merge reads `owns`: `*` stays inside a segment,
/// `**` does not, and a pattern covers everything below what it names. Everything is lowercased,
/// as two file systems of three do not tell case apart. Where a glob is simplified, it matches
/// more than it did, never less.
fn patterns(glob: &str) -> Result<Vec<Vec<String>>, String> {
    if glob.chars().count() > MAX_GLOB_CHARS {
        return Err("the glob is too long".to_string());
    }
    let text = glob.trim().replace('\\', "/").to_lowercase();
    if text.starts_with('/') || text.contains(':') {
        return Err("it must be relative to the project".to_string());
    }
    let mut all = vec![text];
    // Braces, innermost first.
    while let Some((at, open, close)) = all.iter().enumerate().find_map(|(at, one)| {
        let close = one.find('}')?;
        let open = one[..close].rfind('{')?;
        Some((at, open, close))
    }) {
        let one = all.swap_remove(at);
        let choices: Vec<&str> = one[open + 1..close].split(',').collect();
        if all.len() + choices.len() > MAX_ALTERNATIVES {
            all = vec![ANY_DEPTH.to_string()];
            break;
        }
        all.extend(
            choices
                .iter()
                .map(|choice| format!("{}{choice}{}", &one[..open], &one[close + 1..])),
        );
    }
    all.iter()
        .map(|one| {
            let parts: Vec<&str> = one.split('/').filter(|part| !matches!(*part, "" | ".")).collect();
            if parts.contains(&"..") {
                return Err("`..` is not allowed".to_string());
            }
            Ok(parts.into_iter().map(segment).collect())
        })
        .collect()
}

/// One path segment of a glob: a class is any one character, and what cannot be told apart
/// (`a**b`, an unclosed class or brace) is any number of segments.
fn segment(part: &str) -> String {
    if part.contains(ANY_DEPTH) {
        return ANY_DEPTH.to_string();
    }
    let mut out = String::new();
    let mut chars = part.chars();
    while let Some(c) = chars.next() {
        match c {
            '[' => {
                // A negation is not the first member, after which `]` closes the class.
                if matches!(chars.clone().next(), Some('!' | '^')) {
                    chars.next();
                }
                let mut first = true;
                let closed = chars.any(|c| {
                    let ends = c == ']' && !first;
                    first = false;
                    ends
                });
                if !closed {
                    return ANY_DEPTH.to_string();
                }
                out.push('?');
            }
            '{' | '}' => return ANY_DEPTH.to_string(),
            other => out.push(other),
        }
    }
    out
}

/// Whether some path is covered by both patterns. A pattern that has run out covers all that
/// lies below, so the other may go on.
fn intersect(a: &[String], b: &[String]) -> bool {
    let (n, m) = (a.len(), b.len());
    // `can[i][j]`: the rest of `a` from `i` and of `b` from `j` can cover the same path.
    let mut can = vec![vec![true; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            can[i][j] = if a[i] == ANY_DEPTH || b[j] == ANY_DEPTH {
                can[i + 1][j] || can[i][j + 1]
            } else {
                same_name(&a[i], &b[j]) && can[i + 1][j + 1]
            };
        }
    }
    can[0][0]
}

/// Whether some name matches both segments.
fn same_name(a: &str, b: &str) -> bool {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let (n, m) = (a.len(), b.len());
    let mut can = vec![vec![false; m + 1]; n + 1];
    for i in (0..=n).rev() {
        for j in (0..=m).rev() {
            let (x, y) = (a.get(i), b.get(j));
            can[i][j] = match (x, y) {
                (None, None) => true,
                (Some('*'), _) if can[i + 1][j] => true,
                (_, Some('*')) if can[i][j + 1] => true,
                (Some('*'), Some(_)) => can[i][j + 1],
                (Some(_), Some('*')) => can[i + 1][j],
                (Some(x), Some(y)) => (x == y || *x == '?' || *y == '?') && can[i + 1][j + 1],
                (None, Some(_)) | (Some(_), None) => false,
            };
        }
    }
    can[0][0]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn overlap(a: &str, b: &str) -> bool {
        let (a, b) = (patterns(a).unwrap(), patterns(b).unwrap());
        a.iter().any(|x| b.iter().any(|y| intersect(x, y)))
    }

    #[test]
    fn globs_that_could_name_the_same_file_overlap() {
        for (a, b) in [
            ("src/a.rs", "src/a.rs"),
            ("src/A.rs", "src/a.rs"),
            ("src/**", "src/api/mod.rs"),
            ("src", "src/api/mod.rs"),
            ("src/api/**", "src/api"),
            ("**/*.rs", "src/a.rs"),
            ("**/mod.rs", "mod.rs"),
            // A pattern covers everything below what it names.
            ("plugins/a", "plugins/a/src/**"),
            ("plugins/a/", "plugins/a/x"),
            ("src/*", "src/sub/**"),
            // Case is not told apart.
            ("Plugins/Kit/**", "plugins/kit/src"),
            ("src/{a,b}/**", "src/b/x"),
            ("src/[ab].rs", "src/a.rs"),
            ("src/?.rs", "src/a.rs"),
            ("x[!]a]", "xb"),
            ("x[^]a]", "xb"),
            ("./src//a.rs", "src\\a.rs"),
            ("*", "anything/at/all"),
        ] {
            assert!(overlap(a, b), "{a} and {b}");
            assert!(overlap(b, a), "{b} and {a}");
        }
    }

    #[test]
    fn globs_that_cannot_name_the_same_file_do_not() {
        for (a, b) in [
            ("src/**", "tests/**"),
            ("src/**", "src2/**"),
            ("src/a.rs", "src/ab.rs"),
            ("src/*.rs", "src/*.md"),
            ("src/*.rs", "src/sub/**"),
            ("*.md", "docs/**"),
            ("plugins/a", "plugins/ab/**"),
            ("plugins/kit/**", "plugins/arena/**"),
            ("src/{a,b}/**", "src/c/**"),
        ] {
            assert!(!overlap(a, b), "{a} and {b}");
            assert!(!overlap(b, a), "{b} and {a}");
        }
    }
}
