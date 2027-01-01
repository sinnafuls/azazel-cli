//! Permission rules, modes and the decision an agent's tool call gets.

pub mod gate;
mod kill_floor;
pub mod plan;
mod secrets;
pub use secrets::secret_name;
pub mod shell;

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;
use std::sync::{PoisonError, RwLock};

use azazel_agent::{Access, AgentInfo};
use globset::{GlobBuilder, GlobMatcher};

use crate::config::{DestructivePolicy, LoadedConfig, PermissionMode};
use crate::paths::{Paths, canonical};
use shell::ShellAnalysis;

pub const PLAN_DENIED: &str = "plan mode: only read-only tools are available. Write the plan to a file under \
                               .azazel/plans/ and call plan_submit.";

/// `tool` or `tool(pattern)`. The tool part is a glob over tool names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub tool: String,
    pub pattern: Option<String>,
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.pattern {
            Some(pattern) => write!(f, "{}({pattern})", self.tool),
            None => f.write_str(&self.tool),
        }
    }
}

impl FromStr for Rule {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        let invalid = || format!("invalid permission rule `{s}`: expected `tool` or `tool(pattern)`");
        let (tool, pattern) = match s.split_once('(') {
            Some((tool, rest)) => {
                let pattern = rest
                    .strip_suffix(')')
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .ok_or_else(invalid)?;
                (tool, Some(pattern))
            }
            None => (s, None),
        };
        let valid_name = !tool.is_empty()
            && tool
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '*' | '?'));
        if !valid_name {
            return Err(invalid());
        }
        Ok(Rule {
            tool: tool.to_string(),
            pattern: pattern.map(str::to_string),
        })
    }
}

/// The source of a rule that lasts until azazel exits.
pub const SESSION: &str = "session";

/// What a tool's subjects are, which decides how rule patterns match them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubjectKind {
    Command,
    Path,
    Domain,
    Other,
}

/// The tool that asks the user for credentials in a form and writes them to a file. It is held
/// to the limits of a write, and the form is the approval.
pub const SECRET_FORM_TOOL: &str = "request_secret";

pub fn subject_kind(tool: &str) -> SubjectKind {
    match tool {
        "shell" => SubjectKind::Command,
        "read" | "write" | "edit" | "patch" | "skill_write" | "glob" | "grep" | "lsp" | "ast_grep"
        | SECRET_FORM_TOOL => SubjectKind::Path,
        "web_fetch" | "web_grep" | "browser" | "http" => SubjectKind::Domain,
        _ => SubjectKind::Other,
    }
}

/// For a `local://` address: whether its name stays inside the session's scratch directory.
/// `None` for anything else.
fn local_name(subject: &str) -> Option<Result<(), String>> {
    match crate::scheme::split_url(subject.trim()) {
        Some((crate::scheme::LOCAL, rest)) => Some(crate::scheme::local_parts(rest).map(|_| ())),
        _ => None,
    }
}

/// Whether every subject of a file tool's call is a `local://` file: the session's scratch
/// directory, which is not the project, so using it is never asked about.
fn all_local(call: &Call<'_>) -> bool {
    subject_kind(call.tool) == SubjectKind::Path
        && !call.subjects.is_empty()
        && call
            .subjects
            .iter()
            .all(|s| matches!(local_name(s), Some(Ok(()))))
}

fn glob(pattern: &str, literal_separator: bool) -> Option<GlobMatcher> {
    GlobBuilder::new(pattern)
        .literal_separator(literal_separator)
        .case_insensitive(cfg!(windows))
        .build()
        .ok()
        .map(|g| g.compile_matcher())
}

/// `.` and `..` folded by name, as the file tools do before they open a path.
fn folded(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// An allow pattern that spells a path out in full, with the folders before its first wildcard
/// made canonical, so that `/tmp/proj/**` still covers a file when `/tmp` is a link. Links below
/// the project root are not followed: they are the repository's, not the user's way of naming it.
/// A relative pattern is left as it is.
fn followed(pattern: &str, ctx: &MatchCtx<'_>) -> String {
    let text = pattern.replace('\\', "/");
    let expanded = match (text.strip_prefix("~/"), ctx.home) {
        (Some(rest), Some(home)) => format!("{}/{rest}", normal(home)),
        _ => text,
    };
    // A share is not looked at, which would talk to its server.
    if !Path::new(&expanded).is_absolute() || expanded.starts_with("//") {
        return pattern.to_string();
    }
    let parts: Vec<&str> = expanded.split('/').collect();
    let wild = parts
        .iter()
        .position(|part| part.contains(['*', '?', '[', '{']))
        .unwrap_or(parts.len());
    let mut fixed = parts[..wild].join("/");
    // `C:` and the empty root are not the folder they stand for without their separator.
    if !fixed.contains('/') {
        fixed.push('/');
    }
    let fixed = Path::new(&fixed);
    // The outermost way to the root: a link below it that leads back does not count.
    let root = fixed
        .ancestors()
        .filter(|a| canonical(a) == ctx.project_root)
        .last();
    let real = match root.and_then(|root| fixed.strip_prefix(root).ok()) {
        Some(rest) => ctx.project_root.join(rest),
        None => canonical(fixed),
    };
    let mut out = globset::escape(&normal(&real));
    for part in &parts[wild..] {
        out.push('/');
        out.push_str(part);
    }
    out
}

/// Whether this subject of the call is a file of this machine that the call writes.
fn writes_file(call: &Call<'_>, subject: &str) -> bool {
    call.access == Access::Write
        && subject_kind(call.tool) == SubjectKind::Path
        && !subject.starts_with(PC_PATH)
        && local_name(subject).is_none()
}

/// Forward slashes, `.`/`..` folded, no trailing slash.
fn normal(path: &Path) -> String {
    folded(path)
        .to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_string()
}

/// `path` with `/` as separator and `.` and `..` folded; a root or a drive is never left.
fn fold(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|last| !last.ends_with(':')) {
                    parts.pop();
                }
            }
            other => parts.push(other),
        }
    }
    // `dir/*` empties `dir`.
    while parts
        .last()
        .is_some_and(|last| matches!(*last, "*" | "**" | ".*" | "*.*"))
    {
        parts.pop();
    }
    let joined = parts.join("/");
    if path.starts_with('/') {
        format!("/{joined}")
    } else {
        joined
    }
}

fn starts_with_drive(path: &str) -> bool {
    matches!(path.as_bytes(), [letter, b':', ..] if letter.is_ascii_alphabetic())
}

/// What makes `path` (folded) one that is never deleted as a tree.
fn off_limits(path: &str, home: Option<&Path>) -> Option<&'static str> {
    let drive = starts_with_drive(path);
    let fold_case = drive || cfg!(windows);
    let key = |text: &str| {
        if fold_case {
            text.to_ascii_lowercase()
        } else {
            text.to_string()
        }
    };
    let path = key(path);
    if path == "/" || (drive && path.len() == 2) {
        return Some("a drive or file system root");
    }
    if let Some(home) = home.filter(|home| !home.as_os_str().is_empty()) {
        let home = key(&normal(home));
        let below = |path: &str, dir: &str| path.strip_prefix(dir).is_some_and(|r| r.starts_with('/'));
        if path == home {
            return Some("your home folder");
        }
        if below(&home, &path) {
            return Some("a folder that holds your home folder");
        }
        if [".ssh", ".gnupg", ".aws", ".kube", ".docker"].iter().any(|name| {
            let dir = format!("{home}/{name}");
            path == dir || below(&path, &dir)
        }) {
            return Some("a credentials folder");
        }
    }
    // `/private/…` is where macOS keeps `/etc` and `/var`.
    const SYSTEM: [&str; 11] = [
        "/etc",
        "/usr",
        "/bin",
        "/sbin",
        "/lib",
        "/boot",
        "/var",
        "/System",
        "/Library",
        "/private/etc",
        "/private/var",
    ];
    const WINDOWS: [&str; 3] = ["/windows", "/program files", "/program files (x86)"];
    let system = if drive {
        WINDOWS.contains(&&path[2..])
    } else {
        SYSTEM.iter().any(|dir| key(dir) == path)
    };
    system.then_some("a system folder")
}

