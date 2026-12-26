//! `cargo xtask release <x.y.z>`: the version bump and the changelog of a release. It edits
//! files and nothing else: committing, tagging and pushing stay with the person releasing.

use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};

const MANIFEST: &str = "Cargo.toml";
const LOCK: &str = "Cargo.lock";
const CHANGELOG: &str = "CHANGELOG.md";
const UNRELEASED: &str = "## [Unreleased]";

/// `x.y.z` as numbers, which order as versions do; `None` for anything else.
fn parse_version(text: &str) -> Option<[u64; 3]> {
    let part = |p: &str| {
        let canonical = p == "0" || !p.starts_with('0');
        let digits = p.bytes().all(|b| b.is_ascii_digit());
        (canonical && digits).then(|| p.parse::<u64>().ok()).flatten()
    };
    let mut parts = text.split('.');
    let version = [part(parts.next()?)?, part(parts.next()?)?, part(parts.next()?)?];
    parts.next().is_none().then_some(version)
}

/// Where the value of `version` under `[workspace.package]` is in the manifest.
fn version_span(manifest: &str) -> Option<std::ops::Range<usize>> {
    let mut offset = 0;
    let mut inside = false;
    for line in manifest.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            inside = trimmed == "[workspace.package]";
        } else if inside
            && trimmed
                .strip_prefix("version")
                .is_some_and(|rest| rest.trim_start().starts_with('='))
        {
            let start = line.find('"')? + 1;
            let end = start + line[start..].find('"')?;
            return Some(offset + start..offset + end);
        }
        offset += line.len();
    }
    None
}

/// The changelog with the `[Unreleased]` section dated as `version`, below a new empty one.
fn release_section(changelog: &str, version: &str, date: &str) -> Result<String> {
    if changelog
        .lines()
        .any(|line| line.starts_with(&format!("## [{version}]")))
    {
        bail!("{CHANGELOG} already has a section for {version}");
    }
    let mut offset = 0;
    let mut heading = None;
    let mut empty = true;
    for line in changelog.split_inclusive('\n') {
        let text = line.trim();
        if heading.is_none() {
            if text == UNRELEASED {
                heading = Some((offset, line));
            }
        } else if text.starts_with("## ") {
            break;
        } else if !text.is_empty() && !text.starts_with("###") {
            empty = false;
        }
        offset += line.len();
    }
    let Some((at, line)) = heading else {
        bail!("{CHANGELOG} has no `{UNRELEASED}` section");
    };
    if empty {
        bail!("the `{UNRELEASED}` section of {CHANGELOG} is empty: there is nothing to release");
    }
    let eol = if line.ends_with("\r\n") { "\r\n" } else { "\n" };
    Ok(format!(
        "{}{UNRELEASED}{eol}{eol}## [{version}] - {date}{eol}{}",
        &changelog[..at],
        &changelog[at + line.len()..]
    ))
}

/// The new manifest and changelog, or why nothing may be changed. `dirty` is what
/// `git status --porcelain` says about the three files.
fn plan(manifest: &str, changelog: &str, dirty: &str, version: &str, date: &str) -> Result<(String, String)> {
    let Some(next) = parse_version(version) else {
        bail!("`{version}` is not a version of the form x.y.z");
    };
    let span = version_span(manifest)
        .with_context(|| format!("{MANIFEST} has no version under [workspace.package]"))?;
    let current = &manifest[span.clone()];
    let Some(old) = parse_version(current) else {
        bail!("the current version `{current}` in {MANIFEST} is not of the form x.y.z");
    };
    if next <= old {
        bail!("{version} is not higher than the current version {current}");
    }
    let changelog = release_section(changelog, version, date)?;
    if !dirty.trim().is_empty() {
        bail!("commit or set aside these changes first:\n{}", dirty.trim_end());
    }
    let mut manifest = manifest.to_string();
    manifest.replace_range(span, version);
    Ok((manifest, changelog))
}

