//! `request_secret`: the user types credentials into a form and they go into a dotenv file,
//! never to the model. Nothing here logs a value or puts one into a result.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use azazel_agent::{Access, OutputRedactor, Tool, ToolCtx, ToolOutput};
use azazel_core::checkpoint::Checkpoints;
use azazel_core::permissions::{PermissionState, SECRET_FORM_TOOL};
use azazel_core::ui::{SecretField, SecretForm, Ui, UiError, is_hidden_char, secret_value_problem};
use azazel_core::{FileTracker, paths};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::dotenv;
use crate::util::{parse_input, resolve_path, shown_path, write_atomic_private};

const MAX_SECRETS: usize = 10;
const MAX_PURPOSE_CHARS: usize = 200;
const MAX_DESCRIPTION_CHARS: usize = 500;
const MAX_PATH_CHARS: usize = 1024;
/// Variables that change what a program runs or loads. The value would be the user's, but the
/// model writes the text that says what to type.
const RUNS_CODE: [&str; 33] = [
    "PATH",
    "PATHEXT",
    "COMSPEC",
    "SHELL",
    "SHELLOPTS",
    "BASHOPTS",
    "IFS",
    "ENV",
    "BASH_ENV",
    "ZDOTDIR",
    "PROMPT_COMMAND",
    "LD_PRELOAD",
    "LD_LIBRARY_PATH",
    "LD_AUDIT",
    "NODE_OPTIONS",
    "NODE_PATH",
    "PYTHONSTARTUP",
    "PYTHONPATH",
    "PYTHONHOME",
    "PERL5OPT",
    "PERL5LIB",
    "RUBYOPT",
    "RUBYLIB",
    "JAVA_TOOL_OPTIONS",
    "_JAVA_OPTIONS",
    "GIT_SSH",
    "GIT_SSH_COMMAND",
    "GIT_ASKPASS",
    "SSH_ASKPASS",
    "GIT_EXTERNAL_DIFF",
    "GIT_EXEC_PATH",
    "GIT_PAGER",
    "PAGER",
];

fn runs_code(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    RUNS_CODE.contains(&name.as_str()) || name.starts_with("DYLD_") || name.starts_with("GIT_CONFIG")
}

/// Whether `text` could draw a line or a direction of its own in the form.
fn disguised(text: &str) -> bool {
    text.chars().any(is_hidden_char)
}

fn yes() -> bool {
    true
}
/// A dotenv file larger than this is not one.
const MAX_FILE_BYTES: u64 = 1 << 20;

const CANCELLED: &str = "The user cancelled the form: nothing was written. Do not open it again unless \
                         they ask; go on without these values.";
const NOBODY: &str = "nobody is here to fill in a form; run azazel interactively or attach a client, or \
                      ask the user to add the values to the file themselves";

pub struct RequestSecretTool;

#[derive(Deserialize)]
struct Input {
    path: String,
    purpose: String,
    secrets: Vec<Wanted>,
}

#[derive(Deserialize)]
struct Wanted {
    name: String,
    description: Option<String>,
    #[serde(default = "yes")]
    redact: bool,
}

fn check_input(input: &Input) -> Result<(), String> {
    if input.path.trim().is_empty() || input.path.contains("://") {
        return Err("`path` must be a file path".to_string());
    }
    check_path(input.path.trim())?;
    if input.purpose.trim().is_empty() {
        return Err("`purpose` must say what the values are for".to_string());
    }
    if input.purpose.chars().count() > MAX_PURPOSE_CHARS {
        return Err(format!("`purpose` takes at most {MAX_PURPOSE_CHARS} characters"));
    }
    let descriptions = input
        .secrets
        .iter()
        .filter_map(|wanted| wanted.description.as_deref());
    if disguised(&input.path) || disguised(&input.purpose) || descriptions.clone().any(disguised) {
        return Err(
            "`path`, `purpose` and `description` must each be one line, without control or \
             invisible characters"
                .to_string(),
        );
    }
    if descriptions
        .into_iter()
        .any(|text| text.chars().count() > MAX_DESCRIPTION_CHARS)
    {
        return Err(format!(
            "a `description` takes at most {MAX_DESCRIPTION_CHARS} characters"
        ));
    }
    if !(1..=MAX_SECRETS).contains(&input.secrets.len()) {
        return Err(format!("`secrets` takes 1 to {MAX_SECRETS} entries"));
    }
    for (at, wanted) in input.secrets.iter().enumerate() {
        if !dotenv::is_name(&wanted.name) {
            // Not quoted: what is not a name may be a value put in the wrong place.
            return Err(format!(
                "the name of secret {} must match [A-Za-z_][A-Za-z0-9_]*",
                at + 1
            ));
        }
        if runs_code(&wanted.name) {
            return Err(format!(
                "`{}` changes what programs run or load and is not set through this form",
                wanted.name
            ));
        }
        if input.secrets[..at].iter().any(|other| other.name == wanted.name) {
            return Err(format!("`{}` is asked for twice", wanted.name));
        }
    }
    Ok(())
}

