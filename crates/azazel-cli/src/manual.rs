//! The documentation shipped inside the binary, for agents: `azazel://` lists the pages of `docs/`,
//! `azazel://<page>` and `azazel://<page>#<section>` return them, `azazel://search/<words>` finds
//! the sections that answer a question.

use std::collections::HashMap;
use std::io::Read;
use std::sync::Arc;

use async_trait::async_trait;
use azazel_agent::{AgentInfo, ToolCtx};
use azazel_ai::Block;
use azazel_core::prompt::SystemPartProvider;
use azazel_core::{ExtError, Extension, Lines, Registrar, Scheme};
use flate2::read::DeflateDecoder;

/// What is longer than this and has sections is answered with the list of them: the longest pages
/// would fill a good part of a small model's context.
const WHOLE_BYTES: usize = 16 * 1024;
/// Sections a search returns.
const HITS: usize = 10;
/// Characters shown of the line a search found.
const SNIPPET_CHARS: usize = 200;
/// The page the index is made from.
const INDEX: &str = "README";

const HINT: &str = "# About azazel\nYou run inside azazel. Its documentation is built in: `read` \
`azazel://` for the pages, `azazel://search/<words>` to find a section. Look there, not in your memory \
or on the web, when the user asks what azazel can do or how to set it up, or when you need to know how \
one of its tools, settings or commands works.";

struct Page {
    /// Its file name without `.md`.
    name: String,
    text: String,
}

struct Heading {
    level: usize,
    text: String,
    anchor: String,
    /// Where its line starts.
    start: usize,
    /// Where the text under it ends: at the next heading.
    own_end: usize,
    /// Where its section ends: at the next heading that is not below it.
    end: usize,
}

/// The pages as the build script packed them, inflated anew each time: they are a megabyte, and
/// most sessions never ask.
fn pages() -> Vec<Page> {
    static PACKED: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/docs.deflate"));
    let mut text = String::new();
    if let Err(e) = DeflateDecoder::new(PACKED).read_to_string(&mut text) {
        tracing::warn!("the documentation in the binary is damaged: {e}");
    }
    text.split('\0')
        .filter_map(|page| page.split_once('\n'))
        .map(|(name, text)| Page {
            name: name.to_string(),
            text: text.to_string(),
        })
        .collect()
}

/// The anchor GitHub makes of a heading: lower case, formatting and punctuation dropped, spaces
/// to hyphens.
pub fn slug(heading: &str) -> String {
    // A link in a heading counts by its text.
    let mut text = String::new();
    let mut rest = heading;
    while let Some(open) = rest.find('[') {
        let Some(close) = rest[open..].find("](") else {
            break;
        };
        let Some(end) = rest[open + close..].find(')') else {
            break;
        };
        text.push_str(&rest[..open]);
        text.push_str(&rest[open + 1..open + close]);
        rest = &rest[open + close + end + 1..];
    }
    text.push_str(rest);
    text.to_lowercase()
        .chars()
        .filter_map(|c| match c {
            ' ' => Some('-'),
            c if c.is_alphanumeric() || c == '-' || c == '_' => Some(c),
            _ => None,
        })
        .collect()
}

fn headings(text: &str) -> Vec<Heading> {
    let mut out: Vec<Heading> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    // The backticks that opened the code block a line is in.
    let mut fence = 0;
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        let at = start;
        start += line.len();
        let trimmed = line.trim();
        let ticks = trimmed.chars().take_while(|c| *c == '`').count();
        if fence > 0 {
            if ticks >= fence && ticks == trimmed.len() {
                fence = 0;
            }
            continue;
        }
        if ticks >= 3 {
            fence = ticks;
            continue;
        }
        let level = line.chars().take_while(|c| *c == '#').count();
        let Some(title) = line[level..].strip_prefix(' ').filter(|_| level > 0) else {
            continue;
        };
        let slug = slug(title.trim());
        let count = seen.entry(slug.clone()).or_insert(0);
        let anchor = match *count {
            0 => slug,
            n => format!("{slug}-{n}"),
        };
        *count += 1;
        out.push(Heading {
            level,
            text: title.trim().replace('`', ""),
            anchor,
            start: at,
            own_end: text.len(),
            end: text.len(),
        });
    }
    for at in 0..out.len() {
        let (level, rest) = (out[at].level, &out[at + 1..]);
        let own_end = rest.first().map(|next| next.start);
        let end = rest
            .iter()
            .find(|next| next.level <= level)
            .map(|next| next.start);
        out[at].own_end = own_end.unwrap_or(text.len());
        out[at].end = end.unwrap_or(text.len());
    }
    out
}

