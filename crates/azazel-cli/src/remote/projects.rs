//! The folders of the server's workspaces as projects, and the git panel's operations in them.
//! A project id is a hash of the folder's real path; the page never names a path, and every path
//! it sends is resolved by `rpc::gitview`, which keeps it inside the project.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use azazel_core::checkpoint::Checkpoints;
use azazel_remote::StartError;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::start::Rules;
use crate::git;
use crate::rpc::gitview;

const GIT_TIMEOUT: Duration = Duration::from_secs(120);
/// The longest an operation that changes the repository may take, as for a session's: a hook can
/// be slow, and killing git mid-write leaves `index.lock` behind.
const GIT_WRITE_TIMEOUT: Duration = Duration::from_secs(600);
/// How long the model may take to draft a commit message.
const DRAFT_LIMIT: Duration = Duration::from_secs(45);

/// What the server needs to ask a model on its own: the settings it was started with.
pub(crate) struct Models<'a> {
    pub paths: &'a azazel_core::Paths,
    pub load: &'a azazel_core::config::LoadOptions,
}

/// Asks the `smol` role (then `default`) one question and returns its text. The server has no
/// session to borrow a router from, so this builds one from the configuration, never trusting
/// the project's settings.
async fn draft(models: &Models<'_>, question: String) -> Result<String, String> {
    use azazel_ai::providers::http::http_client;
    use azazel_ai::{Catalog, ModelSpec, Provider, RetryPolicy, Router, StreamEvent};
    use futures::StreamExt;

    let mut config = azazel_core::config::Config::load(models.paths, models.load)
        .map_err(|e| format!("the configuration could not be read: {e}"))?
        .config;
    let credentials = Arc::new(crate::app::credentials(models.paths, false).configured(&config.providers));
    let client = http_client();
    let mut providers: Vec<Arc<dyn Provider>> = azazel_ai::providers::presets::resolve(&config.providers)?
        .into_iter()
        .map(|p| {
            let (client, credentials) = (client.clone(), credentials.clone());
            azazel_ai::providers::for_config(p, client, credentials, Vec::new(), Default::default())
        })
        .collect();
    providers.extend(crate::app::mock_provider(&mut config).map_err(|e| e.to_string())?);
    let catalog = Catalog::load(Some(&models.paths.models_cache()), &config.models);
    let router = Router::new(providers, catalog, config.roles.clone(), RetryPolicy::default())
        .with_accounts(credentials);
    let chain = [
        ModelSpec::Role("smol".to_string()),
        ModelSpec::Role("default".to_string()),
    ];
    if router.resolve(&chain).is_empty() {
        return Err("no model is configured for the smol or default role".to_string());
    }
    let request = azazel_ai::Request {
        messages: vec![azazel_ai::Message::user(question)],
        one_off: true,
        origin: Some(azazel_ai::RequestOrigin::purpose("", "commit")),
        ..Default::default()
    };
    let asked = async {
        let (_, mut events) = router
            .stream(&chain, &request, tokio_util::sync::CancellationToken::new())
            .await
            .map_err(|e| e.to_string())?;
        while let Some(event) = events.next().await {
            match event {
                StreamEvent::Done { message } => return Ok(message.text()),
                StreamEvent::Error { error, .. } => return Err(error.to_string()),
                _ => {}
            }
        }
        Err("the reply ended before it was complete".to_string())
    };
    tokio::time::timeout(DRAFT_LIMIT, asked)
        .await
        .unwrap_or_else(|_| Err("the model took too long".to_string()))
}

/// What the projects routes remember: a lock for each project or clone target, so that two requests
/// never run git in one folder together, and the repository list of GitHub for 60 s.
#[derive(Default)]
pub(crate) struct State {
    locks: std::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    repos: std::sync::Mutex<Option<(Instant, Vec<Value>)>>,
}

impl State {
    fn lock(&self, key: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self
            .locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        locks.entry(key.to_string()).or_default().clone()
    }