/// Refuses the spellings that name another file than they seem to.
fn check_path(path: &str) -> Result<(), String> {
    if path.chars().count() > MAX_PATH_CHARS {
        return Err(format!("`path` takes at most {MAX_PATH_CHARS} characters"));
    }
    // It marks a file of a connected PC in permission rules.
    if path
        .get(..3)
        .is_some_and(|start| start.eq_ignore_ascii_case("pc:"))
    {
        return Err("`path` cannot start with `pc:`".to_string());
    }
    let parts: Vec<&str> = path.split(['/', '\\']).filter(|part| !part.is_empty()).collect();
    // Only a drive at the very start takes a `:`.
    let drive = |at: usize, part: &str| {
        at == 0 && path.starts_with(part) && matches!(part.as_bytes(), [c, b':'] if c.is_ascii_alphabetic())
    };
    // Windows drops a trailing dot or space, and `name:x` is a stream of `name`, a folder's too.
    if parts.iter().enumerate().any(|(at, part)| {
        !matches!(*part, "." | "..") && part.ends_with(['.', ' ']) || part.contains(':') && !drive(at, part)
    }) {
        return Err(
            "no part of `path` may end in a dot or a space, or take a `:` other than a drive's".to_string(),
        );
    }
    Ok(())
}

/// The file at `path`, or nothing when there is none.
fn read(path: &Path) -> Result<Option<String>, String> {
    // A link that leads nowhere would be replaced by the file, not followed.
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    if meta.is_dir() {
        return Err("it is a directory".to_string());
    }
    if !meta.is_file() {
        return Err("it is not a regular file, or a link that leads nowhere".to_string());
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err("it is larger than 1 MiB".to_string());
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| "it is not UTF-8 text".to_string())
}

/// Writes the file, readable by its owner only when it is new, with its mode kept otherwise.
fn write(path: &Path, text: &str) -> io::Result<()> {
    write_keeping(path, text, |path, mode| std::fs::set_permissions(path, mode))
}

/// [`write`] with `restore` putting the old mode back. An error means the file was not written:
/// once the values are in it, a mode that cannot be set leaves it readable by its owner only.
fn write_keeping(
    path: &Path,
    text: &str,
    restore: impl FnOnce(&Path, std::fs::Permissions) -> io::Result<()>,
) -> io::Result<()> {
    let permissions = std::fs::metadata(path).ok().map(|meta| meta.permissions());
    write_atomic_private(path, text.as_bytes())?;
    if let Some(permissions) = permissions
        && let Err(e) = restore(path, permissions)
    {
        tracing::warn!(
            "{}: written, but its mode could not be restored: {e}",
            path.display()
        );
    }
    Ok(())
}

/// Makes this session treat the files earlier forms wrote to as they were treated then:
/// secret files, their form values hidden. `files` holds paths and names; the values are read
/// from the files and kept in memory only.
pub fn remember(files: &[(PathBuf, Vec<String>)], permissions: &PermissionState, redactor: &OutputRedactor) {
    for (path, names) in files {
        // Before anything resolves it: that alone talks to a share's server.
        if permissions.is_outside_share(path) {
            continue;
        }
        permissions.holds_credentials(path);
        let Ok(Some(text)) = read(path) else {
            continue;
        };
        for (name, value, written) in dotenv::values(&text) {
            if names.contains(&name) {
                redactor.hide(&value);
                redactor.hide(&written);
            }
        }
    }
}