/// The list of pages, from the tables of `docs/README.md`.
fn index(pages: &[Page]) -> String {
    let mut out = String::from(
        "# azazel's documentation\n\n\
         Read a page with azazel://<page>, a section with azazel://<page>#<section>, and search every page \
         with azazel://search/<words>. A link `team.md#worktrees` in a page is azazel://team#worktrees.\n",
    );
    let readme = pages.iter().find(|page| page.name == INDEX);
    for line in readme.map_or("", |page| page.text.as_str()).lines() {
        if let Some(group) = line.strip_prefix("## ") {
            out.push_str(&format!("\n## {group}\n\n"));
        } else if let Some((_, rest)) = line.split_once("](")
            && line.starts_with("| [")
            && let Some((file, about)) = rest.split_once(") | ")
        {
            let name = file.trim_end_matches(".md");
            let about = about.trim_end_matches('|').trim_end();
            out.push_str(&format!("- azazel://{name}: {about}\n"));
        }
    }
    out
}

/// The part of `page` from `start` to `end`, whole when it is short, else its opening and the
/// list of `inner`, the headings in it.
fn show(page: &Page, start: usize, end: usize, inner: &[Heading]) -> String {
    let whole = page.text[start..end].trim_end();
    let (Some(first), true) = (inner.first(), whole.len() > WHOLE_BYTES) else {
        return whole.to_string();
    };
    let mut out = format!(
        "{}\n\n[{} KB in all, so only its sections are listed. Read one by its address; `offset` and `limit` \
         give lines of the whole.]\n\n",
        page.text[start..first.start].trim_end(),
        whole.len() / 1024
    );
    let top = inner.iter().map(|heading| heading.level).min().unwrap_or(1);
    for heading in inner {
        out.push_str(&format!(
            "{}- azazel://{}#{}: {} ({:.1} KB)\n",
            "  ".repeat(heading.level - top),
            page.name,
            heading.anchor,
            heading.text,
            (heading.end - heading.start) as f64 / 1024.0
        ));
    }
    out
}

/// The line of `text` that holds the most of `words`.
fn best_line(text: &str, words: &[String]) -> String {
    let held = |line: &str| {
        let line = line.to_lowercase();
        words.iter().filter(|word| line.contains(word.as_str())).count()
    };
    let mut best = (0, "");
    for line in text.lines().skip(1) {
        let count = held(line);
        if count > best.0 {
            best = (count, line.trim());
        }
    }
    let mut out: String = best.1.chars().take(SNIPPET_CHARS).collect();
    if out.len() < best.1.len() {
        out.push('…');
    }
    out
}