    /// Forgets the repository list: the account changed.
    pub(crate) fn forget_repos(&self) {
        *self
            .repos
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    pub(crate) async fn repos(&self, query: Option<&str>, home: &Path) -> Result<Vec<Value>, String> {
        let cached = self
            .repos
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .filter(|(at, _)| at.elapsed() < Duration::from_secs(60))
            .map(|(_, rows)| rows.clone());
        let rows = match cached {
            Some(rows) => rows,
            None => {
                let rows = crate::github::list_repos(home, &crate::github::config_dir(home)).await?;
                *self
                    .repos
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) =
                    Some((Instant::now(), rows.clone()));
                rows
            }
        };
        let needle = query.map(str::to_lowercase);
        Ok(rows
            .into_iter()
            .filter(|r| {
                needle.as_ref().is_none_or(|n| {
                    r["full_name"]
                        .as_str()
                        .is_some_and(|f| f.to_lowercase().contains(n))
                })
            })
            .collect())
    }
}

struct Project {
    id: String,
    name: String,
    path: PathBuf,
    git: bool,
    modified: u64,
}

fn id_of(path: &Path) -> String {
    let digest = Sha256::digest(path.to_string_lossy().as_bytes());
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

fn modified(path: &Path) -> u64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

fn dirs(path: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .filter(|p| {
            !p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with('.'))
        })
        .collect()
}