/// Fails unless the lock files differ only in lines that moved from version `old` to `new`,
/// which is what the workspace's own packages do.
fn only_versions_moved(before: &str, after: &str, old: &str, new: &str) -> Result<()> {
    let (from, to) = (format!("version = \"{old}\""), format!("version = \"{new}\""));
    let same = before.lines().count() == after.lines().count()
        && before
            .lines()
            .zip(after.lines())
            .all(|(a, b)| a == b || (a == from && b == to));
    if !same {
        bail!("cargo changed more in {LOCK} than the versions of the workspace's packages; check its diff");
    }
    Ok(())
}

/// `YYYY-MM-DD` in UTC, `seconds` after the start of 1970.
fn utc_date(seconds: u64) -> String {
    // Howard Hinnant's `civil_from_days`: count in 400-year eras of years that start in March,
    // so that the leap day is the last day of its year.
    let days = seconds / 86_400 + 719_468;
    let (era, day_of_era) = (days / 146_097, days % 146_097);
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

fn read(root: &Path, name: &str) -> Result<String> {
    std::fs::read_to_string(root.join(name)).with_context(|| format!("could not read {name}"))
}

fn write(root: &Path, name: &str, text: &str) -> Result<()> {
    std::fs::write(root.join(name), text).with_context(|| format!("could not write {name}"))
}

pub fn run(root: &Path, args: &[String]) -> Result<()> {
    let [version] = args else {
        bail!("usage: cargo xtask release <x.y.z>");
    };
    let status = Command::new("git")
        .args(["status", "--porcelain", "--", MANIFEST, LOCK, CHANGELOG])
        .current_dir(root)
        .output()
        .context("could not run git")?;
    if !status.status.success() {
        bail!(
            "git status failed: {}",
            String::from_utf8_lossy(&status.stderr).trim()
        );
    }
    let manifest = read(root, MANIFEST)?;
    let lock = read(root, LOCK)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("the clock is set before 1970")?;
    let (new_manifest, new_changelog) = plan(
        &manifest,
        &read(root, CHANGELOG)?,
        &String::from_utf8_lossy(&status.stdout),
        version,
        &utc_date(now.as_secs()),
    )?;
    let old = version_span(&manifest)
        .map(|span| &manifest[span])
        .unwrap_or_default();

    let mut changed: Vec<&str> = Vec::new();
    let mut apply = || -> Result<()> {
        write(root, MANIFEST, &new_manifest)?;
        changed.push(MANIFEST);
        let updated = Command::new(env!("CARGO"))
            .args(["update", "--workspace", "--offline"])
            .current_dir(root)
            .status()
            .context("could not run cargo")?;
        if read(root, LOCK)? != lock {
            changed.push(LOCK);
        }
        if !updated.success() {
            bail!("cargo update --workspace --offline failed");
        }
        let mut new_lock = read(root, LOCK)?;
        only_versions_moved(&lock, &new_lock, old, version)?;
        // cargo writes the lock file with LF, whatever it had before.
        if lock.contains("\r\n") && !new_lock.contains("\r\n") {
            new_lock = new_lock.replace('\n', "\r\n");
            write(root, LOCK, &new_lock)?;
        }
        write(root, CHANGELOG, &new_changelog)?;
        changed.push(CHANGELOG);
        Ok(())
    };
    if let Err(e) = apply() {
        let changed = match changed.is_empty() {
            true => "no file was changed".to_string(),
            false => format!("already changed: {}", changed.join(", ")),
        };
        return Err(e.context(format!("the release was not prepared; {changed}")));
    }

    println!(
        "\nprepared {version} in {}. Next:\n\
         1. review the diff: git diff\n\
         2. run the gates: cargo xtask check --all\n\
         3. commit: git commit -am \"Release {version}\"\n\
         4. tag, and push when you mean to release: git tag v{version}",
        changed.join(", ")
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const TOML: &str = "[workspace]\nmembers = []\n\n[workspace.package]\nversion = \"1.2.9\"\nedition = \"2024\"\n\n[dependencies]\nx = { version = \"1.2.9\" }\n";
    const LOG: &str =
        "# Changelog\n\n## [Unreleased]\n\n### Fixed\n\n- A thing.\n\n## [1.2.9] - 2026-01-01\n\n- Old.\n";

    fn refusal(manifest: &str, changelog: &str, dirty: &str, version: &str) -> String {
        plan(manifest, changelog, dirty, version, "2028-02-29")
            .unwrap_err()
            .to_string()
    }

    #[test]
    fn versions_order_by_number_and_only_x_y_z_is_one() {
        assert!(parse_version("1.10.0") > parse_version("1.9.9"));
        assert!(parse_version("2.0.0") > parse_version("1.99.99"));
        for wrong in [
            "1.2",
            "1.2.3.4",
            "v1.2.3",
            "1.2.3-rc1",
            "1.02.3",
            "1..3",
            "+1.2.3",
        ] {
            assert_eq!(parse_version(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn both_files_change_and_keep_their_line_endings() {
        for eol in ["\n", "\r\n"] {
            let (manifest, changelog) = (TOML.replace('\n', eol), LOG.replace('\n', eol));
            let (new_manifest, new_changelog) =
                plan(&manifest, &changelog, "", "1.3.0", "2028-02-29").unwrap();
            assert_eq!(
                new_manifest,
                manifest.replacen("version = \"1.2.9\"", "version = \"1.3.0\"", 1)
            );
            let expected = LOG.replace(
                "## [Unreleased]\n",
                "## [Unreleased]\n\n## [1.3.0] - 2028-02-29\n",
            );
            assert_eq!(new_changelog, expected.replace('\n', eol));
        }
    }

    #[test]
    fn a_release_is_refused_with_the_reason() {
        for version in ["1.2.9", "1.2.8", "0.9.0"] {
            assert!(refusal(TOML, LOG, "", version).contains("not higher"));
        }
        assert!(refusal(TOML, LOG, "", "1.3").contains("x.y.z"));
        for empty in [
            "## [Unreleased]\n\n## [1.2.9]\n\n- Old.\n",
            "## [Unreleased]\n\n### Added\n",
        ] {
            assert!(refusal(TOML, empty, "", "1.3.0").contains("is empty"), "{empty}");
        }
        let taken = format!("{LOG}\n## [1.3.0] - 2025-01-01\n");
        assert!(refusal(TOML, &taken, "", "1.3.0").contains("already has"));
        assert!(refusal(TOML, "# Changelog\n", "", "1.3.0").contains("no `## [Unreleased]`"));
        assert!(refusal(TOML, LOG, " M Cargo.lock\n", "1.3.0").contains(" M Cargo.lock"));
    }

    #[test]
    fn only_the_versions_of_the_workspace_may_move_in_the_lock_file() {
        let before = "name = \"a\"\nversion = \"1.2.9\"\nname = \"b\"\nversion = \"4.0.0\"\n";
        let bumped = before.replace("1.2.9", "1.3.0");
        assert!(only_versions_moved(before, &bumped, "1.2.9", "1.3.0").is_ok());
        let more = bumped.replace("4.0.0", "4.0.1");
        assert!(only_versions_moved(before, &more, "1.2.9", "1.3.0").is_err());
        let added = format!("{bumped}name = \"c\"\n");
        assert!(only_versions_moved(before, &added, "1.2.9", "1.3.0").is_err());
    }

    #[test]
    fn the_date_is_the_utc_day() {
        assert_eq!(utc_date(0), "1970-01-01");
        assert_eq!(utc_date(951_782_400), "2000-02-29");
        assert_eq!(utc_date(1_835_481_599), "2028-02-29");
        assert_eq!(utc_date(1_835_481_600), "2028-03-01");
        assert_eq!(utc_date(1_798_761_599), "2026-12-31");
    }
}