fn search(pages: &[Page], query: &str) -> Result<String, String> {
    let mut words: Vec<String> = query
        .replace("%20", " ")
        .split_whitespace()
        .map(|word| word.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase())
        .filter(|word| !word.is_empty())
        .collect();
    words.sort();
    words.dedup();
    if words.is_empty() {
        return Err("azazel://search/<words>: give the words to look for".to_string());
    }
    struct Section<'a> {
        page: &'a Page,
        heading: Heading,
        /// What each word counts for in it, before its rarity: more in the heading.
        weights: Vec<f64>,
    }
    let mut total = 0;
    let mut found: Vec<Section> = Vec::new();
    for page in pages.iter().filter(|page| page.name != INDEX) {
        for heading in headings(&page.text) {
            total += 1;
            let text = page.text[heading.start..heading.own_end].to_lowercase();
            let title = heading.text.to_lowercase();
            let weights: Vec<f64> = words
                .iter()
                .map(|word| {
                    let count = text.matches(word.as_str()).count() as f64;
                    count / (count + 1.0) + f64::from(u8::from(title.contains(word.as_str())))
                })
                .collect();
            if weights.iter().any(|weight| *weight > 0.0) {
                found.push(Section {
                    page,
                    heading,
                    weights,
                });
            }
        }
    }
    if found.is_empty() {
        return Err(format!(
            "no section holds a word of `{}`; azazel:// lists the pages",
            query.trim()
        ));
    }
    let rarity: Vec<f64> = (0..words.len())
        .map(|w| {
            let holders = found.iter().filter(|section| section.weights[w] > 0.0).count();
            (1.0 + f64::from(total) / holders.max(1) as f64).ln()
        })
        .collect();
    let score = |section: &Section| -> f64 {
        let pairs = section.weights.iter().zip(&rarity);
        pairs.map(|(weight, rarity)| weight * rarity).sum()
    };
    found.sort_by(|a, b| score(b).total_cmp(&score(a)));
    let lines: Vec<String> = found
        .iter()
        .take(HITS)
        .map(|section| {
            let Section { page, heading, .. } = section;
            let line = best_line(&page.text[heading.start..heading.own_end], &words);
            format!(
                "azazel://{}#{}: {}\n  {line}",
                page.name, heading.anchor, heading.text
            )
        })
        .collect();
    Ok(format!(
        "{} of {} sections that hold a word of it, best first:\n\n{}",
        lines.len(),
        found.len(),
        lines.join("\n")
    ))
}