/// The folders one level below a workspace, and the repositories one level below those
/// (`owner/repo`, where a clone goes). A link that leaves the workspace is not listed.
fn list(rules: &Rules) -> Vec<Project> {
    let mut found = Vec::new();
    for root in rules.roots() {
        let mut add = |path: PathBuf, git: bool| {
            let real = azazel_core::paths::canonical(&path);
            if real.starts_with(&root) && real != root {
                let name = path
                    .strip_prefix(&root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                found.push(Project {
                    id: id_of(&real),
                    name,
                    modified: modified(&real),
                    path: real,
                    git,
                });
            }
        };
        for child in dirs(&root) {
            if child.join(".git").exists() {
                add(child, true);
                continue;
            }
            let repos: Vec<PathBuf> = dirs(&child)
                .into_iter()
                .filter(|g| g.join(".git").exists())
                .collect();
            if repos.is_empty() {
                add(child, false);
            }
            for repo in repos {
                add(repo, true);
            }
        }
    }
    found.sort_by(|a, b| b.modified.cmp(&a.modified).then(a.name.cmp(&b.name)));
    found
}

fn row(p: &Project) -> Value {
    json!({ "id": p.id, "name": p.name, "git": p.git, "modified": p.modified })
}

/// A fixed text for the page; what git or `gh` said goes to the log, redacted.
fn failed(what: &str, why: &str) -> StartError {
    let why = git::strip_credentials(why);
    tracing::warn!("{what}: {}", azazel_tui::text::redact(&why));
    let first = azazel_tui::text::redact(why.lines().next().unwrap_or_default()).into_owned();
    let cut = first.floor_char_boundary(300);
    StartError::Invalid(format!("{what} failed: {}", &first[..cut]))
}

pub(crate) async fn projects(rules: &Rules) -> Result<Value, StartError> {
    let rules = rules.clone();
    let rows = tokio::task::spawn_blocking(move || list(&rules).iter().map(row).collect::<Vec<_>>())
        .await
        .map_err(|e| StartError::Failed(e.to_string()))?;
    Ok(json!({ "projects": rows }))
}

fn first_root(rules: &Rules) -> Result<PathBuf, StartError> {
    rules
        .roots()
        .into_iter()
        .next()
        .ok_or_else(|| StartError::Refused("this server has no workspaces folder".to_string()))
}

/// The folder of the project `id`, as the listing has it.
pub(crate) async fn folder_of(rules: &Rules, id: &str) -> Result<PathBuf, StartError> {
    let (listed, wanted) = (rules.clone(), id.to_string());
    tokio::task::spawn_blocking(move || list(&listed).into_iter().find(|p| p.id == wanted))
        .await
        .map_err(|e| StartError::Failed(e.to_string()))?
        .map(|p| p.path)
        .ok_or_else(|| StartError::Invalid("there is no such project".to_string()))
}

/// One directory of a project (at most 1,000 entries) or, with `read`, a text file of at most
/// 1 MiB. Paths are resolved by `rpc::files`, which refuses `..`, absolute paths, links out of the
/// project and the secret files the permission rules name.
pub(crate) async fn files(
    rules: &Rules,
    is_secret: impl Fn(&Path) -> bool + Send + Sync + 'static,
    id: &str,
    path: &str,
    read: bool,
) -> Result<Value, StartError> {
    let root = folder_of(rules, id).await?;
    let path = path.to_string();
    let done = tokio::task::spawn_blocking(move || {
        if read {
            crate::rpc::files::project_read(&root, &path, &is_secret)
        } else {
            crate::rpc::files::project_list(&root, &path, &is_secret)
        }
    })
    .await
    .map_err(|e| StartError::Failed(e.to_string()))?;
    done.map_err(StartError::Invalid)
}

pub(crate) async fn clone(state: &State, rules: &Rules, repo: &str) -> Result<Value, StartError> {
    if !crate::github::valid_repo(repo) {
        return Err(StartError::Invalid("name a repository as owner/repo".to_string()));
    }
    let root = first_root(rules)?;
    let (owner, name) = repo.split_once('/').unwrap_or_default();
    let (owner_dir, into) = (root.join(owner), root.join(owner).join(name));
    let lock = state.lock(&format!("clone:{}", into.display()));
    let _held = lock.lock().await;
    let (check_root, check_owner, check_into) = (root.clone(), owner_dir.clone(), into.clone());
    // The owner folder is ours to make and fill with clones only: not a link, not a repository,
    // no loose files, and inside the workspace once links are resolved.
    let prepared = tokio::task::spawn_blocking(move || -> Result<PathBuf, &'static str> {
        if let Ok(meta) = std::fs::symlink_metadata(&check_owner) {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err("that folder is a link or a file");
            }
            if check_owner.join(".git").exists() {
                return Err("that folder is a repository of its own");
            }
            let loose = std::fs::read_dir(&check_owner)
                .map_err(|_| "that folder cannot be read")?
                .flatten()
                .any(|e| !e.file_type().is_ok_and(|t| t.is_dir()));
            if loose {
                return Err("that folder holds files");
            }
        } else {
            std::fs::create_dir(&check_owner).map_err(|_| "the workspaces folder is not writable")?;
        }
        if !azazel_core::paths::canonical(&check_owner).starts_with(&check_root) {
            return Err("that folder leaves the workspaces");
        }
        if check_into.exists() {
            return Err("that repository is already cloned");
        }
        tempfile::Builder::new()
            .prefix(&format!(
                ".{}.tmp-",
                check_into.file_name().unwrap_or_default().to_string_lossy()
            ))
            .tempdir_in(&check_owner)
            .map(tempfile::TempDir::keep)
            .map_err(|_| "the workspaces folder is not writable")
    })
    .await
    .map_err(|e| StartError::Failed(e.to_string()))?
    .map_err(|why| StartError::Invalid(why.to_string()))?;
    let url = format!("https://github.com/{repo}.git");
    let config = crate::github::config_dir(&rules.home);
    let cloned = git::run_net(
        &owner_dir,
        &["clone", "--", &url, &prepared.to_string_lossy()],
        &config,
    )
    .await;
    let (temp, target) = (prepared, into.clone());
    let renamed = tokio::task::spawn_blocking(move || {
        if cloned.is_ok() && std::fs::rename(&temp, &target).is_ok() {
            return Ok(());
        }
        let _ = std::fs::remove_dir_all(&temp);
        Err(cloned
            .err()
            .unwrap_or_else(|| "could not move the clone into place".to_string()))
    })
    .await
    .map_err(|e| StartError::Failed(e.to_string()))?;
    if let Err(why) = renamed {
        tracing::warn!(
            "clone of {repo}: {}",
            azazel_tui::text::redact(&git::strip_credentials(&why))
        );
        return Err(StartError::Invalid(
            "the repository could not be cloned; check the name and that GitHub is signed in".to_string(),
        ));
    }
    let real = azazel_core::paths::canonical(&into);
    // A clone is not trusted: its first session asks (`confirm_in_request`).
    Ok(json!({ "id": id_of(&real), "name": repo, "git": true, "modified": modified(&real) }))
}