/// Whether other accounts on this machine can read `path`.
#[cfg(unix)]
fn others_can_read(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|meta| meta.permissions().mode() & 0o044 != 0)
}

#[cfg(not(unix))]
fn others_can_read(_: &Path) -> bool {
    false
}

/// Whether git in `dir` exits successfully; `None` when it could not say.
async fn git(dir: &Path, args: &[&str]) -> Option<bool> {
    let mut command = tokio::process::Command::new("git");
    command
        .current_dir(dir)
        .args(["-c", "core.fsmonitor=false"])
        .args(args)
        .envs(azazel_core::process::no_prompts_env())
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let status = tokio::time::timeout(Duration::from_secs(10), command.status())
        .await
        .ok()?
        .ok()?;
    match status.code() {
        Some(0) => Some(true),
        Some(1) => Some(false),
        _ => None,
    }
}

/// What the user should know about `path` before putting credentials into it.
async fn warnings(path: &Path) -> Vec<String> {
    let (Some(dir), Some(file)) = (path.ancestors().skip(1).find(|dir| dir.is_dir()), path.to_str()) else {
        return Vec::new();
    };
    // Outside a repository git exits with neither 0 nor 1.
    if git(dir, &["rev-parse", "--is-inside-work-tree"]).await != Some(true) {
        return Vec::new();
    }
    if git(
        dir,
        &["--literal-pathspecs", "ls-files", "--error-unmatch", "--", file],
    )
    .await
        == Some(true)
    {
        return vec!["git tracks this file: the next commit would include the values".to_string()];
    }
    match git(dir, &["check-ignore", "--quiet", "--", file]).await {
        Some(false) => vec!["git does not ignore this file: it could be committed by accident".to_string()],
        _ => Vec::new(),
    }
}

/// What stays the same between the form and the write: `written` still leads to `real`.
fn still_leads(written: &Path, real: &Path) -> Result<(), String> {
    if paths::canonical(written) == real {
        Ok(())
    } else {
        Err("the path leads to another file than the form showed".to_string())
    }
}

#[async_trait]
impl Tool for RequestSecretTool {
    fn name(&self) -> &str {
        SECRET_FORM_TOOL
    }

    fn description(&self) -> &str {
        "Ask the user for credentials (API keys, tokens, passwords) in a form that writes them into a \
         dotenv file. Use this instead of asking the user to paste a secret in the chat. The values \
         never reach you: the result only says which names were added, updated or unchanged, or that \
         the user cancelled. Never read the file back to check them, and do not open the form again by \
         yourself after a cancel. A value of 8 characters or more is hidden from you wherever it shows \
         up later; set `redact` to false only for one that is not secret, such as a host name or a URL."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "The dotenv file, relative to the working directory"},
                "purpose": {"type": "string", "description": "What the values are for, in a few words"},
                "secrets": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": MAX_SECRETS,
                    "items": {
                        "type": "object",
                        "properties": {
                            "name": {"type": "string", "pattern": "^[A-Za-z_][A-Za-z0-9_]*$"},
                            "description": {"type": "string", "description": "What it is and where to get it"},
                            "redact": {"type": "boolean", "description": "Default true. False for a value that is not secret: you may then see it, and the form says so"}
                        },
                        "required": ["name"]
                    }
                }
            },
            "required": ["path", "purpose", "secrets"]
        })
    }

    fn access(&self, _: &Value) -> Access {
        Access::Write
    }

    fn subjects(&self, input: &Value) -> Vec<String> {
        input["path"].as_str().map(str::to_string).into_iter().collect()
    }

    fn concurrency_safe(&self, _: &Value) -> bool {
        false
    }

    async fn call(&self, input: Value, ctx: &ToolCtx) -> ToolOutput {
        let input: Input = match parse_input(input) {
            Ok(input) => input,
            Err(error) => return error,
        };
        match run(input, ctx).await {
            Ok(output) => output,
            Err(why) => ToolOutput::error(why),
        }
    }
}