/// What `azazel://<rest>` names. `part` asks for it whole, to take lines from.
fn lookup(rest: &str, part: bool) -> Result<String, String> {
    let pages = pages();
    let rest = rest.trim();
    if let Some(query) = rest.strip_prefix("search/") {
        return search(&pages, query);
    }
    let (name, anchor) = rest.split_once('#').unwrap_or((rest, ""));
    let name = name.trim_matches('/');
    let name = name.strip_suffix(".md").unwrap_or(name);
    if name.is_empty() || name.eq_ignore_ascii_case(INDEX) {
        return Ok(index(&pages));
    }
    let Some(page) = pages.iter().find(|page| page.name.eq_ignore_ascii_case(name)) else {
        let names: Vec<&str> = pages.iter().map(|page| page.name.as_str()).collect();
        return Err(format!(
            "azazel's documentation has no page `{name}`; the pages are: {}. azazel://search/<words> searches them",
            names.join(", ")
        ));
    };
    let headings = headings(&page.text);
    let (start, end, inner) = if anchor.is_empty() {
        // The first heading is the title of the page.
        (0, page.text.len(), headings.get(1..).unwrap_or_default())
    } else {
        let Some(at) = headings
            .iter()
            .position(|heading| heading.anchor.eq_ignore_ascii_case(anchor))
        else {
            return Err(format!(
                "the page `{}` has no section `{anchor}`; its sections are: {}",
                page.name,
                headings
                    .iter()
                    .map(|heading| heading.anchor.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        };
        let heading = &headings[at];
        let below = headings[at + 1..]
            .iter()
            .take_while(|inner| inner.start < heading.end)
            .count();
        (heading.start, heading.end, &headings[at + 1..at + 1 + below])
    };
    Ok(if part {
        page.text[start..end].trim_end().to_string()
    } else {
        show(page, start, end, inner)
    })
}

struct ManualScheme;

#[async_trait]
impl Scheme for ManualScheme {
    fn scheme(&self) -> &str {
        "azazel"
    }

    async fn read(&self, rest: &str, ctx: &ToolCtx) -> Result<Vec<Block>, String> {
        self.read_lines(rest, Lines::default(), ctx).await
    }

    async fn read_lines(&self, rest: &str, lines: Lines, _: &ToolCtx) -> Result<Vec<Block>, String> {
        let part = lines != Lines::default();
        let text = lookup(rest, part)?;
        if !part {
            return Ok(vec![Block::text(text)]);
        }
        let (output, _) = azazel_tools::read::render_text(&text, lines.offset, lines.limit);
        if output.is_error {
            return Err(output.text_content());
        }
        Ok(output.content)
    }
}

/// Tells agents that the documentation is there.
struct Hint {
    lead: bool,
}

#[async_trait]
impl SystemPartProvider for Hint {
    async fn render(&self, agent: &AgentInfo) -> Option<String> {
        (self.lead || agent.depth > 0).then(|| HINT.to_string())
    }
}

/// Registers `azazel://` and the lines of the system prompt that point to it.
pub struct ManualExt {
    /// Whether the lead is told too: not when `--system-prompt` replaces its prompt.
    pub lead: bool,
}

impl Extension for ManualExt {
    fn id(&self) -> &str {
        "manual"
    }

    fn register(&self, r: &mut Registrar) -> Result<(), ExtError> {
        r.scheme(Arc::new(ManualScheme));
        r.system_part("rules", Arc::new(Hint { lead: self.lead }));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_page_is_in_the_index_and_every_link_between_pages_leads_somewhere() {
        let pages = pages();
        let index = lookup("", false).unwrap();
        for page in pages.iter().filter(|page| page.name != INDEX) {
            assert!(
                index.contains(&format!("- azazel://{}: ", page.name)),
                "{}",
                page.name
            );
            for link in page.text.split("](").skip(1) {
                let target = link.split(')').next().unwrap_or_default();
                let (file, _) = target.split_once('#').unwrap_or((target, ""));
                if file.ends_with(".md") && !file.contains('/') {
                    let found = lookup(target, false);
                    assert!(found.is_ok(), "{}: {found:?}", page.name);
                }
            }
        }
    }

    #[test]
    fn a_long_page_lists_sections_that_can_be_read_one_by_one() {
        let page = lookup("tools", false).unwrap();
        assert!(page.len() < WHOLE_BYTES, "{}", page.len());
        assert!(page.contains("- azazel://tools#url-schemes-read-accepts: URL schemes read accepts ("));
        let section = lookup("tools.md#url-schemes-read-accepts", false).unwrap();
        assert!(section.starts_with("## URL schemes"), "{section}");
        assert!(section.contains("`azazel://search/<words>`"));
        assert!(!section.contains("\n## "), "{section}");
        // Lines are taken from the page itself.
        assert!(lookup("tools", true).unwrap().len() > 100_000);
    }

    #[test]
    fn a_search_puts_the_section_about_it_first() {
        for (query, first) in [
            ("fill_login password", "azazel://web-and-browser#signing-in"),
            ("url%20schemes", "azazel://tools#url-schemes-read-accepts"),
        ] {
            let found = lookup(&format!("search/{query}"), false).unwrap();
            let (_, hits) = found.split_once("\n\n").unwrap();
            assert!(hits.starts_with(first), "{query}: {found}");
        }
        assert!(lookup("search/", false).is_err());
        assert!(lookup("search/qqzzxx", false).is_err());
    }

    #[test]
    fn a_wrong_address_names_the_right_ones() {
        assert!(lookup("nope", false).unwrap_err().contains("permissions, "));
        assert!(
            lookup("goals#nope", false)
                .unwrap_err()
                .contains("its sections are: ")
        );
    }

    #[test]
    fn a_heading_in_a_code_block_is_none() {
        let found = headings("# A\n```sh\n# no\n```\n## B\n### C\n## B\n");
        let anchors: Vec<&str> = found.iter().map(|heading| heading.anchor.as_str()).collect();
        assert_eq!(anchors, ["a", "b", "c", "b-1"]);
        assert_eq!((found[1].end, found[2].end), (found[3].start, found[3].start));
    }
}