pub(crate) async fn mkdir(rules: &Rules, name: &str) -> Result<Value, StartError> {
    let ok = (1..=100).contains(&name.len())
        && crate::github::plain_name(name)
        && name.trim() == name
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b' '));
    if !ok {
        return Err(StartError::Invalid(
            "a folder name uses letters, digits, spaces, `-`, `_` and `.`, and does not start with a dot"
                .to_string(),
        ));
    }
    let path = first_root(rules)?.join(name);
    let made = path.clone();
    tokio::task::spawn_blocking(move || std::fs::create_dir(made))
        .await
        .map_err(|e| StartError::Failed(e.to_string()))?
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                StartError::Invalid("a folder with that name exists".to_string())
            } else {
                tracing::warn!("mkdir: {e}");
                StartError::Failed("the folder could not be made".to_string())
            }
        })?;
    let real = azazel_core::paths::canonical(&path);
    Ok(json!({ "id": id_of(&real), "name": name, "git": false, "modified": modified(&real) }))
}

/// Files whose names say they hold credentials: never staged or committed from the page.
fn secret(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    name.starts_with(".env")
        || name.starts_with("id_rsa")
        || name.starts_with("id_ed25519")
        || name.ends_with(".pem")
        || name.ends_with(".key")
}

/// [`secret`], and the files a form of this project wrote credentials to, whatever their name.
/// Fails when their list cannot be read.
// shortcut: reads the list of the project at `root` only; upgrade when a folder below it is a
// project of its own that a form wrote in.
fn secret_in(
    root: &Path,
    home: &Path,
) -> Result<impl Fn(&Path) -> bool + Send + Sync + Clone + 'static, String> {
    let paths = azazel_core::Paths::discover(root, Some(&home.to_string_lossy()));
    let config = azazel_core::config::CheckpointsConfig::default();
    let held: HashSet<PathBuf> = Checkpoints::new(&paths, "", &config)
        .credential_files()?
        .into_iter()
        .map(|(file, _)| azazel_core::paths::canonical(&file))
        .collect();
    let held = Arc::new(held);
    Ok(move |path: &Path| secret(path) || held.contains(&azazel_core::paths::canonical(path)))
}

fn text_arg<'a>(args: &'a Value, name: &str, max: usize) -> Result<&'a str, StartError> {
    args[name]
        .as_str()
        .filter(|t| !t.is_empty() && t.len() <= max && !t.contains('\0'))
        .ok_or_else(|| StartError::Invalid(format!("send `{name}`")))
}

fn paths_arg(args: &Value) -> Result<Vec<String>, StartError> {
    args["paths"]
        .as_array()
        .filter(|a| !a.is_empty() && a.len() <= 500)
        .and_then(|a| a.iter().map(|p| p.as_str().map(str::to_string)).collect())
        .ok_or_else(|| StartError::Invalid("send `paths`: a list of 1 to 500 paths".to_string()))
}

fn cut(text: &str, max: usize) -> String {
    let text = azazel_tui::text::redact(&git::strip_credentials(text.trim())).into_owned();
    let at = text.floor_char_boundary(max);
    text[..at].to_string()
}

/// Whether a background session that works in `path` is in the middle of a run.
fn working_in(home: &Path, path: &Path) -> bool {
    crate::running::list_with(home, true)
        .iter()
        .any(|e| e.state == "working" && azazel_core::paths::canonical(&e.cwd).starts_with(path))
}

