//! `cargo xtask check [--base <ref>] [--all]`: the fast check before a change is handed over.

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::Value;

/// The directory of the package a changed file belongs to, `None` for a file outside any.
fn package_dir(file: &str) -> Option<String> {
    let mut parts = file.split('/');
    match (parts.next()?, parts.next()?, parts.next()) {
        ("crates", name, Some(_)) => Some(format!("crates/{name}")),
        ("xtask", "docs-check", Some(_)) => Some("xtask/docs-check".into()),
        ("xtask", _, _) => Some("xtask".into()),
        ("tests", "fixtures", Some(_)) => {
            let name = file.split('/').nth(2)?;
            Some(format!("tests/fixtures/{name}"))
        }
        _ => None,
    }
}

/// The package directories to check for `files`, sorted; `None` when the whole workspace is meant
/// because the root manifest or lockfile changed, or a file every crate's tests may read
/// (built-in skills, scripts of the scripted provider, cargo config).
fn changed_dirs(files: &[String]) -> Option<Vec<String>> {
    let shared = |f: &String| {
        f == "Cargo.toml"
            || f == "Cargo.lock"
            || f.starts_with("skills/")
            || f.starts_with("tests/fixtures/scripts/")
            || f.starts_with(".cargo/")
    };
    if files.iter().any(shared) {
        return None;
    }
    let mut dirs: Vec<String> = files.iter().filter_map(|f| package_dir(f)).collect();
    dirs.sort();
    dirs.dedup();
    Some(dirs)
}

/// The `name` under `[package]` of the manifest in `dir`, `None` when it has none (a deleted crate).
fn package_name(root: &Path, dir: &str) -> Option<String> {
    let manifest = std::fs::read_to_string(root.join(dir).join("Cargo.toml")).ok()?;
    let package = manifest.split("[package]").nth(1)?;
    package.lines().find_map(|line| {
        let value = line.trim().strip_prefix("name")?.trim_start().strip_prefix('=')?;
        Some(value.trim().trim_matches('"').to_string())
    })
}

/// The workspace packages that depend on one of `changed` and are not among them, sorted.
/// `metadata` is what `cargo metadata --no-deps` prints. A dev-dependency reaches the package
/// that has it and no further: its dependents do not build its tests.
fn dependents(metadata: &Value, changed: &[String]) -> Vec<String> {
    let packages = metadata["packages"].as_array().map_or(&[][..], Vec::as_slice);
    let depends_on = |package: &Value, names: &[String], dev: bool| {
        package["dependencies"].as_array().into_iter().flatten().any(|d| {
            (dev || d["kind"] != "dev") && d["name"].as_str().is_some_and(|n| names.iter().any(|m| m == n))
        })
    };
    let name = |package: &Value| package["name"].as_str().map(str::to_string);
    // What the changed packages are built into, however far up.
    let mut built = changed.to_vec();
    loop {
        let next: Vec<String> = packages
            .iter()
            .filter(|p| depends_on(p, &built, false))
            .filter_map(name)
            .filter(|n| !built.contains(n))
            .collect();
        if next.is_empty() {
            break;
        }
        built.extend(next);
    }
    let mut found: Vec<String> = packages
        .iter()
        .filter(|p| name(p).is_some_and(|n| built.contains(&n)) || depends_on(p, &built, true))
        .filter_map(name)
        .filter(|n| !changed.contains(n))
        .collect();
    found.sort();
    found
}

/// The lines of the test output that name a failed test, from before the last `shown` lines.
fn failures_above_the_tail(output: &str, shown: usize) -> Vec<&str> {
    let lines: Vec<&str> = output.lines().collect();
    lines[..lines.len().saturating_sub(shown)]
        .iter()
        .filter(|line| line.starts_with("test ") && line.ends_with("FAILED"))
        .copied()
        .collect()
}

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).current_dir(root).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Whether HEAD is the merge-base with `base`: nothing is committed on this branch, so only
/// uncommitted files can show a change.
fn head_is_base(root: &Path, base: &str) -> bool {
    let (mb, head) = (
        git(root, &["merge-base", base, "HEAD"]),
        git(root, &["rev-parse", "HEAD"]),
    );
    mb.is_some() && mb == head
}