async fn run(input: Input, ctx: &ToolCtx) -> Result<ToolOutput, String> {
    check_input(&input)?;
    let written: PathBuf = resolve_path(&ctx.cwd, &input.path);
    // Without it nothing would hold the file to the rules.
    let permissions = ctx
        .services
        .get::<PermissionState>()
        .ok_or("the permission rules are not available; nothing was written")?;
    // Before anything looks at it: that alone talks to the share's server.
    if permissions.is_outside_share(&written) {
        return Err("credentials are not written to a network share outside the project".to_string());
    }
    let real = paths::canonical(&written);
    if disguised(&real.to_string_lossy()) {
        return Err("the file's real path holds control or invisible characters".to_string());
    }
    let shown = shown_path(ctx, &real);
    let failed = |why: String| format!("{shown}: {why}");
    let refusal = || permissions.secret_target_refusal(&ctx.agent, &written, &real);
    refusal().map_err(failed)?;
    let names: Vec<&str> = input.secrets.iter().map(|wanted| wanted.name.as_str()).collect();
    if permissions.is_isolated(&ctx.agent_id) {
        // Its file would end up in the saved patch, or be deleted with the worktree.
        return Err(
            "an agent in a worktree of its own cannot ask for credentials; ask the lead to".to_string(),
        );
    }
    // Before the form: nobody should type credentials into one that cannot be saved.
    if let Some(text) = read(&real).map_err(failed)? {
        dotenv::check(&text, &names).map_err(failed)?;
    }
    let ui = ctx.services.get::<Ui>().filter(|ui| ui.0.present());
    let ui = ui.ok_or(NOBODY)?;
    let mut warnings = warnings(&real).await;
    if !permissions.in_working_dirs(&real) {
        warnings.insert(0, "this file is outside the project".to_string());
    }
    if others_can_read(&real) {
        warnings.push("other accounts on this machine can read this file".to_string());
    }
    let form = SecretForm {
        purpose: input.purpose.trim().to_string(),
        path: real.clone(),
        fields: input
            .secrets
            .iter()
            .map(|wanted| SecretField {
                name: wanted.name.clone(),
                description: wanted.description.clone(),
                redact: wanted.redact,
            })
            .collect(),
        warnings: warnings.clone(),
    };
    let answer = tokio::select! {
        _ = ctx.cancel.cancelled() => return Err("aborted by user".to_string()),
        answer = ui.0.secret_form(&form) => answer,
    };
    let values = match answer {
        Ok(values) => values,
        Err(UiError::NoUser) => return Err(NOBODY.to_string()),
        Err(UiError::Cancelled) => {
            return Ok(ToolOutput::text(CANCELLED).with_details(json!({"path": shown, "cancelled": true})));
        }
    };
    if values.len() != names.len() {
        return Err("the answer did not hold one value for each name; nothing was written".to_string());
    }
    for (name, value) in names.iter().zip(&values) {
        if let Some(problem) = secret_value_problem(value) {
            return Err(format!("the value of `{name}` {problem}; nothing was written"));
        }
    }
    let pairs: Vec<(&str, &str)> = names
        .iter()
        .copied()
        .zip(values.iter().map(String::as_str))
        .collect();

    let tracker = ctx.services.get::<FileTracker>();
    let _held = match &tracker {
        Some(tracker) => Some(tracker.lock(&real).await),
        None => None,
    };
    still_leads(&written, &real).map_err(failed)?;
    // Asked again: rules may have been added while the form was open.
    refusal().map_err(failed)?;
    // Read again: the file may have changed while the form was open.
    let old = read(&real).map_err(failed)?.unwrap_or_default();
    let (new, changes) = dotenv::set(&old, &pairs).map_err(failed)?;
    let (mut hidden, mut short, mut open) = (Vec::new(), Vec::new(), Vec::new());
    let redactor = ctx.services.get::<OutputRedactor>();
    for (wanted, value) in input.secrets.iter().zip(&values) {
        if !wanted.redact {
            open.push(wanted.name.clone());
        } else if value.chars().count() < OutputRedactor::MIN_KNOWN {
            short.push(wanted.name.clone());
        } else if let Some(redactor) = &redactor {
            // Before the write, and in both forms: as typed and as the file holds it.
            redactor.hide(value);
            if let Some(written) = dotenv::quoted(value) {
                redactor.hide(written.trim_matches(['"', '\'']));
            }
            hidden.push(wanted.name.clone());
        }
    }
    permissions.holds_credentials(&real);
    let save = || match new != old {
        true => write(&real, &new).map_err(|e| e.to_string()),
        false => Ok(()),
    };
    match ctx.services.get::<Checkpoints>() {
        // Also when nothing changes: the file holds what was typed either way.
        Some(checkpoints) => checkpoints.withhold(&real, &hidden, save).await,
        None => save(),
    }
    .map_err(failed)?;

    let mut text = format!("Credentials are in {shown}.");
    for (label, names) in [
        ("added", &changes.added),
        ("updated", &changes.updated),
        ("unchanged", &changes.unchanged),
    ] {
        if !names.is_empty() {
            text.push_str(&format!("\n{label}: {}", names.join(", ")));
        }
    }
    for (label, names) in [
        ("hidden from later results", &hidden),
        ("under 8 characters, so not hidden: do not print the file", &short),
        ("marked as not secret, so not hidden", &open),
    ] {
        if !names.is_empty() {
            text.push_str(&format!("\n{label}: {}", names.join(", ")));
        }
    }
    for warning in &warnings {
        text.push_str(&format!("\nWarning: {warning}."));
    }
    if !(changes.added.is_empty() && changes.updated.is_empty()) {
        // Said of every write, so that it tells nothing about a value.
        text.push_str(
            "\nNote: a value with symbols is quoted. Loaders that expand `$name` inside quotes \
             (Vite, Next.js) or keep the quotes (`docker run --env-file`) may read it differently.",
        );
    }
    Ok(ToolOutput::text(text).with_details(json!({
        "path": shown,
        "added": changes.added,
        "updated": changes.updated,
        "unchanged": changes.unchanged,
        "warnings": warnings,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(path: &str, purpose: &str, name: &str, description: &str) -> Result<(), String> {
        check_input(&Input {
            path: path.to_string(),
            purpose: purpose.to_string(),
            secrets: vec![Wanted {
                name: name.to_string(),
                description: Some(description.to_string()),
                redact: true,
            }],
        })
    }

    #[test]
    fn what_could_pass_for_part_of_the_form_is_refused() {
        input(".env", "Call the API", "API_KEY", "From the dashboard").unwrap();
        for bad in [
            "a\nWritten to /safe",
            "a\u{202e}b",
            "a\u{200b}b",
            "a\u{1b}[2J",
            "a\u{2028}b",
            "a\u{34f}b",
        ] {
            assert!(input(bad, "p", "K", "d").is_err(), "{bad:?}");
            assert!(input(".env", bad, "K", "d").is_err(), "{bad:?}");
            assert!(input(".env", "p", "K", bad).is_err(), "{bad:?}");
        }
        assert!(input(".env", &"p".repeat(201), "K", "d").is_err());
        for name in [
            "PATH",
            "path",
            "Ld_Preload",
            "DYLD_INSERT_LIBRARIES",
            "NODE_OPTIONS",
            "git_ssh_command",
        ] {
            assert!(input(".env", "p", name, "d").is_err(), "{name}");
        }
        input(".env", "p", "DATABASE_PATH", "d").unwrap();
        for path in [
            "pc:../vars.env",
            "PC:vars.env",
            ".azazel/config.local.toml.",
            "vars.env.",
            "folder./vars.env",
            "folder /vars.env",
            "vars.env:stream",
            "secrets::$INDEX_ALLOCATION/a.env",
            r".azazel\skills::$INDEX_ALLOCATION\x\.env",
            "c:vars.env",
            "sub/C:/vars.env",
        ] {
            assert!(input(path, "p", "K", "d").is_err(), "{path}");
        }
        assert!(input(&"a/".repeat(600), "p", "K", "d").is_err());
        for path in [
            "./vars.env",
            "../vars.env",
            "sub dir/vars.env",
            r"C:\work\vars.env",
        ] {
            input(path, "p", "K", "d").unwrap();
        }
    }

    #[test]
    fn a_mode_that_cannot_be_restored_does_not_report_the_file_as_unwritten() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("vars.env");
        std::fs::write(&file, "A=1\n").unwrap();
        write_keeping(&file, "A=2\n", |_, _| Err(io::Error::other("no chmod here"))).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "A=2\n");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_that_leads_nowhere_is_refused_and_an_open_file_is_noticed() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join(".env");
        std::os::unix::fs::symlink(dir.path().join("gone"), &link).unwrap();
        assert!(read(&link).is_err());
        let file = dir.path().join("open.env");
        std::fs::write(&file, "A=1\n").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(others_can_read(&file));
        write(&file, "A=2\n").unwrap();
        assert!(others_can_read(&file), "the mode is kept");
        write(&dir.path().join("new.env"), "A=1\n").unwrap();
        assert!(!others_can_read(&dir.path().join("new.env")));
    }
}

#[cfg(test)]
mod target_tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use async_trait::async_trait;
    use azazel_agent::{AgentInfo, Services, UpdateSink};
    use azazel_core::Paths;
    use azazel_core::config::{Config, LoadOptions};
    use azazel_core::ext::Level;
    use azazel_core::permissions::RuleKind;
    use azazel_core::ui::{ApprovalDecision, ApprovalRequest, Question, UiBridge};
    use tokio_util::sync::CancellationToken;

    use super::*;

    /// Answers every form, after adding `deny` to the session's rules when there is one.
    struct Answers {
        permissions: Arc<PermissionState>,
        deny: Option<&'static str>,
        asked: Arc<AtomicBool>,
    }

    #[async_trait]
    impl UiBridge for Answers {
        async fn ask(&self, _: &Question) -> Result<Vec<String>, UiError> {
            Err(UiError::NoUser)
        }
        async fn confirm(&self, _: &str) -> Result<bool, UiError> {
            Err(UiError::NoUser)
        }
        async fn select(&self, _: &str, _: &[String]) -> Result<usize, UiError> {
            Err(UiError::NoUser)
        }
        async fn input(&self, _: &str) -> Result<String, UiError> {
            Err(UiError::NoUser)
        }
        fn notify(&self, _: Level, _: &str) {}
        async fn approval(&self, _: ApprovalRequest) -> Option<ApprovalDecision> {
            None
        }
        async fn secret_form(&self, _: &SecretForm) -> Result<Vec<String>, UiError> {
            self.asked.store(true, Ordering::Relaxed);
            if let Some(rule) = self.deny
                && let Ok(rule) = rule.parse()
            {
                self.permissions.add_session_rule(rule, RuleKind::Deny);
            }
            Ok(vec!["fake-typed-value".to_string()])
        }
    }

    #[tokio::test]
    async fn the_tool_itself_holds_its_target_to_the_rules_before_the_form_and_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir_all(project.join(".azazel")).unwrap();
        let home = dir.path().join("home");
        let paths = Paths::discover(&project, Some(&home.to_string_lossy()));
        std::fs::write(
            paths.project_config(),
            "[permissions]\ndeny = [\"write(kept.env)\"]\n",
        )
        .unwrap();
        let options = LoadOptions {
            trusted: true,
            ..LoadOptions::default()
        };
        let loaded = Config::load(&paths, &options).unwrap();
        // No gate runs here: what refuses is the tool.
        for (path, added, why) in [
            ("kept.env", None, "denied by rule"),
            ("late.env", Some("write(late.env)"), "denied by rule"),
            (".git/vars.env", None, "protected path"),
        ] {
            let permissions = Arc::new(PermissionState::new(&paths, &loaded).unwrap());
            let services = Arc::new(Services::new());
            services.insert(permissions.clone());
            let asked = Arc::new(AtomicBool::new(false));
            services.insert(Arc::new(Ui(Arc::new(Answers {
                permissions,
                deny: added,
                asked: asked.clone(),
            }))));
            let agent = AgentInfo {
                id: "lead".into(),
                def: "lead".into(),
                parent: None,
                depth: 0,
                session_id: "s".into(),
            };
            let ctx = ToolCtx {
                agent_id: agent.id.clone(),
                session_id: agent.session_id.clone(),
                agent,
                call_id: "c1".into(),
                cwd: project.clone(),
                cancel: CancellationToken::new(),
                update: UpdateSink::new(|_| {}),
                services,
            };
            let input = json!({"path": path, "purpose": "p", "secrets": [{"name": "K"}]});
            let output = RequestSecretTool.call(input, &ctx).await;
            let said = format!("{output:?}");
            assert!(output.is_error && said.contains(why), "{path}: {said}");
            // What is refused from the start never shows a form.
            assert_eq!(asked.load(Ordering::Relaxed), added.is_some(), "{path}");
            assert!(!project.join(path).exists(), "{path}");
        }
    }
}