/// Where relative paths and patterns are anchored.
/// Whether `path` (absolute) is on the built-in list of files that hold credentials. For code
/// that reads a file on its own account, such as an `@path` include, where no agent asked and
/// no user can be asked.
pub(crate) fn holds_credentials(path: &Path, azazel_home: &Path, project_root: &Path) -> bool {
    let home = std::env::home_dir().map(|home| canonical(&home));
    let ctx = MatchCtx {
        project_root,
        cwd: project_root,
        home: home.as_deref(),
    };
    secrets::is_secret(path, &[], azazel_home, &ctx)
}

/// Marks a path subject that names a file on a connected PC. Rules and secret lists match it by
/// name; whether it is protected is judged by its name alone, since the server's own folders
/// (its home, its project) say nothing about the PC.
pub const PC_PATH: &str = "pc:";

/// Whether a path, as lowercase components, is a file a shell or PowerShell runs at start-up.
fn is_shell_profile(parts: &[impl AsRef<str>]) -> bool {
    const NAMES: [&str; 16] = [
        ".bashrc",
        ".bash_profile",
        ".bash_login",
        ".bash_logout",
        ".zshrc",
        ".zshenv",
        ".zprofile",
        ".zlogin",
        ".zlogout",
        ".profile",
        ".cshrc",
        ".tcshrc",
        ".login",
        ".kshrc",
        "microsoft.powershell_profile.ps1",
        ".config/fish/config.fish",
    ];
    let Some(name) = parts.last().map(AsRef::as_ref) else {
        return false;
    };
    let tail = |n: usize| {
        parts[parts.len().saturating_sub(n)..]
            .iter()
            .map(AsRef::as_ref)
            .collect::<Vec<_>>()
            .join("/")
    };
    name.ends_with("profile.ps1")
        || NAMES.contains(&name)
        || tail(3) == ".config/fish/config.fish"
        || parts
            .windows(3)
            .any(|w| w[0].as_ref() == ".config" && w[1].as_ref() == "fish" && w[2].as_ref() == "conf.d")
}

/// The name Windows opens for one component of a path, in lower case: without an alternate data
/// stream, invisible characters, and trailing dots and spaces.
fn windows_name(part: &str) -> String {
    let part = part.split(':').next().unwrap_or_default();
    let part: String = part.chars().filter(|&c| !crate::ui::is_hidden_char(c)).collect();
    part.trim_end_matches(['.', ' ']).to_ascii_lowercase()
}