pub(crate) async fn run_git(
    state: &State,
    rules: &Rules,
    project: &str,
    op: &str,
    args: Value,
    models: &Models<'_>,
) -> Result<Value, StartError> {
    let (listed, wanted) = (rules.clone(), project.to_string());
    let found = tokio::task::spawn_blocking(move || list(&listed).into_iter().find(|p| p.id == wanted))
        .await
        .map_err(|e| StartError::Failed(e.to_string()))?
        .ok_or_else(|| StartError::Invalid("there is no such project".to_string()))?;
    if !found.git {
        return Err(StartError::Invalid(
            "this folder is not a git repository".to_string(),
        ));
    }
    let lock = state.lock(&format!("project:{}", found.id));
    let _held = lock.lock().await;
    if matches!(op, "switch" | "branch" | "pull" | "commit" | "push") {
        let (home, path) = (rules.home.clone(), found.path.clone());
        let busy = tokio::task::spawn_blocking(move || working_in(&home, &path))
            .await
            .map_err(|e| StartError::Failed(e.to_string()))?;
        if busy {
            return Err(StartError::Invalid(
                "a session is working in this project; wait for it to finish".to_string(),
            ));
        }
    }
    let config = crate::github::config_dir(&rules.home);
    let limit = time_limit(op);
    match tokio::time::timeout(limit, git_op(&found.path, op, &args, &config, models)).await {
        Ok(done) => done,
        Err(_) => Err(StartError::Failed(format!(
            "git {op} did not finish in {} s",
            limit.as_secs()
        ))),
    }
}

/// How long `op` may take before its git is killed.
fn time_limit(op: &str) -> Duration {
    match op {
        "stage" | "unstage" | "commit" | "branch" | "switch" | "fetch" | "pull" | "push" => GIT_WRITE_TIMEOUT,
        _ => GIT_TIMEOUT,
    }
}

