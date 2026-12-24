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
use azazel_core::ui::{SecretField, SecretForm, Ui, UiError, secret_value_problem};
use azazel_core::{FileTracker, paths};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::dotenv;
use crate::util::{parse_input, resolve_path, shown_path, write_atomic_private};

const MAX_SECRETS: usize = 10;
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
}

fn check_input(input: &Input) -> Result<(), String> {
    if input.path.trim().is_empty() || input.path.contains("://") {
        return Err("`path` must be a file path".to_string());
    }
    if input.purpose.trim().is_empty() {
        return Err("`purpose` must say what the values are for".to_string());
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
        if input.secrets[..at].iter().any(|other| other.name == wanted.name) {
            return Err(format!("`{}` is asked for twice", wanted.name));
        }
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
    let permissions = std::fs::metadata(path).ok().map(|meta| meta.permissions());
    write_atomic_private(path, text.as_bytes())?;
    if let Some(permissions) = permissions {
        std::fs::set_permissions(path, permissions)?;
    }
    Ok(())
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
         yourself after a cancel."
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
                            "description": {"type": "string", "description": "What it is and where to get it"}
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
    let real = paths::canonical(&written);
    let shown = shown_path(ctx, &real);
    let failed = |why: String| format!("{shown}: {why}");
    let names: Vec<&str> = input.secrets.iter().map(|wanted| wanted.name.as_str()).collect();
    let permissions = ctx.services.get::<PermissionState>();
    if permissions
        .as_ref()
        .is_some_and(|permissions| permissions.is_isolated(&ctx.agent_id))
    {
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
    let warnings = warnings(&real).await;
    let form = SecretForm {
        purpose: input.purpose.trim().to_string(),
        path: real.clone(),
        fields: input
            .secrets
            .iter()
            .map(|wanted| SecretField {
                name: wanted.name.clone(),
                description: wanted.description.clone(),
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
    // Read again: the file may have changed while the form was open.
    let old = read(&real).map_err(failed)?.unwrap_or_default();
    let (new, changes, quoted) = dotenv::set(&old, &pairs).map_err(failed)?;
    if let Some(redactor) = ctx.services.get::<OutputRedactor>() {
        // Before the write, and in both forms: as typed and as the file holds it.
        for value in values.iter().chain(&quoted) {
            redactor.hide(value);
        }
    }
    if let Some(permissions) = &permissions {
        permissions.holds_credentials(&real);
    }
    // Also when nothing changes: the file holds what was typed either way.
    if let Some(checkpoints) = ctx.services.get::<Checkpoints>() {
        checkpoints
            .withhold(&real)
            .await
            .map_err(|why| failed(format!("cannot keep it out of checkpoints: {why}")))?;
    }
    if new != old {
        write(&real, &new).map_err(|e| failed(e.to_string()))?;
    }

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
    for warning in &warnings {
        text.push_str(&format!("\nWarning: {warning}."));
    }
    Ok(ToolOutput::text(text).with_details(json!({
        "path": shown,
        "added": changes.added,
        "updated": changes.updated,
        "unchanged": changes.unchanged,
        "warnings": warnings,
    })))
}