/// `text`, a normalised path, with each component as Windows opens it (see [`windows_name`]).
/// Drive letters stay, and so does a component that would be left empty.
fn as_windows_opens(text: &str) -> String {
    text.split('/')
        .map(|part| {
            let drive = part.len() == 2 && part.ends_with(':');
            match windows_name(part) {
                name if drive || name.is_empty() => part.to_string(),
                name => name,
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// A protected name on a PC or for a PC: anything below a `.git` or `.azazel` folder, and shell
/// profiles. Judged by the name alone, in the spellings Windows treats alike: either separator,
/// any case, trailing dots and spaces, and an alternate data stream (`.git:x`).
pub fn pc_protected(subject: &str) -> bool {
    let text = subject.strip_prefix(PC_PATH).unwrap_or(subject);
    let parts: Vec<String> = text.split(['/', '\\']).map(windows_name).collect();
    // `GIT~1` is the short name Windows gives `.git`.
    let short = |p: &str, stem: &str| {
        p.strip_prefix(stem)
            .and_then(|r| r.strip_prefix('~'))
            .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
    };
    parts
        .iter()
        .any(|p| p == ".git" || p == ".azazel" || short(p, "git") || short(p, "azazel"))
        || is_shell_profile(&parts)
}

pub struct MatchCtx<'a> {
    pub project_root: &'a Path,
    /// The calling agent's working directory.
    pub cwd: &'a Path,
    pub home: Option<&'a Path>,
}

impl MatchCtx<'_> {
    /// A path subject as written by the model, made absolute, with nothing on disk looked at.
    pub fn absolute(&self, subject: &str) -> PathBuf {
        let subject = subject.trim();
        let subject = subject.strip_prefix(PC_PATH).unwrap_or(subject);
        if let Some(path) = crate::paths::expand_home(subject, self.home) {
            return path;
        }
        let path = Path::new(subject);
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.cwd.join(path)
        }
    }

    /// The file a path subject stands for: [`MatchCtx::absolute`] made canonical, the form the
    /// roots, the homes and the plans directory are kept in. `/var/…` on macOS is
    /// `/private/var/…`, a Windows short name (`RUNNER~1`) is the long one, and a symbolic link
    /// is where it leads.
    pub fn resolve(&self, subject: &str) -> PathBuf {
        canonical(&self.absolute(subject))
    }

    /// The file a file tool opens for this subject: `..` is folded by name first, then links are
    /// followed.
    pub fn opened(&self, subject: &str) -> PathBuf {
        canonical(&folded(&self.absolute(subject)))
    }

    /// The forms of a path subject: as written, canonical as a program would follow it, and as a
    /// file tool opens it. What is known by its name (a rule, a secret file, a protected one) is
    /// matched against any: the name a link has is gone from where it leads, and a path written
    /// through a link has not the name it leads to.
    pub fn forms(&self, subject: &str) -> [PathBuf; 3] {
        let written = self.absolute(subject);
        let real = canonical(&written);
        let opened = self.opened(subject);
        [written, real, opened]
    }
}

impl Rule {
    fn names(&self, tool: &str) -> bool {
        self.tool == tool || glob(&self.tool, false).is_some_and(|g| g.is_match(tool))
    }

    /// Whether a `tools` list with this entry offers `tool`. A `patch` writes files the way `write`
    /// and `edit` do, so their entries cover it too. `skill_write` and `request_secret` are not
    /// offered by them, so an agent limited to `write` does not gain a tool that changes what
    /// later sessions are told, or that asks the user for credentials.
    pub fn lists_tool(&self, tool: &str) -> bool {
        self.names(tool) || (tool == "patch" && (self.names("write") || self.names("edit")))
    }

    /// Whether this rule is about `tool`: what `lists_tool` says, and `skill_write` and
    /// `request_secret` write files too, so a rule on `write` or `edit` (a deny, an ask) covers
    /// them.
    pub fn matches_tool(&self, tool: &str) -> bool {
        self.lists_tool(tool)
            || (matches!(tool, "skill_write" | SECRET_FORM_TOOL)
                && (self.names("write") || self.names("edit")))
    }

    /// [`Rule::matches_subject`] for a rule that lets the call through. A file tool writes
    /// through links, the file's own or a folder's, so for a write the rule has to cover where
    /// they lead, not the way there.
    fn permits(&self, call: &Call<'_>, subject: &str, ctx: &MatchCtx<'_>) -> bool {
        if !writes_file(call, subject) {
            return self.matches_subject(call.tool, subject, ctx);
        }
        self.matches_tool(call.tool)
            && self.pattern.as_ref().is_none_or(|pattern| {
                path_matches(&followed(pattern, ctx), &normal(&ctx.opened(subject)), ctx)
            })
    }

    /// Whether this rule covers one subject of a call to `tool`. A rule without a pattern covers
    /// every subject.
    pub fn matches_subject(&self, tool: &str, subject: &str, ctx: &MatchCtx<'_>) -> bool {
        if !self.matches_tool(tool) {
            return false;
        }
        let Some(pattern) = &self.pattern else {
            return true;
        };
        match subject_kind(tool) {
            SubjectKind::Command => match pattern.strip_suffix(":*") {
                Some(prefix) => {
                    subject == prefix || subject.strip_prefix(prefix).is_some_and(|r| r.starts_with(' '))
                }
                None => glob(pattern, false).is_some_and(|g| g.is_match(subject)),
            },
            SubjectKind::Path => ctx
                .forms(subject)
                .iter()
                .any(|path| path_matches(pattern, &normal(path), ctx)),
            SubjectKind::Domain => match (pattern.strip_prefix("domain:"), subject.strip_prefix("domain:")) {
                (Some(wanted), Some(host)) => {
                    let (wanted, host) = (wanted.to_ascii_lowercase(), host.to_ascii_lowercase());
                    host == wanted || host.strip_suffix(&wanted).is_some_and(|rest| rest.ends_with('.'))
                }
                _ => glob(pattern, false).is_some_and(|g| g.is_match(subject)),
            },
            SubjectKind::Other => glob(pattern, false).is_some_and(|g| g.is_match(subject)),
        }
    }
}

/// Gitignore-style: a pattern without `/` matches at any depth; a pattern naming a directory covers
/// everything below it; relative patterns are anchored at the project root. `path` is resolved
/// and normalised.
fn path_matches(pattern: &str, path: &str, ctx: &MatchCtx<'_>) -> bool {
    let pattern = pattern.replace('\\', "/");
    let pattern = pattern.trim_end_matches('/');
    let absolute = if let Some(rest) = pattern.strip_prefix("~/") {
        match ctx.home {
            Some(home) => format!("{}/{rest}", normal(home)),
            None => return false,
        }
    } else if Path::new(pattern).is_absolute() || pattern.starts_with('/') {
        pattern.to_string()
    } else if pattern.contains('/') {
        format!("{}/{pattern}", globset::escape(&normal(ctx.project_root)))
    } else {
        format!("{}/**/{pattern}", globset::escape(&normal(ctx.project_root)))
    };
    [absolute.clone(), format!("{absolute}/**")]
        .iter()
        .any(|p| glob(p, true).is_some_and(|g| g.is_match(path)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleKind {
    Allow,
    Ask,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourcedRule {
    pub rule: Rule,
    pub kind: RuleKind,
    /// The config file, or `session`, `environment or command line`.
    pub source: String,
}

/// One tool call as the permission engine sees it.
pub struct Call<'a> {
    pub agent: &'a AgentInfo,
    pub tool: &'a str,
    pub access: Access,
    pub subjects: &'a [String],
    /// For `shell` calls: the analysis of the command line.
    pub shell: Option<&'a ShellAnalysis>,
    /// For `shell` calls: the raw command line.
    pub command: Option<&'a str>,
    /// The directory the command runs in, when that is not the agent's: what the command's
    /// relative paths are judged against.
    pub cwd: Option<&'a Path>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    Deny(String),
    /// Ask the user. `rule` is what "always allow" would add, when a single rule can cover the call.
    Prompt {
        rule: Option<String>,
    },
}

/// Called with the new mode after the session mode changes.
pub type ModeWatcher = std::sync::Arc<dyn Fn(PermissionMode) + Send + Sync>;

/// The session's permission state: mode, rules, and where agents work.
pub struct PermissionState {
    /// The one mode of the session: the lead and every sub-agent follow it as it changes.
    mode: RwLock<PermissionMode>,
    mode_watchers: RwLock<Vec<ModeWatcher>>,
    /// Agents whose definition keeps them in plan mode whatever the session's mode is. A
    /// definition can only narrow: no agent has a mode that lets it do more than the session.
    plan_agents: RwLock<HashSet<String>>,
    rules: RwLock<Vec<SourcedRule>>,
    agent_cwds: RwLock<HashMap<String, PathBuf>>,
    /// Tool grants of agents whose definition, or the request that started them, narrows a tool
    /// to a pattern. A call has to fit every list.
    agent_grants: RwLock<HashMap<String, Vec<Vec<Rule>>>>,
    project_root: PathBuf,
    /// Folders whose files an agent's session loads later and trusts more than a plain file:
    /// every folder of skills the project contributes (`.claude/skills`, `.agents/skills`,
    /// `.azazel/skills`) and the home ones of the compat layout, whether or not `compat` is on (a
    /// skill found there can allow tools), the project's Luau extensions and custom commands
    /// (code that runs unasked), and the command folders of packages and `-e`.
    protected_dirs: RwLock<Vec<PathBuf>>,
    /// The session's skills: every root it holds is protected too, read as it is at the time.
    skills: RwLock<Option<std::sync::Arc<crate::skills::SkillRegistry>>>,
    /// The launch folder and `additional_dirs`.
    roots: RwLock<Vec<PathBuf>>,
    cwd: PathBuf,
    home: PathBuf,
    user_home: Option<PathBuf>,
    plans_dir: PathBuf,
    local_config: PathBuf,
    /// What a command that destroys work needs.
    destructive: DestructivePolicy,
    /// `permissions.secret_paths`: patterns added to the built-in list of secret files.
    secret_patterns: Vec<String>,
    /// Secret files the user allowed for this session, as normalised paths.
    secret_grants: RwLock<HashSet<String>>,
    /// Files `request_secret` wrote to in this session: secret files whatever their name.
    credential_files: RwLock<HashSet<String>>,
    /// The push guard applies to the lead too: a run a trigger started (`--never-push`).
    never_push: std::sync::atomic::AtomicBool,
}

fn read<T>(lock: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

fn write<T>(lock: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(PoisonError::into_inner)
}

/// A file the permission rules would let `agent` read, and that is no secret, inside the
/// directories agents work in: the only files a summary may put back in front of the model.
impl azazel_agent::FileGuard for PermissionState {
    fn may_attach(&self, agent: &AgentInfo, path: &Path) -> bool {
        let path = canonical(path);
        let subject = path.to_string_lossy().into_owned();
        let call = Call {
            agent,
            tool: "read",
            access: Access::Read,
            subjects: std::slice::from_ref(&subject),
            shell: None,
            command: None,
            cwd: None,
        };
        self.inside_roots(&path)
            && !self.is_secret(&path)
            && self.precheck(&call).is_ok()
            && matches!(self.decide(&call, false, false), Verdict::Allow)
    }
}

impl PermissionState {
    pub fn new(paths: &Paths, loaded: &LoadedConfig) -> Result<Self, String> {
        let permissions = &loaded.config.permissions;
        let mut rules = Vec::new();
        for (kind, list, key) in [
            (RuleKind::Deny, &permissions.deny, "deny"),
            (RuleKind::Ask, &permissions.ask, "ask"),
            (RuleKind::Allow, &permissions.allow, "allow"),
        ] {
            for text in list {
                let source = loaded
                    .layers
                    .iter()
                    .find(|layer| {
                        layer
                            .table
                            .get("permissions")
                            .and_then(|p| p.get(key))
                            .and_then(|v| v.as_array())
                            .is_some_and(|rules| rules.iter().any(|r| r.as_str() == Some(text)))
                    })
                    .map(|layer| layer.path.display().to_string())
                    .unwrap_or_else(|| "environment or command line".to_string());
                rules.push(SourcedRule {
                    rule: text.parse()?,
                    kind,
                    source,
                });
            }
        }
        // The launch folder, not the project root: azazel started in `foo/web` works in `foo/web`
        // and asks before it touches `foo`, as Claude Code does. `additional_dirs` are written
        // relative to the project's configuration, so they join onto the root.
        let mut roots = vec![canonical(&paths.cwd)];
        roots.extend(
            permissions
                .additional_dirs
                .iter()
                .map(|dir| canonical(&paths.project_root.join(dir))),
        );
        Ok(PermissionState {
            mode: RwLock::new(permissions.mode),
            mode_watchers: RwLock::default(),
            plan_agents: RwLock::default(),
            rules: RwLock::new(rules),
            agent_cwds: RwLock::default(),
            agent_grants: RwLock::default(),
            project_root: canonical(&paths.project_root),
            protected_dirs: RwLock::new(
                crate::trust::project_skill_roots(paths, true)
                    .into_iter()
                    .chain([
                        paths.project_dir().join("extensions"),
                        paths.project_dir().join("commands"),
                        paths.project_root.join(".claude").join("commands"),
                    ])
                    .chain(std::env::home_dir().into_iter().flat_map(|home| {
                        [
                            home.join(".claude").join("skills"),
                            home.join(".agents").join("skills"),
                        ]
                    }))
                    .map(|root| canonical(&root))
                    .collect(),
            ),
            skills: RwLock::new(None),
            roots: RwLock::new(roots),
            cwd: paths.cwd.clone(),
            home: canonical(&paths.home),
            // An empty `HOME` is none: made absolute it would be the working directory.
            user_home: std::env::home_dir()
                .filter(|home| !home.as_os_str().is_empty())
                .map(|home| canonical(&home)),
            plans_dir: canonical(&paths.plans_dir()),
            local_config: paths.project_local_config(),
            destructive: permissions.destructive,
            secret_patterns: permissions.secret_paths.clone(),
            secret_grants: RwLock::default(),
            credential_files: RwLock::default(),
            never_push: std::sync::atomic::AtomicBool::new(false),
        })
    }

    /// Protects the folders of `registry` as it holds them from now on, roots added later included.
    pub fn track_skills(&self, registry: std::sync::Arc<crate::skills::SkillRegistry>) {
        *write(&self.skills) = Some(registry);
    }

    /// Protects more folders, such as the command folders of packages.
    pub fn protect_dirs(&self, dirs: impl IntoIterator<Item = PathBuf>) {
        write(&self.protected_dirs).extend(dirs.into_iter().map(|dir| canonical(&dir)));
    }

    /// Makes the push guard apply to the lead as well as to sub-agents.
    pub fn set_never_push(&self, on: bool) {
        self.never_push.store(on, std::sync::atomic::Ordering::SeqCst);
    }

    /// Why the call is a push that is refused, when it is one.
    fn push_refusal(&self, call: &Call<'_>) -> Option<&'static str> {
        let refused = if call.agent.depth > 0 {
            shell::PUSH_DENIED
        } else if self.never_push.load(std::sync::atomic::Ordering::SeqCst) {
            shell::TRIGGER_PUSH_DENIED
        } else {
            return None;
        };
        let (analysis, command) = (call.shell?, call.command?);
        shell::pushes(command, analysis).then_some(refused)
    }

    /// Whether the call ends processes by a name that can match azazel. It holds for every
    /// agent, the lead included: the lead and the user's sessions are azazel processes too.
    fn kill_refusal(&self, call: &Call<'_>) -> Option<String> {
        // Only a call that carries a shell analysis is a command line; `command` alone may be the
        // program name of another tool's call.
        call.shell?;
        shell::kill_refusal_in(call.command?, Some(&self.dir_of(call)))
    }

    pub fn mode(&self) -> PermissionMode {
        *read(&self.mode)
    }

    /// Changes the session mode and tells the watchers when it actually changed.
    pub fn set_mode(&self, mode: PermissionMode) {
        let previous = std::mem::replace(&mut *write(&self.mode), mode);
        if previous != mode {
            let watchers: Vec<ModeWatcher> = read(&self.mode_watchers).clone();
            for watcher in watchers {
                watcher(mode);
            }
        }
    }

    /// `watcher` is called after every change of the session mode.
    pub fn on_mode_change(&self, watcher: ModeWatcher) {
        write(&self.mode_watchers).push(watcher);
    }

    /// Whether `path` is a file under `.azazel/plans/`.
    pub fn is_plan_file(&self, path: &Path) -> bool {
        Self::under(path, &self.plans_dir)
    }

    /// The session mode, or plan mode for an agent whose definition keeps it there.
    pub fn mode_for(&self, agent: &AgentInfo) -> PermissionMode {
        if read(&self.plan_agents).contains(&agent.id) {
            PermissionMode::Plan
        } else {
            self.mode()
        }
    }

    /// Keeps `agent` in plan mode whatever the session's mode becomes (a definition with
    /// `mode: plan`).
    pub fn keep_in_plan_mode(&self, agent: &str) {
        write(&self.plan_agents).insert(agent.to_string());
    }

    /// Whether `agent` is kept in plan mode whatever the session's mode is.
    pub fn kept_in_plan_mode(&self, agent: &str) -> bool {
        read(&self.plan_agents).contains(agent)
    }

    /// Puts `agent` under the limits of the definition it follows now, in place of those of the
    /// one before: kept in plan mode or not, and restricted to `grants` or not (the lead switching
    /// between primary agents).
    pub fn set_limits(&self, agent: &str, plan: bool, grants: Option<Vec<Rule>>) {
        match plan {
            true => write(&self.plan_agents).insert(agent.to_string()),
            false => write(&self.plan_agents).remove(agent),
        };
        match grants {
            Some(grants) => write(&self.agent_grants).insert(agent.to_string(), vec![grants]),
            None => write(&self.agent_grants).remove(agent),
        };
    }

    /// Whether the session runs without the safety guards: only deny rules, the push and
    /// kill guards and the delete floor stop a call.
    fn bypass(&self) -> bool {
        self.mode() == PermissionMode::Bypass
    }

    /// Records that `agent` works somewhere other than the session's directory (a worktree).
    pub fn set_agent_cwd(&self, agent: &str, cwd: PathBuf) {
        write(&self.agent_cwds).insert(agent.to_string(), cwd);
    }

    /// Limits `agent` to what its definition grants: a grant with a pattern restricts its tool to
    /// calls whose every subject matches it. Tools granted without a pattern, and tools no grant
    /// names, are not affected here.
    pub fn restrict_agent(&self, agent: &str, grants: Vec<Rule>) {
        write(&self.agent_grants).insert(agent.to_string(), vec![grants]);
    }

    /// Limits `agent` further, to what `grants` allows on top of the limits it already has (a
    /// skill's `allowed-tools` inside what the agent's definition grants).
    pub fn narrow_agent(&self, agent: &str, grants: Vec<Rule>) {
        let mut all = write(&self.agent_grants);
        let lists = all.entry(agent.to_string()).or_default();
        if !lists.contains(&grants) {
            lists.push(grants);
        }
    }

    /// Adds a rule that is in force until [`PermissionState::remove_rules`] takes it away, such
    /// as what a loaded skill allows for the rest of a run. `source` says where it comes from.
    pub fn add_temporary_rule(&self, rule: Rule, kind: RuleKind, source: &str) {
        let mut rules = write(&self.rules);
        let known = rules
            .iter()
            .any(|r| r.kind == kind && r.rule == rule && r.source == source);
        if !known {
            rules.push(SourcedRule {
                rule,
                kind,
                source: source.to_string(),
            });
        }
    }

    /// Removes the rules `gone` picks and returns how many there were.
    pub fn remove_rules(&self, gone: impl Fn(&SourcedRule) -> bool) -> usize {
        let mut rules = write(&self.rules);
        let before = rules.len();
        rules.retain(|rule| !gone(rule));
        before - rules.len()
    }

    pub fn forget_agent(&self, agent: &str) {
        write(&self.plan_agents).remove(agent);
        write(&self.agent_cwds).remove(agent);
        write(&self.agent_grants).remove(agent);
    }

    /// `Err` when the agent's grants restrict this tool to patterns the call does not fit.
    fn within_grants(&self, call: &Call<'_>, ctx: &MatchCtx<'_>) -> Result<(), String> {
        let lists = read(&self.agent_grants);
        lists
            .get(&call.agent.id)
            .into_iter()
            .flatten()
            .try_for_each(|grants| Self::within(grants, call, ctx))
    }

    fn within(grants: &[Rule], call: &Call<'_>, ctx: &MatchCtx<'_>) -> Result<(), String> {
        let mine: Vec<&Rule> = grants
            .iter()
            .filter(|grant| grant.matches_tool(call.tool))
            .collect();
        if mine.is_empty() || mine.iter().any(|grant| grant.pattern.is_none()) {
            return Ok(());
        }
        let unparsed_shell = call.shell.is_some_and(|analysis| !analysis.parsed);
        let covered = !unparsed_shell
            && !call.subjects.is_empty()
            && call
                .subjects
                .iter()
                .all(|subject| mine.iter().any(|grant| grant.permits(call, subject, ctx)));
        if covered {
            return Ok(());
        }
        let allowed: Vec<String> = mine.iter().map(|grant| grant.to_string()).collect();
        Err(format!(
            "agent `{}` may use `{}` only as: {}",
            call.agent.id,
            call.tool,
            allowed.join(", ")
        ))
    }

    pub fn cwd_of(&self, agent: &AgentInfo) -> PathBuf {
        read(&self.agent_cwds)
            .get(&agent.id)
            .cloned()
            .unwrap_or_else(|| self.cwd.clone())
    }

    /// The directory the call is made in: the one its command runs in, else the agent's.
    fn dir_of(&self, call: &Call<'_>) -> PathBuf {
        call.cwd
            .map_or_else(|| self.cwd_of(call.agent), Path::to_path_buf)
    }

    pub fn rules(&self) -> Vec<SourcedRule> {
        read(&self.rules).clone()
    }

    pub fn add_session_rule(&self, rule: Rule, kind: RuleKind) {
        write(&self.rules).push(SourcedRule {
            rule,
            kind,
            source: SESSION.to_string(),
        });
    }

    /// Allows what `rule` covers until the session ends ("allow this session"). Nothing is
    /// written to a file, and `/forget-approvals` takes it back.
    pub fn allow_for_session(&self, rule: &Rule) {
        let mut rules = write(&self.rules);
        if !rules.iter().any(|r| r.kind == RuleKind::Allow && &r.rule == rule) {
            rules.push(SourcedRule {
                rule: rule.clone(),
                kind: RuleKind::Allow,
                source: SESSION.to_string(),
            });
        }
    }

    /// Adds an allow rule for this session and appends it to `.azazel/config.local.toml`.
    pub fn remember_allow(&self, rule: &Rule) -> std::io::Result<()> {
        if !read(&self.rules)
            .iter()
            .any(|r| r.kind == RuleKind::Allow && &r.rule == rule)
        {
            write(&self.rules).push(SourcedRule {
                rule: rule.clone(),
                kind: RuleKind::Allow,
                source: self.local_config.display().to_string(),
            });
        }
        let text = std::fs::read_to_string(&self.local_config).unwrap_or_default();
        let mut doc: toml_edit::DocumentMut = text
            .parse()
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, format!("{e}")))?;
        let permissions = doc
            .entry("permissions")
            .or_insert(toml_edit::Item::Table(toml_edit::Table::new()));
        let invalid = || {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "`permissions.allow` is not an array",
            )
        };
        let allow = permissions
            .as_table_like_mut()
            .ok_or_else(invalid)?
            .entry("allow")
            .or_insert(toml_edit::value(toml_edit::Array::new()))
            .as_array_mut()
            .ok_or_else(invalid)?;
        let wanted = rule.to_string();
        if !allow.iter().any(|v| v.as_str() == Some(&wanted)) {
            allow.push(wanted);
        }
        if let Some(dir) = self.local_config.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&self.local_config, doc.to_string())
    }

    /// Removes a rule that was added for this session only. False when there is none.
    pub fn remove_session_rule(&self, rule: &Rule, kind: RuleKind) -> bool {
        let mut rules = write(&self.rules);
        let found = rules
            .iter()
            .position(|r| r.source == SESSION && r.kind == kind && &r.rule == rule);
        if let Some(at) = found {
            rules.remove(at);
        }
        found.is_some()
    }

    /// Forgets an approval given with "always allow": the rule stops applying now and leaves
    /// `.azazel/config.local.toml`. False when neither had it.
    pub fn forget_allow(&self, rule: &Rule) -> std::io::Result<bool> {
        let source = self.local_config.display().to_string();
        let in_session = {
            let mut rules = write(&self.rules);
            let before = rules.len();
            rules.retain(|r| !(r.kind == RuleKind::Allow && r.source == source && &r.rule == rule));
            rules.len() != before
        };
        let wanted = rule.to_string();
        let in_file = self.edit_local_allow(|allow| {
            let before = allow.len();
            allow.retain(|value| value.as_str() != Some(&wanted));
            before - allow.len()
        })?;
        Ok(in_session || in_file > 0)
    }

    /// Forgets every remembered approval and every rule added for this session. Returns how many
    /// rules went.
    pub fn clear_remembered(&self) -> std::io::Result<usize> {
        let source = self.local_config.display().to_string();
        let (mut session, mut remembered) = (0, 0);
        session += std::mem::take(&mut *write(&self.secret_grants)).len();
        write(&self.rules).retain(|r| {
            if r.source == SESSION {
                session += 1;
                false
            } else if r.kind == RuleKind::Allow && r.source == source {
                remembered += 1;
                false
            } else {
                true
            }
        });
        let in_file = self.edit_local_allow(|allow| {
            let count = allow.len();
            allow.clear();
            count
        })?;
        // A remembered rule is in the file and in this session: it counts once. The file can
        // hold more than the session does when the project is not trusted.
        Ok(session + remembered.max(in_file))
    }

    /// Changes `permissions.allow` in `.azazel/config.local.toml` and returns what `change`
    /// returns. The file is left alone when it has no such list or nothing changed.
    fn edit_local_allow(
        &self,
        change: impl FnOnce(&mut toml_edit::Array) -> usize,
    ) -> std::io::Result<usize> {
        let text = match std::fs::read_to_string(&self.local_config) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(e),
        };
        let mut doc: toml_edit::DocumentMut = text
            .parse()
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, format!("{e}")))?;
        let Some(allow) = doc
            .get_mut("permissions")
            .and_then(|permissions| permissions.get_mut("allow"))
            .and_then(|allow| allow.as_array_mut())
        else {
            return Ok(0);
        };
        let changed = change(allow);
        if changed > 0 {
            std::fs::write(&self.local_config, doc.to_string())?;
        }
        Ok(changed)
    }

    fn ctx<'a>(&'a self, cwd: &'a Path) -> MatchCtx<'a> {
        MatchCtx {
            project_root: &self.project_root,
            cwd,
            home: self.user_home.as_deref(),
        }
    }

    /// The directories agents may work in: the launch folder, then the extra ones.
    pub fn roots(&self) -> Vec<PathBuf> {
        read(&self.roots).clone()
    }

    /// Lets agents work in `dir` too, for the rest of the process. False when it already could.
    pub fn add_root(&self, dir: &Path) -> bool {
        let dir = canonical(dir);
        if self.inside_roots(&dir) {
            return false;
        }
        write(&self.roots).push(dir);
        true
    }

    fn inside_roots(&self, path: &Path) -> bool {
        let path = normal(path);
        read(&self.roots).iter().any(|root| {
            let root = normal(root);
            let (path, root) = if cfg!(windows) {
                (path.to_ascii_lowercase(), root.to_ascii_lowercase())
            } else {
                (path.clone(), root)
            };
            path == root || path.strip_prefix(&root).is_some_and(|rest| rest.starts_with('/'))
        })
    }

    /// Whether `path`, absolute, lies in one of the working directories.
    pub fn in_working_dirs(&self, path: &Path) -> bool {
        self.inside_roots(path)
    }

    /// Whether `path` is on a network share or a device (Windows) and not in a working directory.
    pub fn is_outside_share(&self, path: &Path) -> bool {
        use std::path::Prefix;
        let share = matches!(
            path.components().next(),
            Some(Component::Prefix(prefix)) if matches!(
                prefix.kind(),
                Prefix::UNC(..) | Prefix::VerbatimUNC(..) | Prefix::Verbatim(..) | Prefix::DeviceNS(..)
            )
        );
        share && !self.inside_roots(path)
    }

    fn under(path: &Path, dir: &Path) -> bool {
        let (path, dir) = (normal(path), normal(dir));
        let (path, dir) = if cfg!(windows) {
            (path.to_ascii_lowercase(), dir.to_ascii_lowercase())
        } else {
            (path, dir)
        };
        path.strip_prefix(&dir).is_some_and(|rest| rest.starts_with('/'))
    }

    fn same(a: &Path, b: &Path) -> bool {
        let (a, b) = (normal(a), normal(b));
        if cfg!(windows) {
            a.eq_ignore_ascii_case(&b)
        } else {
            a == b
        }
    }

    /// Writes to these always need the user's say-so: git internals, azazel's own config and state,
    /// shell profiles, every folder of skills the session loads (the project's, packages', `--skill`
    /// and `-e`, `~/.claude` and `~/.agents`) together with the file that says who made them (a
    /// skill's `allowed-tools` is honoured once the project is trusted, so a file tool that could
    /// write one would write itself permissions), and the project's Luau extensions and custom
    /// commands, which run code the next session without asking. The one exception is
    /// the project's `.azazel/skills`, which `skill_write` alone may write: its own rules keep user
    /// and pinned skills out of its reach and an agent's skill gains no permissions.
    pub fn is_protected(&self, tool: &str, path: &Path) -> bool {
        const COPIED_FOLDERS: [&str; 5] = [
            "/.azazel/skills/",
            "/.claude/skills/",
            "/.agents/skills/",
            "/.azazel/extensions/",
            "/.azazel/commands/",
        ];
        let mut text = normal(path);
        // A file that does not exist yet has not had its spelling settled by the disk.
        if cfg!(windows) {
            text = as_windows_opens(&text);
        }
        let path = Path::new(&text);
        let name = text.rsplit('/').next().unwrap_or_default().to_ascii_lowercase();
        let dot_azazel = self.project_root.join(".azazel");
        let in_dot_azazel = Self::under(path, &dot_azazel);
        let project_config = in_dot_azazel
            && path.parent().is_some_and(|p| normal(p).ends_with("/.azazel"))
            && name.starts_with("config")
            && name.ends_with(".toml");
        let skill_state = in_dot_azazel
            && path.parent().is_some_and(|p| normal(p).ends_with("/.azazel"))
            && name.starts_with("skills-state");
        // They name programs azazel runs, and where it sends requests.
        let project_servers = (in_dot_azazel
            && path.parent().is_some_and(|p| normal(p).ends_with("/.azazel"))
            && (name == "models.yml" || name == "mcp.json"))
            || (name == ".mcp.json"
                && (in_dot_azazel || path.parent().is_some_and(|p| Self::same(p, &self.project_root))));
        // Copies of the project's folders, as an agent's worktree under `.azazel/worktrees` has.
        let lower = if cfg!(windows) {
            text.to_ascii_lowercase()
        } else {
            text.clone()
        };
        let in_a_copy = in_dot_azazel && COPIED_FOLDERS.iter().any(|folder| lower.contains(folder));
        let skills = in_a_copy
            || read(&self.protected_dirs)
                .iter()
                .any(|root| Self::under(path, root))
            || read(&self.skills).as_ref().is_some_and(|registry| {
                registry
                    .root_paths()
                    .iter()
                    .any(|root| Self::under(path, &canonical(root)))
            });
        let skill_write_may = tool == "skill_write" && Self::under(path, &dot_azazel.join("skills"));
        let skills = skills && !skill_write_may;
        text.split('/').any(|part| part == ".git")
            || project_config
            || skill_state
            || project_servers
            || skills
            || Self::under(path, &self.home)
            || is_shell_profile(&text.to_ascii_lowercase().split('/').collect::<Vec<_>>())
    }

    fn first_match(&self, kind: RuleKind, call: &Call<'_>, ctx: &MatchCtx<'_>) -> Option<SourcedRule> {
        read(&self.rules)
            .iter()
            .filter(|r| r.kind == kind && r.rule.matches_tool(call.tool))
            .find(|r| {
                r.rule.pattern.is_none()
                    || call
                        .subjects
                        .iter()
                        .any(|s| r.rule.matches_subject(call.tool, s, ctx))
            })
            .cloned()
    }

    fn denied_by_rule(&self, call: &Call<'_>, ctx: &MatchCtx<'_>) -> Result<(), String> {
        let denied = |call: &Call<'_>| match self.first_match(RuleKind::Deny, call, ctx) {
            Some(hit) => Err(format!("denied by rule `{}` ({})", hit.rule, hit.source)),
            None => Ok(()),
        };
        denied(call)?;
        // The form's file is also held to the deny rules for reading it.
        if call.tool == SECRET_FORM_TOOL {
            denied(&Call {
                tool: "read",
                ..*call
            })?;
        }
        Ok(())
    }

    /// Holds the file the credentials form is about to write to the deny rules, the agent's
    /// grants and the protected paths, in every mode. It judges the path that is opened and where
    /// that leads, not the text of the call, which may be read another way.
    pub fn secret_target_refusal(
        &self,
        agent: &AgentInfo,
        written: &Path,
        real: &Path,
    ) -> Result<(), String> {
        let subjects = [written, real].map(|path| path.to_string_lossy().into_owned());
        let call = Call {
            agent,
            tool: SECRET_FORM_TOOL,
            access: Access::Write,
            subjects: &subjects,
            shell: None,
            command: None,
            cwd: None,
        };
        let cwd = self.cwd_of(agent);
        let ctx = self.ctx(&cwd);
        self.denied_by_rule(&call, &ctx)?;
        self.within_grants(&call, &ctx)?;
        if [written, real]
            .iter()
            .any(|path| self.is_protected(SECRET_FORM_TOOL, path))
        {
            return Err("credentials are not written to a protected path".to_string());
        }
        Ok(())
    }

    /// The floor under every mode, `bypass` and `destructive = "allow"` included: no agent
    /// deletes a root, the home folder, a system folder or a credentials folder as a tree. The
    /// refusal names the path. It is a guard against mistakes: a path built at run time, or one
    /// reached by a `cd` earlier in the line, is not seen.
    fn floor_refusal(&self, call: &Call<'_>, ctx: &MatchCtx<'_>) -> Option<String> {
        let (analysis, command) = (call.shell?, call.command?);
        // Unix takes `..` from where a linked directory leads, Windows from its name. A share was
        // refused before this.
        let cwd = match cfg!(unix) {
            true => canonical(ctx.cwd),
            false => ctx.cwd.to_path_buf(),
        };
        shell::recursive_delete_targets(command, analysis)
            .iter()
            .find_map(|(target, removes_links)| {
                let mut path = shell::home_as_tilde(target).replace('\\', "/");
                // What a variable holds is unknown.
                if path.starts_with(['$', '%']) {
                    return None;
                }
                if path == "~" || path.starts_with("~/") {
                    if ctx.home.is_some_and(|home| home.as_os_str().is_empty()) {
                        return None;
                    }
                    // With the root as home, its normal form is empty.
                    path = format!("{}/{}", normal(ctx.home?), path[1..].trim_start_matches('/'));
                }
                // Git Bash names the drive `C:` as `/c`.
                if cfg!(windows)
                    && let [b'/', drive, rest @ ..] = path.as_bytes()
                    && drive.is_ascii_alphabetic()
                    && matches!(rest.first(), None | Some(b'/'))
                {
                    path = format!("{}:{}", char::from(*drive), &path[2..]);
                }
                // A share is not looked at, which would talk to its server. Elsewhere `//etc` is `/etc`.
                // A share names a server after the `//`; `//` and `//*` alone are the root.
                if cfg!(windows)
                    && path
                        .strip_prefix("//")
                        .is_some_and(|rest| rest.starts_with(|c| c != '/' && c != '*'))
                {
                    return None;
                }
                if !path.starts_with('/') && !starts_with_drive(&path) {
                    path = format!("{}/{path}", normal(&cwd));
                }
                let written = fold(&path);
                let (path, what) = match off_limits(&written, ctx.home) {
                    Some(what) => (written, what),
                    None => {
                        // `rm link` removes the link; `link/` and `link/*` what it leads to.
                        let last = path.rsplit('/').next().unwrap_or_default();
                        let entry = !matches!(last, "" | "." | ".." | "*" | "**" | ".*" | "*.*");
                        let full = Path::new(&written);
                        let real = match (full.parent(), full.file_name()) {
                            (Some(parent), Some(name)) if *removes_links && entry => {
                                canonical(parent).join(name)
                            }
                            _ => canonical(full),
                        };
                        let real = normal(&real);
                        let what = off_limits(&real, ctx.home)?;
                        (real, what)
                    }
                };
                Some(format!(
                    "this command deletes `{target}`, which is {what} ({path}). That is refused in every \
                     mode; if it really has to be deleted, the user can run the command themselves \
                     outside the agent."
                ))
            })
    }

    /// Steps that no mode, hook or rule can override: deny rules, what the agent's definition
    /// grants, the push guard (sub-agents, and the lead of a run a trigger started), the guard against killing azazel by name (every agent), the floor under recursive deletes, and `destructive = "deny"`. Also reports whether the call writes
    /// to a protected path, which forces a prompt in every mode but `bypass`.
    pub fn precheck(&self, call: &Call<'_>) -> Result<bool, String> {
        let cwd = self.dir_of(call);
        let ctx = self.ctx(&cwd);
        // Refused before anything resolves it: merely looking at a share talks to its server.
        if call.tool == SECRET_FORM_TOOL
            && call
                .subjects
                .iter()
                .any(|s| self.is_outside_share(&ctx.absolute(s)))
        {
            return Err("credentials are not written to a network share outside the project".to_string());
        }
        // Also before anything resolves it: the checks below read scripts and follow links in the
        // directory the model chose, which on a share talks to that server.
        // The project's own share is in use already, above the launch folder too.
        let root = &self.project_root;
        let foreign =
            |cwd: &Path| self.is_outside_share(cwd) && !Self::same(cwd, root) && !Self::under(cwd, root);
        if call.shell.is_some() && call.cwd.is_some_and(foreign) {
            return Err(
                "commands are not run in a network share outside the project; `/add-dir` adds it".to_string(),
            );
        }
        self.denied_by_rule(call, &ctx)?;
        self.within_grants(call, &ctx)?;
        if subject_kind(call.tool) == SubjectKind::Path
            && let Some(Err(escape)) = call.subjects.iter().find_map(|s| local_name(s))
        {
            return Err(escape);
        }
        // The lead pushes when the user asks it to; a sub-agent never does.
        if let Some(refused) = self.push_refusal(call) {
            return Err(refused.to_string());
        }
        if let Some(refused) = self.kill_refusal(call) {
            return Err(refused);
        }
        if let Some(refused) = self.floor_refusal(call, &ctx) {
            return Err(refused);
        }
        if self.destructive == DestructivePolicy::Deny
            && let Some(risk) = self.risk(call, &ctx)
        {
            return Err(format!(
                "this command {risk}; destructive commands are refused here (`[permissions] destructive = \"deny\"`)"
            ));
        }
        // Nothing is asked in `bypass`, but the credentials form keeps out of protected paths in
        // every mode.
        let protected = (!self.bypass() || call.tool == SECRET_FORM_TOOL)
            && call.access == Access::Write
            && subject_kind(call.tool) == SubjectKind::Path
            && call.subjects.iter().any(|s| {
                if s.starts_with(PC_PATH) {
                    pc_protected(s)
                } else {
                    ctx.forms(s).iter().any(|path| self.is_protected(call.tool, path))
                }
            });
        Ok(protected)
    }

    /// The limits of [`PermissionState::precheck`] for text an agent types into a program in a
    /// terminal, taken as a command line: deny rules, the push guard, the kill guard, the floor under
    /// recursive deletes, and `destructive = "deny"`. What the agent's definition grants was settled by the program it types into.
    pub fn precheck_typed(&self, call: &Call<'_>) -> Result<(), String> {
        let cwd = self.dir_of(call);
        let ctx = self.ctx(&cwd);
        if let Some(hit) = self.first_match(RuleKind::Deny, call, &ctx) {
            return Err(format!(
                "what you want to type is denied by rule `{}` ({})",
                hit.rule, hit.source
            ));
        }
        // The lead pushes when the user asks it to; a sub-agent never does.
        if let Some(refused) = self.push_refusal(call) {
            return Err(refused.to_string());
        }
        if let Some(refused) = self.kill_refusal(call) {
            return Err(refused);
        }
        if let Some(refused) = self.floor_refusal(call, &ctx) {
            return Err(refused);
        }
        if self.destructive == DestructivePolicy::Deny
            && let Some(risk) = self.risk(call, &ctx)
        {
            return Err(format!(
                "what you want to type {risk}; destructive commands are refused here (`[permissions] destructive = \"deny\"`)"
            ));
        }
        Ok(())
    }

    /// What a shell call would destroy, whatever the policy is.
    fn risk(&self, call: &Call<'_>, ctx: &MatchCtx<'_>) -> Option<&'static str> {
        let (analysis, command) = (call.shell?, call.command?);
        shell::destructive(command, analysis, &|target| {
            !self.inside_roots(&ctx.resolve(target))
        })
    }

    /// What makes this call one that is asked about in every mode but `bypass`: the work a
    /// destructive command would destroy, in words that follow "this command". `None` for other
    /// calls, and when `[permissions] destructive` is `allow`.
    pub fn destructive(&self, call: &Call<'_>) -> Option<&'static str> {
        if self.destructive != DestructivePolicy::Ask || self.bypass() {
            return None;
        }
        let cwd = self.dir_of(call);
        self.risk(call, &self.ctx(&cwd))
    }

    fn secret_key(path: &Path) -> String {
        let key = normal(path);
        if cfg!(windows) {
            key.to_ascii_lowercase()
        } else {
            key
        }
    }

    /// Whether `path` is one of the files that hold credentials: the built-in list (`.env`,
    /// `*.pem`, `*.key`, SSH keys, the cloud and package credentials under the home directory,
    /// azazel's own login file) or a match of `permissions.secret_paths`. `path` is absolute and
    /// checked as it is written and as the file it stands for (see [`MatchCtx::forms`]).
    pub fn is_secret(&self, path: &Path) -> bool {
        self.secret_as_written(path) || self.secret_as_written(&canonical(path))
    }

    fn secret_as_written(&self, path: &Path) -> bool {
        secrets::is_secret(path, &self.secret_patterns, &self.home, &self.ctx(&self.cwd))
            || read(&self.credential_files).contains(&Self::secret_key(path))
    }

    /// Treats `path` as a secret file from now on: credentials were written into it.
    pub fn holds_credentials(&self, path: &Path) {
        write(&self.credential_files).insert(Self::secret_key(&canonical(path)));
    }

    /// Whether `agent` works in a directory of its own (a worktree).
    pub fn is_isolated(&self, agent: &str) -> bool {
        read(&self.agent_cwds).contains_key(agent)
    }

    /// Whether a tool that reads the files of a directory has to leave `path` out: it is a
    /// secret file the user has not allowed for this session, and the session is not in
    /// `bypass` mode. Naming the file itself is what gets the user asked. A walk passes the
    /// path below its root made canonical once, so nothing on disk is looked at per file.
    pub fn withholds(&self, path: &Path) -> bool {
        !self.bypass()
            && self.secret_as_written(path)
            && !read(&self.secret_grants).contains(&Self::secret_key(path))
    }

    /// The secret files a call names, as written and resolved: the path of a file tool, and the
    /// words of a shell command that are one (`cat .env`, `curl -d @.env`, `< ~/.ssh/id_rsa`).
    fn secrets_named(&self, call: &Call<'_>, ctx: &MatchCtx<'_>) -> Vec<(String, PathBuf)> {
        let words: Vec<String> = match (call.shell, call.command) {
            (Some(analysis), Some(command)) => shell::file_words(command, analysis)
                .into_iter()
                .flat_map(secrets::candidates)
                .collect(),
            // A `local://` file is the session's own scratch file, never a credential of the user's.
            _ if subject_kind(call.tool) == SubjectKind::Path => call
                .subjects
                .iter()
                .filter(|s| local_name(s).is_none())
                .cloned()
                .collect(),
            _ => return Vec::new(),
        };
        words
            .into_iter()
            .filter_map(|word| {
                let forms = ctx.forms(&word);
                let secret =
                    |path: &PathBuf| secrets::is_secret(path, &self.secret_patterns, &self.home, ctx);
                let [_, _, opened] = &forms;
                forms.iter().any(secret).then(|| (word, opened.clone()))
            })
            .collect()
    }

    /// The secret file this call reads or writes without the user having allowed it for the
    /// session, as the call names it. Such a call is asked about in every mode but `bypass`,
    /// and can be allowed once or for the session, never for good.
    pub fn secret(&self, call: &Call<'_>) -> Option<String> {
        // The form of `request_secret` names the file and is the user's consent.
        if self.bypass() || call.tool == SECRET_FORM_TOOL {
            return None;
        }
        let cwd = self.dir_of(call);
        let named = self.secrets_named(call, &self.ctx(&cwd));
        let granted = read(&self.secret_grants);
        named
            .into_iter()
            .find(|(_, path)| !granted.contains(&Self::secret_key(path)))
            .map(|(word, _)| word)
    }

    /// Allows the secret files `call` names until the session ends or `/forget-approvals`.
    pub fn allow_secrets_for_session(&self, call: &Call<'_>) {
        let cwd = self.dir_of(call);
        let named = self.secrets_named(call, &self.ctx(&cwd));
        write(&self.secret_grants).extend(named.iter().map(|(_, path)| Self::secret_key(path)));
    }

    /// Plan mode, then (unless the session is in `bypass`) protected paths, ask rules, the mode
    /// and the allow rules. `protected` comes from [`PermissionState::precheck`]; `skip_prompt`
    /// is a hook's request to allow without asking. A destructive command and a call that names
    /// a secret file are asked about whatever the mode, the allow rules and `skip_prompt` say,
    /// and "always" is not offered.
    pub fn decide(&self, call: &Call<'_>, protected: bool, skip_prompt: bool) -> Verdict {
        match self.decide_by_rules(call, protected, skip_prompt) {
            Verdict::Allow | Verdict::Prompt { .. }
                if self.destructive(call).is_some() || self.secret(call).is_some() =>
            {
                Verdict::Prompt { rule: None }
            }
            verdict => verdict,
        }
    }

    fn decide_by_rules(&self, call: &Call<'_>, protected: bool, skip_prompt: bool) -> Verdict {
        let cwd = self.dir_of(call);
        let ctx = self.ctx(&cwd);
        let kind = subject_kind(call.tool);
        let prompt = || Verdict::Prompt {
            rule: self.suggest_rule(call, &ctx),
        };
        // Plan mode refuses before anything can ask: an approval must not turn into a way to
        // change things while planning.
        let mode = self.mode_for(call.agent);
        // The session's scratch files are not the project: notes and drafts go there in every mode.
        let local = all_local(call);
        // Reading the web changes nothing here, so a plan may rest on it; it is still asked about
        // or allowed as outside plan mode.
        let web = call.access == Access::Net && matches!(call.tool, "web_search" | "web_fetch" | "web_grep");
        if mode == PermissionMode::Plan && call.access != Access::Read && !web {
            let plan_file = matches!(call.tool, "write" | "edit" | "patch")
                && !call.subjects.is_empty()
                && call
                    .subjects
                    .iter()
                    .all(|s| Self::under(&ctx.opened(s), &self.plans_dir));
            return if plan_file || local || call.tool == "plan_submit" {
                Verdict::Allow
            } else {
                Verdict::Deny(PLAN_DENIED.to_string())
            };
        }
        // The form that follows shows the file and asks for itself, so nothing else is asked;
        // a protected path is not written to through it at all.
        if call.tool == SECRET_FORM_TOOL {
            return if protected {
                Verdict::Deny("credentials are not written to a protected path".to_string())
            } else {
                Verdict::Allow
            };
        }
        // Deny rules and the push guard have had their say in `precheck`; nothing else stands
        // in the way in bypass mode.
        if self.bypass() {
            return Verdict::Allow;
        }
        if protected {
            return Verdict::Prompt { rule: None };
        }
        if self.first_match(RuleKind::Ask, call, &ctx).is_some() {
            return if skip_prompt { Verdict::Allow } else { prompt() };
        }

        let paths_inside = || {
            kind != SubjectKind::Path
                || call
                    .subjects
                    .iter()
                    .all(|s| !s.starts_with(PC_PATH) && self.inside_roots(&ctx.opened(s)))
        };
        let by_mode = match (mode, call.access) {
            _ if local => true,
            (PermissionMode::Auto, _) => true,
            // An agent kept in plan mode reads the web as the session around it does.
            (PermissionMode::Plan, Access::Net) => self.mode() == PermissionMode::Auto,
            (_, Access::Read) => paths_inside(),
            (PermissionMode::AcceptEdits, Access::Write) => kind == SubjectKind::Path && paths_inside(),
            _ => false,
        };
        if by_mode {
            return Verdict::Allow;
        }

        let rules = read(&self.rules);
        let allows = |subject: &str| {
            rules
                .iter()
                .any(|r| r.kind == RuleKind::Allow && r.rule.permits(call, subject, &ctx))
        };
        let unparsed_shell = call.shell.is_some_and(|analysis| !analysis.parsed);
        let by_rule = !unparsed_shell
            && if call.subjects.is_empty() {
                rules.iter().any(|r| {
                    r.kind == RuleKind::Allow && r.rule.pattern.is_none() && r.rule.matches_tool(call.tool)
                })
            } else {
                call.subjects.iter().all(|s| allows(s))
            };
        drop(rules);
        if by_rule || skip_prompt {
            Verdict::Allow
        } else {
            prompt()
        }
    }

    /// The rule "always allow" would add: narrow enough to mean something, wide enough to stop
    /// the same prompt from coming back.
    fn suggest_rule(&self, call: &Call<'_>, ctx: &MatchCtx<'_>) -> Option<String> {
        match subject_kind(call.tool) {
            SubjectKind::Command => {
                let analysis = call.shell.filter(|a| a.parsed)?;
                let [command] = analysis.commands.as_slice() else {
                    return None;
                };
                let program = command.words.first()?;
                let subcommand = command.words.get(1).filter(|w| {
                    !w.is_empty()
                        && w.chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                        && !w.starts_with('-')
                });
                Some(match subcommand {
                    Some(sub) => format!("shell({program} {sub}:*)"),
                    None => format!("shell({program}:*)"),
                })
            }
            SubjectKind::Path => {
                let [subject] = call.subjects else {
                    return None;
                };
                // For a write, the rule has to cover where links lead (see `Rule::permits`).
                let path = match writes_file(call, subject) {
                    true => ctx.opened(subject),
                    false => ctx.absolute(subject),
                };
                let dir = normal(path.parent()?);
                let root = normal(&self.project_root);
                Some(match dir.strip_prefix(&root) {
                    Some("") => format!("{}({})", call.tool, path.file_name()?.to_string_lossy()),
                    Some(rest) if rest.starts_with('/') => format!("{}({}/**)", call.tool, &rest[1..]),
                    _ => format!("{}({dir}/**)", call.tool),
                })
            }
            SubjectKind::Domain => match call.subjects {
                [subject] if subject.starts_with("domain:") => Some(format!("{}({subject})", call.tool)),
                _ => None,
            },
            // Approving a click is not approving what is typed. The names come from the model, so
            // one that would mean something in a pattern gets no rule.
            SubjectKind::Other if call.tool == "screen" => {
                let mut actions: Vec<&str> = Vec::new();
                for action in call.subjects {
                    if action.is_empty() || !action.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                        return None;
                    }
                    if !actions.contains(&action.as_str()) {
                        actions.push(action);
                    }
                }
                match actions.as_slice() {
                    [] => None,
                    [action] => Some(format!("screen({action})")),
                    several => Some(format!("screen({{{}}})", several.join(","))),
                }
            }
            SubjectKind::Other => Some(call.tool.to_string()),
        }
    }

    /// The `mode` part of the system prompt for `agent`.
    pub fn mode_prompt(&self, agent: &AgentInfo) -> Option<String> {
        match self.mode_for(agent) {
            PermissionMode::Plan => {
                // Plans live in the project's `.azazel`, which is not under the working folder when
                // azazel was started in a folder of the project.
                let plans = match self.cwd == self.project_root {
                    true => ".azazel/plans".to_string(),
                    false => normal(&self.plans_dir),
                };
                Some(format!(
                    "# Plan mode\nYou are planning, not changing anything. Investigate with read-only tools, \
                     and look up on the web what the project cannot tell you. \
                     When the approach is clear, write the plan to `{plans}/<short-name>.md`: what will \
                     change, in which files, in what order, and how it will be verified. Then call `plan_submit` \
                     with that path and wait for the user's decision. Every other write and every command is \
                     refused in this mode."
                ))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests;