/// Files changed since the merge-base with `base`, uncommitted and new ones included; `None`
/// without a merge-base.
fn changed_files(root: &Path, base: &str) -> Option<Vec<String>> {
    let merge_base = git(root, &["merge-base", base, "HEAD"])?;
    let diff = git(root, &["diff", "--name-only", merge_base.trim()])?;
    let new = git(root, &["ls-files", "--others", "--exclude-standard"])?;
    Some(diff.lines().chain(new.lines()).map(str::to_string).collect())
}

struct Step {
    name: String,
    passed: bool,
    skipped: bool,
    took: Duration,
    output: String,
}

fn step(root: &Path, name: &str, args: &[&str]) -> Step {
    eprintln!("==> {name}");
    let started = Instant::now();
    // One pipe for both streams, so the tail of a failure keeps a test's assertion and the
    // summary line in the order they were printed.
    let (passed, output) = match merged(root, args) {
        Ok(result) => result,
        Err(e) => (false, format!("could not run cargo: {e}")),
    };
    Step {
        name: name.to_string(),
        passed,
        skipped: false,
        took: started.elapsed(),
        output,
    }
}

fn merged(root: &Path, args: &[&str]) -> std::io::Result<(bool, String)> {
    let (mut reader, writer) = std::io::pipe()?;
    let mut child = Command::new(env!("CARGO"))
        .args(args)
        .current_dir(root)
        .stdin(std::process::Stdio::null())
        .stdout(writer.try_clone()?)
        .stderr(writer)
        .spawn()?;
    // The temporary `Command` held the last write ends and is gone, so this ends when cargo does.
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut reader, &mut bytes)?;
    let ok = child.wait()?.success();
    Ok((ok, String::from_utf8_lossy(&bytes).into_owned()))
}

fn skipped(name: &str) -> Step {
    Step {
        name: name.to_string(),
        passed: true,
        skipped: true,
        took: Duration::ZERO,
        output: String::new(),
    }
}

/// Why a run that skipped clippy and the tests is not a pass.
fn nothing_checked(base: &str) -> String {
    format!(
        "HEAD is the merge-base with {base} and no package has uncommitted changes, so clippy and the tests did not run; pass --base <ref> or --all"
    )
}