async fn git_op(
    root: &Path,
    op: &str,
    args: &Value,
    config: &Path,
    models: &Models<'_>,
) -> Result<Value, StartError> {
    let what = format!("git {op}");
    let bad = |why: String| failed(&what, &why);
    let top = || async {
        git::toplevel(root)
            .await
            .ok_or_else(|| StartError::Invalid("this folder is not a git repository".to_string()))
    };
    // Asked for by whatever stages, commits or shows what is in a file.
    let held = || secret_in(root, &models.paths.home).map_err(bad);
    match op {
        "status" => {
            let status = gitview::status(root, held()?).await.map_err(bad)?;
            let mut value = serde_json::to_value(&status).map_err(|e| StartError::Failed(e.to_string()))?;
            value["remote"] = json!(git::remote_url(&top().await?).await);
            Ok(value)
        }
        "diff" => {
            let path = text_arg(args, "path", 1000)?;
            let status = gitview::status(root, held()?).await.map_err(bad)?;
            if !status.files.iter().any(|f| f.path == path) {
                return Err(StartError::Invalid("that file has no changes".to_string()));
            }
            let diff = git::file_against_head(&top().await?, path).await.map_err(bad)?;
            Ok(json!({ "path": path, "diff": diff.map(|d| cut(&d.text, 400_000)) }))
        }
        "stage" | "unstage" => {
            let paths = paths_arg(args)?;
            let done = if op == "stage" {
                gitview::stage(root, &paths, held()?).await
            } else {
                gitview::unstage(root, &paths, secret).await
            };
            Ok(json!({ "paths": done.map_err(bad)?.paths }))
        }
        "commit" => {
            let message = text_arg(args, "message", 100_000)?;
            let amend = args["amend"].as_bool().unwrap_or(false);
            let done = gitview::commit(root, message, amend, held()?)
                .await
                .map_err(bad)?;
            Ok(json!({ "hash": done.hash, "short": done.short }))
        }
        "message" => {
            let hint = args["hint"].as_str().unwrap_or_default();
            let hint: String = hint.chars().take(500).collect();
            let changes = git::changes_without(&top().await?, held()?)
                .await
                .map_err(bad)?
                .ok_or_else(|| {
                    StartError::Invalid("nothing to commit: the working tree is clean".to_string())
                })?;
            if changes.status.is_empty() {
                return Err(StartError::Invalid(
                    "only secret files changed, and no message is drafted from them".to_string(),
                ));
            }
            let reply = draft(models, git::message_request(&changes, &hint))
                .await
                .map_err(bad)?;
            let message = git::clean_message(&reply);
            if message.is_empty() {
                return Err(StartError::Failed("the model wrote no message".to_string()));
            }
            Ok(json!({ "message": message }))
        }
        "branches" => {
            let (current, names) = git::branches(&top().await?).await.map_err(bad)?;
            Ok(json!({ "current": current, "branches": names }))
        }
        "branch" | "switch" => {
            let name = text_arg(args, "name", 200)?;
            let top = top().await?;
            let done = if op == "branch" {
                git::create_branch(&top, name).await
            } else {
                git::switch(&top, name).await
            };
            done.map_err(bad)?;
            Ok(json!({ "branch": name }))
        }
        "fetch" | "pull" | "push" => {
            let top = top().await?;
            let out = match op {
                "fetch" => git::fetch(&top, config).await,
                "pull" => git::pull(&top, config).await,
                _ => git::push(&top, config).await,
            };
            Ok(json!({ "output": cut(&out.map_err(bad)?, 4000) }))
        }
        "pr" => {
            let title = text_arg(args, "title", 256)?;
            let body = args["body"].as_str().unwrap_or_default();
            if body.len() > 20_000 {
                return Err(StartError::Invalid("the description is too long".to_string()));
            }
            let gh = Path::new("gh");
            let plan = crate::github::plan(gh, root).await.map_err(bad)?;
            let url = crate::github::create_pull_request(gh, &plan, title, body)
                .await
                .map_err(bad)?;
            Ok(json!({ "url": url }))
        }
        _ => Err(StartError::Invalid("no such git operation".to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_changes_the_repository_is_given_longer_than_what_reads_it() {
        for op in [
            "stage", "unstage", "commit", "branch", "switch", "fetch", "pull", "push",
        ] {
            assert_eq!(time_limit(op), GIT_WRITE_TIMEOUT, "{op}");
        }
        for op in ["status", "diff", "branches"] {
            assert_eq!(time_limit(op), GIT_TIMEOUT, "{op}");
        }
    }

    fn git_in(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .current_dir(dir)
            .args([
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    #[tokio::test]
    async fn the_project_panel_leaves_out_what_a_form_wrote_whatever_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let (home, root) = (dir.path().join("home"), dir.path().join("project"));
        std::fs::create_dir_all(root.join("config")).unwrap();
        git_in(&root, &["init", "--quiet"]);
        for (name, value) in [
            ("user.name", "T"),
            ("user.email", "t@example.invalid"),
            ("commit.gpgsign", "false"),
        ] {
            git_in(&root, &["config", name, value]);
        }
        std::fs::write(root.join("a.txt"), "a\n").unwrap();
        std::fs::write(root.join("config/vars.txt"), "K=fake-held-value\n").unwrap();
        let paths = azazel_core::Paths::discover(&root, Some(&home.to_string_lossy()));
        let config = azazel_core::config::CheckpointsConfig::default();
        let checkpoints = Checkpoints::new(&paths, "s", &config);
        checkpoints
            .withhold(&root.join("config/vars.txt"), &[], || Ok(()))
            .await
            .unwrap();

        let load = azazel_core::config::LoadOptions::default();
        let models = Models {
            paths: &paths,
            load: &load,
        };
        let run = |op: &'static str, args: Value| {
            let (root, models) = (&paths.project_root, &models);
            async move { git_op(root, op, &args, Path::new("."), models).await }
        };
        run("stage", json!({ "paths": ["."] })).await.unwrap();
        run("commit", json!({ "message": "one" })).await.unwrap();
        assert_eq!(git_in(&root, &["ls-files"]), "a.txt\n");
        assert!(
            run("stage", json!({ "paths": ["config/vars.txt"] }))
                .await
                .is_err()
        );

        // Staged in a terminal, it is not committed from the page either.
        git_in(&root, &["add", "config/vars.txt"]);
        assert!(run("commit", json!({ "message": "two" })).await.is_err());

        // A list that cannot be read: nothing is staged or committed.
        std::fs::remove_file(checkpoints.list_file()).unwrap();
        std::fs::create_dir(checkpoints.list_file()).unwrap();
        std::fs::write(root.join("a.txt"), "b\n").unwrap();
        assert!(run("stage", json!({ "paths": ["a.txt"] })).await.is_err());
        assert!(run("commit", json!({ "message": "three" })).await.is_err());
    }
}