pub fn run(root: &Path, args: &[String]) -> Result<()> {
    let mut base = "main".to_string();
    let mut all = false;
    let mut explicit = false;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--all" => all = true,
            "--base" => {
                base = args.next().context("--base needs a ref")?.clone();
                explicit = true;
            }
            other => bail!("unknown flag `{other}`; usage: cargo xtask check [--base <ref>] [--all]"),
        }
    }
    let packages: Option<Vec<String>> = if all {
        None
    } else {
        changed_files(root, &base)
            .and_then(|files| changed_dirs(&files))
            .map(|dirs| dirs.iter().filter_map(|d| package_name(root, d)).collect())
    };
    let scope: Vec<&str> = match &packages {
        Some(names) => names.iter().flat_map(|n| ["-p", n.as_str()]).collect(),
        None => vec!["--workspace"],
    };
    let mut unchecked = false;
    let mut steps = vec![step(root, "fmt", &["fmt", "--all", "--", "--check"])];
    if packages.as_ref().is_some_and(Vec::is_empty) {
        if !all && head_is_base(root, &base) {
            println!("{}", nothing_checked(&base));
            unchecked = !explicit;
        } else {
            println!("no package changed since {base}; skipping clippy and tests");
        }
        steps.push(skipped("clippy"));
        steps.push(skipped("test"));
    } else {
        // The whole workspace: it is cheap once built, and compiles the tests of dependents.
        steps.push(step(
            root,
            "clippy",
            &["clippy", "--workspace", "--all-targets", "--", "-D", "warnings"],
        ));
        let mut test = vec!["test", "--no-fail-fast"];
        test.extend(&scope);
        steps.push(step(root, "test", &test));
    }
    steps.push(step(
        root,
        "check --no-default-features",
        &["check", "--no-default-features", "-p", "azazel-cli"],
    ));
    steps.push(step(
        root,
        "docs-check",
        &["run", "--quiet", "--package", "docs-check"],
    ));

    println!();
    if let Some(changed) = packages.as_ref().filter(|names| !names.is_empty()) {
        match crate::workspace_metadata(root).map(|metadata| dependents(&metadata, changed)) {
            Ok(untested) if untested.is_empty() => {}
            Ok(untested) => println!(
                "not tested, though they depend on what changed: {}",
                untested.join(", ")
            ),
            Err(e) => println!("could not list the packages that depend on what changed: {e:#}"),
        }
    }
    for s in &steps {
        let verdict = match (s.skipped, s.passed) {
            (true, _) => "SKIP",
            (_, true) => "PASS",
            _ => "FAIL",
        };
        println!("{verdict}  {}  ({:.1}s)", s.name, s.took.as_secs_f64());
    }
    for s in steps.iter().filter(|s| !s.passed) {
        let lines: Vec<&str> = s.output.lines().collect();
        let earlier = failures_above_the_tail(&s.output, 60);
        if !earlier.is_empty() {
            println!("\n--- {}: failed tests above the last 60 lines ---", s.name);
            println!("{}", earlier.join("\n"));
        }
        println!("\n--- {}: last {} lines ---", s.name, lines.len().min(60));
        println!("{}", lines[lines.len().saturating_sub(60)..].join("\n"));
    }
    if steps.iter().any(|s| !s.passed) {
        bail!("the check failed");
    }
    if unchecked {
        bail!("{}", nothing_checked(&base));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn files(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn changed_files_map_to_package_directories() {
        let dirs = changed_dirs(&files(&[
            "crates/azazel-core/src/config.rs",
            "crates/azazel-core/tests/it/a.rs",
            "xtask/src/main.rs",
            "xtask/docs-check/src/main.rs",
            "docs/tui.md",
        ]));
        assert_eq!(
            dirs,
            Some(files(&["crates/azazel-core", "xtask", "xtask/docs-check"]))
        );
    }

    #[test]
    fn dependents_follow_build_dependencies_and_stop_after_a_dev_dependency() {
        let dep = |name: &str, kind: Option<&str>| serde_json::json!({ "name": name, "kind": kind });
        let package =
            |name: &str, deps: Vec<Value>| serde_json::json!({ "name": name, "dependencies": deps });
        let metadata = serde_json::json!({ "packages": [
            package("base", vec![]),
            package("mid", vec![dep("base", None)]),
            package("top", vec![dep("mid", Some("build"))]),
            package("tester", vec![dep("mid", Some("dev"))]),
            package("above-tester", vec![dep("tester", None)]),
            package("other", vec![dep("serde", None)]),
        ] });
        assert_eq!(
            dependents(&metadata, &files(&["base"])),
            files(&["mid", "tester", "top"])
        );
        assert_eq!(dependents(&metadata, &files(&["top"])), files(&[]));
    }

    #[test]
    fn failed_tests_that_the_tail_cuts_off_are_listed() {
        let output = "test a::early ... FAILED\ntest a::fine ... ok\nnoise\ntest b::late ... FAILED\n";
        assert_eq!(failures_above_the_tail(output, 1), ["test a::early ... FAILED"]);
        assert!(failures_above_the_tail(output, 60).is_empty());
    }

    #[test]
    fn the_unchecked_message_says_what_to_pass() {
        let message = nothing_checked("main");
        assert!(
            message.contains("--base <ref>") && message.contains("--all"),
            "{message}"
        );
    }

    #[test]
    fn a_root_manifest_change_means_the_whole_workspace() {
        assert_eq!(changed_dirs(&files(&["crates/a/src/lib.rs", "Cargo.lock"])), None);
        assert_eq!(changed_dirs(&files(&["Cargo.toml"])), None);
    }

    #[test]
    fn fixtures_map_to_their_package_and_shared_files_to_the_workspace() {
        assert_eq!(
            changed_dirs(&files(&["tests/fixtures/fake-gh/src/main.rs"])),
            Some(files(&["tests/fixtures/fake-gh"]))
        );
        assert_eq!(changed_dirs(&files(&["skills/lean/SKILL.md"])), None);
        assert_eq!(changed_dirs(&files(&["tests/fixtures/scripts/a.json"])), None);
        assert_eq!(changed_dirs(&files(&[".cargo/config.toml"])), None);
    }

    #[test]
    fn the_package_name_comes_from_the_manifest() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("crates/x")).unwrap();
        std::fs::write(
            dir.path().join("crates/x/Cargo.toml"),
            "[package]\nname = \"azazel-x\"\nversion.workspace = true\n",
        )
        .unwrap();
        assert_eq!(package_name(dir.path(), "crates/x"), Some("azazel-x".into()));
        assert_eq!(package_name(dir.path(), "crates/gone"), None);
    }
}
