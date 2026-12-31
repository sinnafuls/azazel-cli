//! Running commands on behalf of agents: shell resolution, process-tree spawning, bounded output.

use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::config::{ProcessPriority, WorktreeTarget};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    Bash,
    Sh,
    Pwsh,
    PowerShell,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shell {
    pub program: PathBuf,
    pub kind: ShellKind,
}

impl Shell {
    /// `configured` (a program name or path) wins when it is not empty. Otherwise: on Unix `bash`
    /// then `sh`; on Windows `bash.exe` on `PATH` (not the WSL launcher), then the one shipped with
    /// Git, then `pwsh`, then `powershell`.
    pub fn resolve(configured: &str) -> Shell {
        let configured = configured.trim();
        if !configured.is_empty() {
            let program = which::which(configured).unwrap_or_else(|_| PathBuf::from(configured));
            let kind = Self::kind_of(&program);
            return Shell { program, kind };
        }
        if cfg!(windows) {
            if let Some(program) = windows_bash() {
                return Shell {
                    program,
                    kind: ShellKind::Bash,
                };
            }
            if let Ok(program) = which::which("pwsh") {
                return Shell {
                    program,
                    kind: ShellKind::Pwsh,
                };
            }
            let program = which::which("powershell").unwrap_or_else(|_| PathBuf::from("powershell"));
            return Shell {
                program,
                kind: ShellKind::PowerShell,
            };
        }
        match which::which("bash") {
            Ok(program) => Shell {
                program,
                kind: ShellKind::Bash,
            },
            Err(_) => Shell {
                program: which::which("sh").unwrap_or_else(|_| PathBuf::from("sh")),
                kind: ShellKind::Sh,
            },
        }
    }

    fn kind_of(program: &Path) -> ShellKind {
        let stem = program
            .file_stem()
            .map(|s| s.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        match stem.as_str() {
            "pwsh" => ShellKind::Pwsh,
            "powershell" => ShellKind::PowerShell,
            "bash" => ShellKind::Bash,
            _ => ShellKind::Sh,
        }
    }

    pub fn name(&self) -> &'static str {
        match self.kind {
            ShellKind::Bash => "bash",
            ShellKind::Sh => "sh",
            ShellKind::Pwsh => "pwsh",
            ShellKind::PowerShell => "powershell",
        }
    }

    pub fn is_posix(&self) -> bool {
        matches!(self.kind, ShellKind::Bash | ShellKind::Sh)
    }

    /// The line that replaces the shell that runs it with an interactive one. The path is quoted
    /// as a literal: single quotes on POSIX, a PowerShell single-quoted string otherwise.
    ///
    /// On Unix a terminal is the user's own shell (`$SHELL`) when that is an absolute path to an
    /// executable file and the shell azazel resolved is a POSIX one; otherwise, and on Windows, that shell.
    pub fn interactive_command(&self) -> String {
        let env = std::env::var("SHELL").ok();
        self.interactive_command_for(env.as_deref())
    }

    /// `interactive_command` with the user's shell (`$SHELL`) given, so that it can be tested.
    fn interactive_command_for(&self, user_shell_env: Option<&str>) -> String {
        let user = if cfg!(windows) || !self.is_posix() {
            None
        } else {
            user_shell(user_shell_env)
        };
        let program = user.as_ref().unwrap_or(&self.program).display().to_string();
        if user.is_some() || self.is_posix() {
            format!("exec '{}' -i", program.replace('\'', r"'\''"))
        } else {
            format!("& '{}' -NoLogo", program.replace('\'', "''"))
        }
    }

    /// `script` as the argument after `-c` that makes this shell receive it unchanged.
    pub fn script_arg(&self, script: &str) -> String {
        if cfg!(windows) && self.is_posix() && splits_like_cygwin(&self.program) {
            for_cygwin(script)
        } else {
            script.to_string()
        }
    }

    /// Arguments that make the shell run `script`.
    fn args(&self, script: &str) -> Vec<String> {
        if self.is_posix() {
            vec!["-c".to_string(), self.script_arg(script)]
        } else {
            vec![
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-Command".into(),
                script.to_string(),
            ]
        }
    }
}

/// Whether `program` is built on the MSYS2 or Cygwin runtime, as Git's bash is. Git's `bin/bash.exe`
/// only starts the one in `usr/bin`, where the runtime is.
fn splits_like_cygwin(program: &Path) -> bool {
    let Some(dir) = program.parent() else {
        return false;
    };
    [dir.to_path_buf(), dir.join("..").join("usr").join("bin")]
        .iter()
        .any(|dir| dir.join("msys-2.0.dll").is_file() || dir.join("cygwin1.dll").is_file())
}

/// Windows hands a program one command line, and these runtimes split it by rules of their own: in a
/// quoted argument two backslashes are one wherever they stand, while the caller's quoting doubles
/// them only before a quote and at the end. So the other runs are doubled here. An argument without
/// a space or a tab may be passed unquoted, and an unquoted one is expanded as a file pattern, so
/// such a script gets a leading space, which means nothing to the shell.
fn for_cygwin(script: &str) -> String {
    let mut out = String::with_capacity(script.len() + 1);
    if !script.contains([' ', '\t']) {
        out.push(' ');
    }
    let mut run = 0;
    for c in script.chars() {
        if c == '\\' {
            run += 1;
        } else {
            if c != '"' {
                out.extend(std::iter::repeat_n('\\', run));
            }
            run = 0;
        }
        out.push(c);
    }
    out
}

/// `$SHELL` when it is an absolute path to an executable file.
fn user_shell(value: Option<&str>) -> Option<PathBuf> {
    let path = PathBuf::from(value?.trim());
    if !path.is_absolute() || !path.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if std::fs::metadata(&path).ok()?.permissions().mode() & 0o111 == 0 {
            return None;
        }
    }
    Some(path)
}

/// Whether this `bash.exe` starts WSL: the one in `System32`, or the alias the Store version puts in
/// `WindowsApps`. WSL sees a different filesystem, expands `$` in the command before bash gets it,
/// and changes the input mode of the console it is started in.
fn starts_wsl(bash: &Path) -> bool {
    let path = bash.to_string_lossy().to_ascii_lowercase().replace('/', "\\");
    path.contains("\\windows\\system32\\") || path.contains("\\microsoft\\windowsapps\\")
}

fn windows_bash() -> Option<PathBuf> {
    let on_path = which::which_all("bash")
        .ok()
        .and_then(|mut found| found.find(|p| !starts_wsl(p)));
    on_path.or_else(|| {
        let git = which::which("git").ok()?;
        let bash = git.parent()?.parent()?.join("bin").join("bash.exe");
        bash.is_file().then_some(bash)
    })
}

/// Keeps the first `head` and the last `tail` lines of a stream and counts what fell between.
#[derive(Debug)]
pub struct OutputBuffer {
    head_limit: usize,
    tail_limit: usize,
    head: Vec<String>,
    tail: VecDeque<String>,
    lines: usize,
    line_chars: usize,
    /// Byte budgets of the head and the tail; a line count alone does not bound memory.
    head_bytes: usize,
    tail_bytes: usize,
    head_used: usize,
    tail_used: usize,
    head_closed: bool,
}

const MAX_LINE_CHARS: usize = azazel_agent::LIVE_LINE_CHARS;
/// What a tool that leaves cutting to the agent keeps in memory: bytes of head and of tail, and
/// characters of one line. The agent saves what is kept, so past this the saved copy is short too.
pub const SPILL_KEEP_BYTES: (usize, usize) = (2 * 1024 * 1024, 6 * 1024 * 1024);
pub const SPILL_LINE_CHARS: usize = 1024 * 1024;
/// The most bytes of one line [`pump`] holds; the rest of it is dropped as it arrives.
const PUMP_LINE_BYTES: usize = 4 * 1024 * 1024;

impl OutputBuffer {
    pub fn new(head: usize, tail: usize) -> Self {
        OutputBuffer {
            head_limit: head,
            tail_limit: tail,
            head: Vec::new(),
            tail: VecDeque::new(),
            lines: 0,
            line_chars: MAX_LINE_CHARS,
            head_bytes: usize::MAX,
            tail_bytes: usize::MAX,
            head_used: 0,
            tail_used: 0,
            head_closed: false,
        }
    }

    /// Keeps about this many bytes in the head and in the tail (the first line of the head and
    /// the last of the tail are kept even when they alone are over it).
    pub fn with_byte_budget(mut self, head: usize, tail: usize) -> Self {
        self.head_bytes = head;
        self.tail_bytes = tail;
        self
    }

    /// Bytes held in memory.
    pub fn kept_bytes(&self) -> usize {
        self.head_used + self.tail_used
    }

    /// Keeps up to `chars` characters of a line instead of 4000.
    pub fn with_line_chars(mut self, chars: usize) -> Self {
        self.line_chars = chars;
        self
    }

    pub fn push(&mut self, line: &str) {
        let line = match line.char_indices().nth(self.line_chars) {
            Some((end, _)) => format!("{}… [line truncated]", &line[..end]),
            None => line.to_string(),
        };
        self.lines += 1;
        let size = line.len();
        if !self.head_closed && self.head.len() < self.head_limit {
            if self.head.is_empty() || self.head_used + size <= self.head_bytes {
                self.head_used += size;
                self.head.push(line);
                return;
            }
            self.head_closed = true;
        }
        if self.tail_limit == 0 {
            return;
        }
        if self.tail.len() == self.tail_limit
            && let Some(old) = self.tail.pop_front()
        {
            self.tail_used -= old.len();
        }
        self.tail_used += size;
        self.tail.push_back(line);
        while self.tail_used > self.tail_bytes && self.tail.len() > 1 {
            if let Some(old) = self.tail.pop_front() {
                self.tail_used -= old.len();
            }
        }
    }

    /// Lines seen that are in neither the head nor the tail.
    pub fn omitted(&self) -> usize {
        self.lines - self.head.len() - self.tail.len()
    }

    pub fn lines(&self) -> usize {
        self.lines
    }

    pub fn render(&self) -> String {
        let mut out = self.head.join("\n");
        let omitted = self.lines - self.head.len() - self.tail.len();
        if omitted > 0 {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&format!("[… {omitted} lines omitted …]"));
        }
        for line in &self.tail {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(line);
        }
        out
    }

    /// The last `n` lines seen (bounded by what the buffer kept).
    pub fn last(&self, n: usize) -> String {
        let kept: Vec<&String> = self.head.iter().chain(self.tail.iter()).collect();
        let start = kept.len().saturating_sub(n);
        kept[start..]
            .iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Environment added to every process started on behalf of an agent, the git push guard among
/// it. Registered as a service; the user's own `!` commands do not use it.
#[derive(Default)]
pub struct AgentEnv {
    vars: std::sync::RwLock<Vec<(String, String)>>,
    guard: std::sync::RwLock<Vec<(String, String)>>,
    priority: std::sync::RwLock<ProcessPriority>,
    target: std::sync::RwLock<(WorktreeTarget, bool)>,
}

impl AgentEnv {
    /// The operating-system priority processes started for agents run at.
    pub fn set_priority(&self, priority: ProcessPriority) {
        *self
            .priority
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = priority;
    }

    pub fn priority(&self) -> ProcessPriority {
        *self
            .priority
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Where agents in a worktree build; `sccache` says whether that program is installed.
    pub fn set_worktree_target(&self, target: WorktreeTarget, sccache: bool) {
        *self
            .target
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = (target, sccache);
    }

    pub fn set(&self, vars: Vec<(String, String)>) {
        *self
            .vars
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = vars;
    }

    /// The environment that makes a push fail at the transport; sub-agents get it.
    pub fn set_guard(&self, guard: Vec<(String, String)>) {
        *self
            .guard
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = guard;
    }

    /// Everything, the push guard included: for processes no single agent asked for (hooks,
    /// checks, verify commands).
    pub fn vars(&self) -> Vec<(String, String)> {
        self.vars_in(None)
    }

    /// [`vars`](Self::vars) for a process that runs in `cwd`: in a worktree it also says where the
    /// build output goes.
    pub fn vars_in(&self, cwd: Option<&Path>) -> Vec<(String, String)> {
        self.vars_in_with(cwd, &|name| std::env::var_os(name).is_some())
    }

    /// [`vars_in`](Self::vars_in) with `is_set` saying which variables the environment has.
    fn vars_in_with(&self, cwd: Option<&Path>, is_set: &dyn Fn(&str) -> bool) -> Vec<(String, String)> {
        let mut vars = self.vars_without_guard();
        vars.extend(self.build_cache(cwd, is_set));
        vars.extend(
            self.guard
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .cloned(),
        );
        vars
    }

    /// What a process of the agent at `depth` gets: the lead (depth 0) may push, so it goes
    /// without the push guard.
    pub fn for_agent(&self, depth: u32, cwd: &Path) -> Vec<(String, String)> {
        self.for_agent_with(depth, cwd, &|name| std::env::var_os(name).is_some())
    }

    fn for_agent_with(&self, depth: u32, cwd: &Path, is_set: &dyn Fn(&str) -> bool) -> Vec<(String, String)> {
        match depth {
            0 => {
                let mut vars = self.vars_without_guard();
                vars.extend(self.build_cache(Some(cwd), is_set));
                vars
            }
            _ => self.vars_in_with(Some(cwd), is_set),
        }
    }

    /// What `[team] worktree_target` adds for a process in `cwd`. A variable the user's environment
    /// already sets (`is_set`) is left alone.
    fn build_cache(&self, cwd: Option<&Path>, is_set: &dyn Fn(&str) -> bool) -> Vec<(String, String)> {
        let (target, sccache) = *self
            .target
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut vars = Vec::new();
        let Some(main) = cwd.and_then(main_checkout) else {
            return vars;
        };
        if !main.join("Cargo.toml").is_file() {
            return vars;
        }
        match target {
            WorktreeTarget::Shared if !is_set("CARGO_TARGET_DIR") => {
                vars.push((
                    "CARGO_TARGET_DIR".to_string(),
                    main.join("target").display().to_string(),
                ));
            }
            WorktreeTarget::Sccache if sccache && !is_set("RUSTC_WRAPPER") => {
                vars.push(("RUSTC_WRAPPER".to_string(), "sccache".to_string()));
            }
            _ => {}
        }
        vars
    }

    fn vars_without_guard(&self) -> Vec<(String, String)> {
        self.vars
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// The checkout `cwd` is a worktree of, when azazel made it (`<main>/.azazel/worktrees/<id>`, with
/// `cwd` anywhere below `<id>`).
fn main_checkout(cwd: &Path) -> Option<PathBuf> {
    let named = |dir: &Path, name: &str| dir.file_name().is_some_and(|n| n == name);
    cwd.ancestors().find_map(|dir| {
        let worktrees = dir.parent()?;
        let azazel = worktrees.parent()?;
        if named(worktrees, "worktrees") && named(azazel, ".azazel") {
            azazel.parent().map(Path::to_path_buf)
        } else {
            None
        }
    })
}

/// The variables that keep the builds of agents from taking every core, from `[tools] build_jobs`:
/// `half` of `cores` (at least 2), a number, or `all` for none. A variable `is_set` is not set again.
pub fn build_jobs_env(setting: &str, cores: usize, is_set: &dyn Fn(&str) -> bool) -> Vec<(String, String)> {
    let setting = setting.trim();
    let jobs = match setting.parse::<usize>() {
        Ok(n) if n > 0 => n,
        _ if setting.eq_ignore_ascii_case("all") => return Vec::new(),
        _ => (cores / 2).max(2),
    };
    [
        ("CARGO_BUILD_JOBS", jobs.to_string()),
        ("MAKEFLAGS", format!("-j{jobs}")),
        ("CMAKE_BUILD_PARALLEL_LEVEL", jobs.to_string()),
    ]
    .into_iter()
    .filter(|(name, _)| !is_set(name))
    .map(|(name, value)| (name.to_string(), value))
    .collect()
}

/// `program` and `args` as they are started at `priority`. On Unix that is `nice -n <value>
/// program args...`: setting the priority in the child between fork and exec would take `unsafe`, and
/// `nice` execs the program, so the process id and the process group stay the same. Windows sets
/// it by creation flag instead ([`lower`]).
pub fn lowered(program: &Path, args: &[String], priority: ProcessPriority) -> (PathBuf, Vec<String>) {
    #[cfg(unix)]
    {
        let value = match priority {
            ProcessPriority::Normal => None,
            ProcessPriority::Low => Some("10"),
            ProcessPriority::Idle => Some("19"),
        };
        if let Some(value) = value
            && let Ok(nice) = which::which("nice")
        {
            let mut wrapped = vec!["-n".to_string(), value.to_string(), program.display().to_string()];
            wrapped.extend(args.iter().cloned());
            return (nice, wrapped);
        }
    }
    let _ = priority;
    (program.to_path_buf(), args.to_vec())
}

/// Makes the process `command` starts run at `priority` (Windows: `BELOW_NORMAL_PRIORITY_CLASS` or
/// `IDLE_PRIORITY_CLASS`, which what it starts inherits). A command keeps only the first creation
/// flags it is given, so the one [`detach_from_terminal`] needs is among them.
#[cfg(windows)]
pub fn lower(command: &mut CommandWrap, priority: ProcessPriority) {
    use windows::Win32::System::Threading::{
        BELOW_NORMAL_PRIORITY_CLASS, CREATE_NO_WINDOW, IDLE_PRIORITY_CLASS,
    };
    let class = match priority {
        ProcessPriority::Normal => return,
        ProcessPriority::Low => BELOW_NORMAL_PRIORITY_CLASS,
        ProcessPriority::Idle => IDLE_PRIORITY_CLASS,
    };
    command.wrap(process_wrap::tokio::CreationFlags(class | CREATE_NO_WINDOW));
}

/// Lowers the priority of a process that is already running, for one started through a
/// pseudo-terminal, which takes no creation flags. What it starts afterwards inherits the class.
#[cfg(windows)]
pub fn lower_running(pid: u32, priority: ProcessPriority) {
    use winsafe::co::{PRIORITY_CLASS, PROCESS};
    let class = match priority {
        ProcessPriority::Normal => return,
        ProcessPriority::Low => PRIORITY_CLASS::BELOW_NORMAL,
        ProcessPriority::Idle => PRIORITY_CLASS::IDLE,
    };
    if let Ok(process) = winsafe::HPROCESS::OpenProcess(PROCESS::SET_INFORMATION, false, pid) {
        let _ = process.SetPriorityClass(class);
    }
}

#[cfg(not(windows))]
pub fn lower_running(_pid: u32, _priority: ProcessPriority) {}

/// Whether the process `pid` still runs. A pid another program has taken over since counts as
/// running: that is the safe answer for a caller that only acts on a process that is gone.
#[cfg(windows)]
pub fn pid_alive(pid: u32) -> bool {
    use winsafe::co::{ERROR, PROCESS};
    /// What `GetExitCodeProcess` says of a process that has not ended.
    const STILL_ACTIVE: u32 = 259;
    match winsafe::HPROCESS::OpenProcess(PROCESS::QUERY_LIMITED_INFORMATION, false, pid) {
        Ok(process) => process
            .GetExitCodeProcess()
            .map_or(true, |code| code == STILL_ACTIVE),
        // One that is not ours to open is still there.
        Err(e) => e == ERROR::ACCESS_DENIED,
    }
}

#[cfg(not(windows))]
pub fn pid_alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        // Without `kill` there is no telling.
        .map_or(true, |status| status.success())
}

/// On Unix the priority goes in the command line, see [`lowered`].
#[cfg(not(windows))]
pub fn lower(_command: &mut CommandWrap, _priority: ProcessPriority) {}

/// Receives each output line of a running command.
pub type LineSink = Arc<dyn Fn(&str) + Send + Sync>;

/// Receives the live view of a running command: its last [`LIVE_LINES`] lines, partial line
/// included, as one text. Called at most once per [`LIVE_INTERVAL`].
pub type LiveSink = Arc<dyn Fn(String) + Send + Sync>;

/// Lines of output the live view keeps; the card of a running call shows as many.
pub const LIVE_LINES: usize = 12;

/// The least time between two calls of a [`LiveSink`]: about twelve redraws a second.
pub const LIVE_INTERVAL: Duration = Duration::from_millis(80);

/// The tail of an output stream as a terminal would show it, in bounded memory: a `\r` takes the
/// line back to its start (a progress bar keeps its last state), a line that is not finished
/// is part of the view, and only the last `max` lines are kept.
#[derive(Debug)]
pub struct LiveTail {
    max: usize,
    lines: VecDeque<String>,
    current: String,
    chars: usize,
    /// A `\r` was seen and the next character other than `\n` starts the line over.
    returned: bool,
}

impl LiveTail {
    pub fn new(max: usize) -> Self {
        LiveTail {
            max,
            lines: VecDeque::new(),
            current: String::new(),
            chars: 0,
            returned: false,
        }
    }

    pub fn push(&mut self, chunk: &str) {
        for c in chunk.chars() {
            match c {
                '\r' => self.returned = true,
                '\n' => {
                    self.returned = false;
                    if self.lines.len() == self.max {
                        self.lines.pop_front();
                    }
                    self.lines.push_back(std::mem::take(&mut self.current));
                    self.chars = 0;
                }
                c => {
                    if std::mem::take(&mut self.returned) {
                        self.current.clear();
                        self.chars = 0;
                    }
                    if self.chars < MAX_LINE_CHARS {
                        self.current.push(c);
                        self.chars += 1;
                    }
                }
            }
        }
    }

    /// The kept lines and the one being written, joined by newlines; at most `max` lines.
    pub fn render(&self) -> String {
        let open = (!self.current.is_empty()).then_some(self.current.as_str());
        let all: Vec<&str> = self.lines.iter().map(String::as_str).chain(open).collect();
        all[all.len().saturating_sub(self.max)..].join("\n")
    }
}

pub struct RunOptions {
    pub cwd: PathBuf,
    /// Added to the inherited environment.
    pub env: Vec<(String, String)>,
    pub timeout: Option<Duration>,
    pub cancel: CancellationToken,
    /// Written to the child's stdin, which is then closed.
    pub stdin: Option<Vec<u8>>,
    /// Called with each output line as it arrives.
    pub on_line: Option<LineSink>,
    /// Called with the tail of the output while the command runs, see [`LiveSink`].
    pub on_live: Option<LiveSink>,
    /// Lines to keep from the start and the end of the output.
    pub keep: (usize, usize),
    /// The most characters kept of one line; the rest is cut.
    pub line_chars: usize,
    /// Bytes to keep of the start and of the end of the output, besides the line counts of `keep`.
    pub keep_bytes: (usize, usize),
    /// Cancelling this lets go of the command instead of ending it: [`run`] returns at once and
    /// hands the running process over in [`RunOutput::detached`].
    pub detach: Option<CancellationToken>,
    /// The operating-system priority the process and what it starts run at.
    pub priority: ProcessPriority,
}

impl RunOptions {
    pub fn new(cwd: PathBuf) -> Self {
        RunOptions {
            cwd,
            env: Vec::new(),
            timeout: None,
            cancel: CancellationToken::new(),
            stdin: None,
            on_line: None,
            on_live: None,
            keep: (100, 300),
            line_chars: MAX_LINE_CHARS,
            keep_bytes: (usize::MAX, usize::MAX),
            detach: None,
            priority: ProcessPriority::Normal,
        }
    }
}

#[derive(Debug)]
pub struct RunOutput {
    /// `None` when the process was killed.
    pub code: Option<i32>,
    /// stdout and stderr interleaved in arrival order.
    pub output: OutputBuffer,
    pub timed_out: bool,
    pub cancelled: bool,
    /// The process, still running, when the caller asked to let go of it.
    pub detached: Option<Detached>,
}

/// A command that was let go of while it ran.
pub struct Detached {
    /// The process tree; it dies when this is dropped.
    pub child: Box<dyn ChildWrapper>,
    /// Its output from here on, line by line.
    pub lines: mpsc::UnboundedReceiver<String>,
}

impl std::fmt::Debug for Detached {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Detached").field("pid", &self.child.id()).finish()
    }
}

/// The process whose death takes the processes started from now on with it (Unix), see
/// [`die_with`].
#[cfg(unix)]
static DIE_WITH: std::sync::OnceLock<u32> = std::sync::OnceLock::new();

/// Makes every process [`spawn_program`] starts from now on end when process `pid` is gone, even
/// when it was killed and could not clean up. Windows needs no call: a job closes with its owner
/// and kills what is in it.
pub fn die_with(pid: u32) {
    #[cfg(unix)]
    let _ = DIE_WITH.set(pid);
    #[cfg(not(unix))]
    let _ = pid;
}

/// Runs `program` behind a watcher that kills its process group once the process of [`die_with`]
/// is gone. There is no safe way to ask the kernel (`PR_SET_PDEATHSIG` needs `unsafe`), so a
/// shell polls once a second; the watcher ends with the program. It is started from a subshell
/// that ends at once, so it is not the program's child: a program that waits for all of its
/// children would otherwise wait for the watcher, which waits for the program. The watcher is
/// a shell of its own that is given two numbers, so that `pgrep -f` for the command does not
/// find it, and it ignores the hangup a closing terminal sends to the program's group.
/// Elsewhere than Unix, and without [`die_with`], both are returned as they are.
// shortcut: a polling shell, up to a second late; upgrade when a process must not outlive the host at all
pub fn following(program: PathBuf, args: Vec<String>) -> (PathBuf, Vec<String>) {
    #[cfg(unix)]
    if let Some(host) = DIE_WITH.get() {
        let watch = r#"while kill -0 "$1" 2>/dev/null && kill -0 "$2" 2>/dev/null; do sleep 1; done; kill -0 "$1" 2>/dev/null || kill -9 -"$2""#;
        let script = format!(
            "( trap '' HUP; exec /bin/sh -c '{watch}' azazel-watch {host} $$ </dev/null >/dev/null 2>&1 & ); exec \"$@\""
        );
        let mut wrapped = vec![
            "-c".to_string(),
            script,
            "azazel".to_string(),
            program.display().to_string(),
        ];
        wrapped.extend(args);
        return (PathBuf::from("/bin/sh"), wrapped);
    }
    (program, args)
}

/// Starts `script` in `shell` as the leader of its own process group (Unix) or job (Windows), so
/// the whole tree can be killed. Output pipes are captured; the tree dies if the handle is dropped.
pub fn spawn(
    shell: &Shell,
    script: &str,
    cwd: &Path,
    env: &[(String, String)],
    stdin: bool,
    priority: ProcessPriority,
) -> io::Result<Box<dyn ChildWrapper>> {
    spawn_program(&shell.program, &shell.args(script), cwd, env, stdin, priority)
}

/// The variable that proves a machine session to the hub. Every program azazel starts on a
/// session's behalf has it removed: those of `spawn_program` and `helper_command` (commands, MCP
/// and language servers, debug adapters, installers, git), the pty, formatters, checks, `gh`,
/// `ast-grep`, scans and scheme handlers. A program the user's own hook or extension spawns is
/// not covered.
pub const MACHINE_SECRET_ENV: &str = "AZAZEL_MACHINE_SECRET";

/// [`spawn`] for a program started with `args` instead of a shell running a script.
pub fn spawn_program(
    program: &Path,
    args: &[String],
    cwd: &Path,
    env: &[(String, String)],
    stdin: bool,
    priority: ProcessPriority,
) -> io::Result<Box<dyn ChildWrapper>> {
    let (program, args) = lowered(program, args, priority);
    let (program, args) = following(program, args);
    let mut command = CommandWrap::with_new(&program, |c| {
        c.args(&args)
            .current_dir(cwd)
            .env_remove(MACHINE_SECRET_ENV)
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdin(if stdin { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
    });
    lower(&mut command, priority);
    detach_from_terminal(&mut command);
    command.wrap(KillOnDrop);
    command.spawn()
}

/// Starts what `command` runs in a session of its own (Unix) or a job (Windows). On Unix that
/// leaves it without a controlling terminal: a program that opens `/dev/tty` itself (`ssh` and
/// `sudo` asking for a password, `git` asking for credentials) cannot read the user's keys from
/// under the UI, nor write its prompt into the input. It fails instead, as with nobody to answer.
/// On Windows it gets a console of its own that is not shown: one shared with the UI would let it
/// change the mode the UI reads its keys in.
pub fn detach_from_terminal(command: &mut CommandWrap) {
    #[cfg(unix)]
    command.wrap(process_wrap::tokio::ProcessSession);
    #[cfg(windows)]
    {
        use windows::Win32::System::Threading::CREATE_NO_WINDOW;
        command.wrap(process_wrap::tokio::CreationFlags(CREATE_NO_WINDOW));
        command.wrap(process_wrap::tokio::JobObject);
    }
}

/// A command for a helper program azazel starts itself: an MCP server, a language server, a debug
/// adapter, an installer, a Luau `azazel.exec`. Like agent commands it runs in a session of its
/// own with no terminal ([`detach_from_terminal`]), and it is stopped when its handle is dropped.
pub fn helper_command(
    program: impl AsRef<std::ffi::OsStr>,
    init: impl FnOnce(&mut tokio::process::Command),
) -> CommandWrap {
    let mut command = CommandWrap::with_new(program, init);
    // After `init`, so that nothing it sets brings the secret back.
    command.command_mut().env_remove(MACHINE_SECRET_ENV);
    detach_from_terminal(&mut command);
    command.wrap(KillOnDrop);
    command
}

/// Runs a [`helper_command`] to its end and collects what it printed, as `Command::output` does.
pub async fn helper_output(mut command: CommandWrap) -> std::io::Result<std::process::Output> {
    command
        .command_mut()
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let child = command.spawn()?;
    Box::into_pin(child.wait_with_output()).await
}

/// Environment that keeps programs an agent starts from asking for a password or credentials on
/// a terminal: nobody can answer there, and on Unix there is none (see [`detach_from_terminal`]).
pub fn no_prompts_env() -> Vec<(String, String)> {
    [
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GCM_INTERACTIVE", "never"),
        ("SSH_ASKPASS_REQUIRE", "never"),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_string(), value.to_string()))
    .collect()
}

/// Forwards the lines of `pipe` to `tx`. Ends at end of stream or when the receiver is gone.
pub fn pump_lines(pipe: impl AsyncRead + Unpin + Send + 'static, tx: mpsc::UnboundedSender<String>) {
    pump(pipe, tx, None);
}

/// [`pump_lines`] that also sends what it reads to `live` as it arrives, a line finished or
/// not, so that a program that prints a prompt or a progress bar can be watched.
fn pump(
    mut pipe: impl AsyncRead + Unpin + Send + 'static,
    tx: mpsc::UnboundedSender<String>,
    live: Option<mpsc::UnboundedSender<String>>,
) {
    tokio::spawn(async move {
        let mut buf = [0u8; 8192];
        let mut line = Vec::new();
        let mut split = Vec::new();
        let mut clipped = false;
        let send = |raw: &[u8], clipped: bool| {
            let text = String::from_utf8_lossy(raw);
            let line = text.trim_end_matches(['\n', '\r']);
            // A carriage return redraws a progress line; keep its final state.
            let line = line.rsplit('\r').next().unwrap_or(line);
            let line = if clipped {
                format!("{line}… [line truncated]")
            } else {
                line.to_string()
            };
            tx.send(line).is_ok()
        };
        loop {
            let n = match pipe.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            let chunk = &buf[..n];
            if let Some(live) = &live {
                split.extend_from_slice(chunk);
                let text = take_utf8(&mut split);
                if !text.is_empty() {
                    // The view may be gone (the command was let go of) while the lines go on.
                    let _ = live.send(text);
                }
            }
            for piece in chunk.split_inclusive(|byte| *byte == b'\n') {
                // A line is held only up to a limit: `grep` over a minified bundle prints one of
                // megabytes, and a stream without newlines would otherwise fill memory.
                let room = PUMP_LINE_BYTES.saturating_sub(line.len());
                // The newline ends the line and is not part of what is held.
                if piece
                    .strip_suffix(
                        b"
",
                    )
                    .unwrap_or(piece)
                    .len()
                    > room
                {
                    clipped = true;
                }
                line.extend_from_slice(&piece[..piece.len().min(room)]);
                if piece.ends_with(b"\n") {
                    if !send(&line, clipped) {
                        return;
                    }
                    line.clear();
                    clipped = false;
                }
            }
        }
        if !line.is_empty() {
            send(&line, clipped);
        }
    });
}

/// The text at the start of `pending`, leaving a character cut off at its end for the next read.
fn take_utf8(pending: &mut Vec<u8>) -> String {
    let cut = match std::str::from_utf8(pending) {
        Err(e) if e.error_len().is_none() => e.valid_up_to(),
        _ => pending.len(),
    };
    let text = String::from_utf8_lossy(&pending[..cut]).into_owned();
    pending.drain(..cut);
    text
}

/// How long output is drained after the shell itself has exited; a grandchild that inherited the
/// pipes could otherwise keep them open forever.
pub const DRAIN_AFTER_EXIT: Duration = Duration::from_millis(300);

/// Runs `script` to completion, or until the timeout or cancellation, killing the process tree in
/// the latter cases.
pub async fn run(shell: &Shell, script: &str, options: RunOptions) -> io::Result<RunOutput> {
    run_program(&shell.program, &shell.args(script), options).await
}

/// [`run`] for a program started with `args` instead of a shell running a script.
pub async fn run_program(program: &Path, args: &[String], options: RunOptions) -> io::Result<RunOutput> {
    let mut child = spawn_program(
        program,
        args,
        &options.cwd,
        &options.env,
        options.stdin.is_some(),
        options.priority,
    )?;
    if let Some(bytes) = options.stdin
        && let Some(mut stdin) = child.stdin().take()
    {
        tokio::spawn(async move {
            let _ = stdin.write_all(&bytes).await;
            let _ = stdin.shutdown().await;
        });
    }
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (live_tx, mut live_rx) = mpsc::unbounded_channel();
    let watched = options.on_live.is_some();
    if let Some(stdout) = child.stdout().take() {
        pump(stdout, tx.clone(), watched.then(|| live_tx.clone()));
    }
    if let Some(stderr) = child.stderr().take() {
        pump(stderr, tx.clone(), watched.then(|| live_tx.clone()));
    }
    drop((tx, live_tx));
    let mut tail = LiveTail::new(LIVE_LINES);
    let mut changed = false;
    let mut live_open = watched;
    let mut clock = tokio::time::interval(LIVE_INTERVAL);
    clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut output = OutputBuffer::new(options.keep.0, options.keep.1)
        .with_line_chars(options.line_chars)
        .with_byte_budget(options.keep_bytes.0, options.keep_bytes.1);
    let take = |line: String, output: &mut OutputBuffer| {
        if let Some(on_line) = &options.on_line {
            on_line(&line);
        }
        output.push(&line);
    };
    let deadline = async {
        match options.timeout {
            Some(timeout) => tokio::time::sleep(timeout).await,
            None => std::future::pending().await,
        }
    };
    tokio::pin!(deadline);

    let let_go = async {
        match &options.detach {
            Some(detach) => detach.cancelled().await,
            None => std::future::pending().await,
        }
    };
    tokio::pin!(let_go);

    let mut timed_out = false;
    let mut cancelled = false;
    let mut detached = false;
    let mut pipes_open = true;
    let status = loop {
        tokio::select! {
            line = rx.recv(), if pipes_open => match line {
                Some(line) => take(line, &mut output),
                None => pipes_open = false,
            },
            chunk = live_rx.recv(), if live_open => match chunk {
                Some(chunk) => {
                    tail.push(&chunk);
                    changed = true;
                }
                None => live_open = false,
            },
            _ = clock.tick(), if changed => {
                changed = false;
                if let Some(on_live) = &options.on_live {
                    on_live(tail.render());
                }
            }
            status = child.wait() => break status.ok(),
            _ = &mut deadline => {
                timed_out = true;
                break None;
            }
            _ = options.cancel.cancelled() => {
                cancelled = true;
                break None;
            }
            _ = &mut let_go => {
                detached = true;
                break None;
            }
        }
    };
    if detached {
        return Ok(RunOutput {
            code: None,
            output,
            timed_out: false,
            cancelled: false,
            detached: Some(Detached { child, lines: rx }),
        });
    }
    if timed_out || cancelled {
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
    if pipes_open {
        let drain = async {
            while let Some(line) = rx.recv().await {
                take(line, &mut output);
            }
        };
        let _ = tokio::time::timeout(DRAIN_AFTER_EXIT, drain).await;
    }
    // A command that exits before the select loop sees its last chunk would otherwise show the
    // card nothing: flush what the pumps already sent.
    if let Some(on_live) = &options.on_live {
        while let Ok(chunk) = live_rx.try_recv() {
            tail.push(&chunk);
            changed = true;
        }
        if changed {
            on_live(tail.render());
        }
    }
    // Whatever is still running in the group or job goes with the handle.
    let _ = child.start_kill();
    Ok(RunOutput {
        code: status.and_then(|s| s.code()),
        output,
        timed_out,
        cancelled,
        detached: None,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_push_guard_goes_to_sub_agents_only() {
        let env = super::AgentEnv::default();
        env.set(vec![("A".into(), "1".into())]);
        env.set_guard(vec![("GIT_CONFIG_COUNT".into(), "6".into())]);
        let names = |vars: Vec<(String, String)>| vars.into_iter().map(|(name, _)| name).collect::<Vec<_>>();
        assert_eq!(names(env.for_agent(0, Path::new("."))), ["A"]);
        assert_eq!(names(env.for_agent(1, Path::new("."))), ["A", "GIT_CONFIG_COUNT"]);
        assert_eq!(names(env.vars()), ["A", "GIT_CONFIG_COUNT"]);
    }

    use std::sync::Mutex;
    use std::time::Instant;

    use super::*;

    #[tokio::test]
    async fn a_helper_program_never_gets_the_machine_secret() {
        let shell = Shell::resolve("");
        let script = if shell.is_posix() {
            "echo \"[$AZAZEL_MACHINE_SECRET]\""
        } else {
            "Write-Output \"[$env:AZAZEL_MACHINE_SECRET]\""
        };
        let command = helper_command(&shell.program, |c| {
            c.args(shell.args(script)).env(MACHINE_SECRET_ENV, "secret");
        });
        let out = helper_output(command).await.unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "[]");
    }

    #[test]
    fn a_shell_path_is_quoted_as_a_literal() {
        let shell = |program: &str, kind| Shell {
            program: program.into(),
            kind,
        };
        let posix = shell("/opt/it's $HOME/`x`/bash", ShellKind::Bash).interactive_command_for(None);
        assert_eq!(posix, r"exec '/opt/it'\''s $HOME/`x`/bash' -i");
        let ps = shell(r"C:\it's $x\pwsh.exe", ShellKind::Pwsh).interactive_command_for(None);
        // A PowerShell on Unix keeps its own line, whatever `$SHELL` is.
        let pwsh = shell("/usr/bin/pwsh", ShellKind::Pwsh).interactive_command_for(Some("/bin/sh"));
        assert_eq!(pwsh, "& '/usr/bin/pwsh' -NoLogo");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir = tempfile::tempdir().unwrap();
            let exe = dir.path().join("it's zsh");
            std::fs::write(
                &exe,
                "#!/bin/sh
",
            )
            .unwrap();
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
            let got = shell("/bin/sh", ShellKind::Bash).interactive_command_for(exe.to_str());
            let quoted = exe.display().to_string().replace('\'', r"'\''");
            assert_eq!(got, format!("exec '{quoted}' -i"));
        }
        assert_eq!(ps, r"& 'C:\it''s $x\pwsh.exe' -NoLogo");
    }

    #[test]
    fn the_terminal_shell_is_the_users_when_it_is_an_absolute_executable() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("zsh");
        std::fs::write(&exe, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
            let plain = dir.path().join("plain");
            std::fs::write(&plain, "x").unwrap();
            assert_eq!(user_shell(plain.to_str()), None);
        }
        assert_eq!(user_shell(exe.to_str()), Some(exe));
        assert_eq!(user_shell(Some("zsh")), None);
        assert_eq!(user_shell(Some("")), None);
        assert_eq!(user_shell(None), None);
        assert_eq!(user_shell(dir.path().join("none").to_str()), None);
    }

    #[test]
    fn output_buffer_keeps_head_and_tail_and_counts_the_gap() {
        let mut buffer = OutputBuffer::new(2, 3);
        for i in 1..=10 {
            buffer.push(&format!("line {i}"));
        }
        assert_eq!(
            buffer.render(),
            "line 1\nline 2\n[… 5 lines omitted …]\nline 8\nline 9\nline 10"
        );
        assert_eq!(buffer.last(2), "line 9\nline 10");
        assert_eq!(buffer.lines(), 10);

        let mut small = OutputBuffer::new(2, 3);
        small.push("only");
        assert_eq!(small.render(), "only");
        let mut long = OutputBuffer::new(1, 0);
        long.push(&"x".repeat(5000));
        assert!(long.render().ends_with("… [line truncated]"));
    }

    #[test]
    fn output_buffer_byte_budget_bounds_memory_and_omitted_note_has_no_leading_blank() {
        let mut buffer = OutputBuffer::new(50_000, 50_000).with_byte_budget(1000, 3000);
        for i in 0..300_000 {
            buffer.push(&format!("line {i}"));
        }
        assert!(buffer.kept_bytes() < 5000, "{}", buffer.kept_bytes());
        assert_eq!(buffer.lines(), 300_000);
        assert!(buffer.render().contains("lines omitted"));
        assert!(buffer.render().ends_with("line 299999"));
        let mut none = OutputBuffer::new(0, 0);
        none.push("x");
        assert_eq!(none.render(), "[… 1 lines omitted …]");
    }

    #[tokio::test]
    async fn a_huge_single_line_is_clipped_while_it_is_read() {
        let shell = Shell::resolve("");
        let script = if shell.is_posix() {
            "yes xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx | head -c 20000000 | tr -d '\n'"
        } else {
            "[Console]::Out.Write(('x' * 20000000))"
        };
        let mut options = RunOptions::new(std::env::temp_dir());
        options.keep_bytes = SPILL_KEEP_BYTES;
        options.line_chars = SPILL_LINE_CHARS;
        let out = run(&shell, script, options).await.unwrap();
        assert!(
            out.output.kept_bytes() <= 5 * 1024 * 1024,
            "{}",
            out.output.kept_bytes()
        );
        assert!(out.output.render().ends_with("[line truncated]"));
    }

    #[tokio::test]
    async fn a_line_of_exactly_the_limit_is_not_marked_truncated() {
        for (extra, marked) in [(0, false), (1, true)] {
            let (mut writer, reader) = tokio::io::duplex(64 * 1024);
            let (tx, mut rx) = mpsc::unbounded_channel();
            pump_lines(reader, tx);
            tokio::spawn(async move {
                let mut data = vec![b'x'; PUMP_LINE_BYTES + extra];
                data.push(10);
                let _ = tokio::io::AsyncWriteExt::write_all(&mut writer, &data).await;
            });
            let line = rx.recv().await.unwrap();
            assert_eq!(line.ends_with("[line truncated]"), marked);
        }
    }

    #[test]
    fn omitted_counts_lines_in_neither_head_nor_tail() {
        let mut buffer = OutputBuffer::new(1, 1);
        for i in 0..5 {
            buffer.push(&format!("l{i}"));
        }
        assert_eq!(buffer.omitted(), 3);
    }

    #[test]
    fn a_bash_that_starts_wsl_is_not_the_shell() {
        for wsl in [
            r"C:\Windows\System32\bash.exe",
            r"C:\Users\me\AppData\Local\Microsoft\WindowsApps\bash.exe",
        ] {
            assert!(starts_wsl(Path::new(wsl)), "{wsl}");
        }
        for own in [
            r"C:\Program Files\Git\bin\bash.exe",
            r"C:\msys64\usr\bin\bash.exe",
        ] {
            assert!(!starts_wsl(Path::new(own)), "{own}");
        }
    }

    /// At every priority, since the priority and the console are set by the same flags.
    #[cfg(windows)]
    #[tokio::test]
    async fn an_agent_command_does_not_share_the_console_of_the_ui() {
        let program = which::which("powershell").unwrap();
        let script = "Add-Type -Namespace W -Name K -MemberDefinition '[DllImport(\"kernel32.dll\")] public static \
                      extern uint GetConsoleProcessList(uint[] list, uint count);'; $l = New-Object 'UInt32[]' 64; \
                      $n = [W.K]::GetConsoleProcessList($l, 64); $l[0..($n - 1)] -join ' '";
        let args = ["-NoProfile", "-NonInteractive", "-Command", script].map(String::from);
        for priority in [
            ProcessPriority::Normal,
            ProcessPriority::Low,
            ProcessPriority::Idle,
        ] {
            let mut options = RunOptions::new(std::env::temp_dir());
            options.priority = priority;
            let out = run_program(&program, &args, options)
                .await
                .unwrap()
                .output
                .render();
            let pids: Vec<u32> = out.split_whitespace().map(|pid| pid.parse().unwrap()).collect();
            assert!(!pids.is_empty(), "no console at {priority:?}");
            assert!(
                !pids.contains(&std::process::id()),
                "shared at {priority:?}: {out}"
            );
        }
    }

    #[tokio::test]
    async fn bash_receives_the_script_as_it_was_written() {
        let shell = Shell::resolve("");
        if shell.kind != ShellKind::Bash {
            return;
        }
        let printed = async |script: &str| {
            let options = RunOptions::new(std::env::temp_dir());
            run(&shell, script, options).await.unwrap().output.render()
        };
        for text in [
            r"one \n two \\n three \\\n four \\\\n",
            r#"before a quote \" \\" \\\" and "plain""#,
            r"\\server\share",
            r"at the end \\",
            r"nospace\\n",
            r"*.[a-z]?\\*",
        ] {
            assert_eq!(printed(&format!("printf %s '{text}'")).await, text);
            // The same command without a space of its own, which is quoted differently.
            assert_eq!(printed(&format!("{{printf,%s,'{text}'}}")).await, text);
        }
        // Backslashes that end the script: an escaped one.
        assert_eq!(printed("printf %s end\\\\").await, "end\\");
    }

    #[tokio::test]
    async fn run_merges_output_reports_exit_code_and_streams_lines() {
        let shell = Shell::resolve("");
        let script = if shell.is_posix() {
            "echo out; echo err 1>&2; exit 3"
        } else {
            "Write-Output out; [Console]::Error.WriteLine('err'); exit 3"
        };
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        let mut options = RunOptions::new(std::env::temp_dir());
        options.on_line = Some(Arc::new(move |line| sink.lock().unwrap().push(line.to_string())));
        let result = run(&shell, script, options).await.unwrap();
        assert_eq!(result.code, Some(3));
        let mut lines = seen.lock().unwrap().clone();
        lines.sort();
        assert_eq!(lines, ["err", "out"]);
        assert!(result.output.render().contains("out") && result.output.render().contains("err"));
        assert!(!result.timed_out && !result.cancelled);
    }

    #[test]
    fn the_live_tail_follows_a_terminal_in_bounded_memory() {
        let mut tail = LiveTail::new(3);
        tail.push("a\nb\nc\nd\npart");
        assert_eq!(tail.render(), "c\nd\npart");
        // A carriage return starts the line over; CRLF is only a line end.
        let mut bar = LiveTail::new(3);
        bar.push("10%\r50%\r100%\r\nnext\r\n");
        assert_eq!(bar.render(), "100%\nnext");
        let mut half = LiveTail::new(3);
        half.push("one\r");
        half.push("two");
        assert_eq!(half.render(), "two");
        // A line is cut at MAX_LINE_CHARS.
        let mut long = LiveTail::new(2);
        long.push(&"x".repeat(MAX_LINE_CHARS + 500));
        assert_eq!(long.render().chars().count(), MAX_LINE_CHARS);
    }

    #[test]
    fn a_character_cut_between_reads_is_kept_for_the_next_one() {
        let bytes = "é→".as_bytes();
        let mut pending = bytes[..3].to_vec();
        assert_eq!(take_utf8(&mut pending), "é");
        assert_eq!(pending.len(), 1);
        pending.extend_from_slice(&bytes[3..]);
        assert_eq!(take_utf8(&mut pending), "→");
        assert!(pending.is_empty());
        let mut broken = vec![b'a', 0xFF, b'b'];
        assert_eq!(take_utf8(&mut broken), "a\u{FFFD}b");
    }

    /// A command that prints `first` without ending the line, waits until the file `go` exists
    /// and then prints `second`.
    fn stalls_after_first(shell: &Shell) -> &'static str {
        if shell.is_posix() {
            "printf first; while [ ! -f go ]; do sleep 0.05; done; echo; echo second"
        } else {
            "[Console]::Out.Write('first'); while (-not (Test-Path go)) { Start-Sleep -Milliseconds 50 }; Write-Output ''; Write-Output second"
        }
    }

    #[tokio::test]
    async fn the_live_view_shows_a_partial_line_while_the_command_waits_and_the_result_is_unchanged() {
        let shell = Shell::resolve("");
        let dir = tempfile::tempdir().unwrap();
        let views = Arc::new(Mutex::new(Vec::new()));
        let (seen, go) = (views.clone(), dir.path().join("go"));
        let mut options = RunOptions::new(dir.path().to_path_buf());
        options.timeout = Some(Duration::from_secs(30));
        options.on_live = Some(Arc::new(move |view| {
            // Only a view that arrived while the command still waits lets it go on.
            if view.trim_end() == "first" {
                let _ = std::fs::write(&go, "");
            }
            seen.lock().unwrap().push(view);
        }));
        let result = run(&shell, stalls_after_first(&shell), options).await.unwrap();
        assert_eq!(result.code, Some(0));
        assert_eq!(result.output.render(), "first\nsecond");
        let views = views.lock().unwrap();
        assert_eq!(views.first().map(|view| view.trim_end()), Some("first"));
    }

    #[tokio::test]
    async fn timeout_and_cancel_kill_the_process_promptly() {
        let shell = Shell::resolve("");
        let script = if shell.is_posix() {
            "echo started; sleep 60"
        } else {
            "Write-Output started; Start-Sleep 60"
        };

        let started = Instant::now();
        let mut options = RunOptions::new(std::env::temp_dir());
        options.timeout = Some(Duration::from_millis(1500));
        let result = run(&shell, script, options).await.unwrap();
        assert!(result.timed_out && result.code.is_none());
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(result.output.render(), "started");

        let started = Instant::now();
        let options = RunOptions::new(std::env::temp_dir());
        let cancel = options.cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            cancel.cancel();
        });
        let result = run(&shell, script, options).await.unwrap();
        assert!(result.cancelled);
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn build_jobs_are_half_the_cores_unless_the_environment_or_the_setting_says_otherwise() {
        let none = |_: &str| false;
        let value = |vars: &[(String, String)], name: &str| {
            vars.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone())
        };
        let half = build_jobs_env("half", 16, &none);
        assert_eq!(value(&half, "CARGO_BUILD_JOBS").as_deref(), Some("8"));
        assert_eq!(value(&half, "MAKEFLAGS").as_deref(), Some("-j8"));
        assert_eq!(value(&half, "CMAKE_BUILD_PARALLEL_LEVEL").as_deref(), Some("8"));
        assert_eq!(
            value(&build_jobs_env("half", 1, &none), "CARGO_BUILD_JOBS").as_deref(),
            Some("2")
        );
        assert_eq!(
            value(&build_jobs_env("3", 16, &none), "CARGO_BUILD_JOBS").as_deref(),
            Some("3")
        );
        assert!(build_jobs_env("all", 16, &none).is_empty());
        // What the user's environment sets stays theirs; the rest is still filled in.
        let set = |name: &str| name == "CARGO_BUILD_JOBS";
        let partial = build_jobs_env("half", 16, &set);
        assert_eq!(value(&partial, "CARGO_BUILD_JOBS"), None);
        assert_eq!(value(&partial, "MAKEFLAGS").as_deref(), Some("-j8"));
    }

    fn worktree_of(main: &Path) -> PathBuf {
        let dir = main.join(".azazel").join("worktrees").join("coder-1");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        dir
    }

    #[test]
    fn a_worktree_agent_builds_into_the_main_checkouts_target_unless_told_otherwise() {
        let main = tempfile::tempdir().unwrap();
        std::fs::write(
            main.path().join("Cargo.toml"),
            "[package]
",
        )
        .unwrap();
        let dir = worktree_of(main.path());
        let deeper = dir.join("src");
        // Whatever the caller exports, as if nothing were set.
        let none = |_: &str| false;
        let env = AgentEnv::default();
        env.set_worktree_target(WorktreeTarget::Shared, false);
        let target = main.path().join("target").display().to_string();
        let found = |vars: Vec<(String, String)>| {
            vars.into_iter()
                .find(|(n, _)| n == "CARGO_TARGET_DIR")
                .map(|(_, v)| v)
        };
        assert_eq!(found(env.for_agent_with(1, &deeper, &none)), Some(target.clone()));
        assert_eq!(found(env.vars_in_with(Some(&dir), &none)), Some(target));
        // The main checkout itself, and a project that is not Cargo's, keep their own.
        assert_eq!(found(env.for_agent_with(1, main.path(), &none)), None);
        let other = tempfile::tempdir().unwrap();
        assert_eq!(
            found(env.for_agent_with(1, &worktree_of(other.path()), &none)),
            None
        );
        env.set_worktree_target(WorktreeTarget::Own, true);
        assert_eq!(found(env.for_agent_with(1, &dir, &none)), None);
    }

    #[test]
    fn a_worktree_builds_into_its_own_target_by_default() {
        let main = tempfile::tempdir().unwrap();
        std::fs::write(main.path().join("Cargo.toml"), "[package]\n").unwrap();
        let dir = worktree_of(main.path());
        assert_eq!(WorktreeTarget::default(), WorktreeTarget::Own);
        let env = AgentEnv::default();
        assert!(
            env.for_agent_with(1, &dir, &|_| false)
                .iter()
                .all(|(n, _)| n != "CARGO_TARGET_DIR")
        );
    }

    #[test]
    fn sccache_is_used_only_when_it_is_installed() {
        let main = tempfile::tempdir().unwrap();
        std::fs::write(
            main.path().join("Cargo.toml"),
            "[package]
",
        )
        .unwrap();
        let dir = worktree_of(main.path());
        let env = AgentEnv::default();
        let wrapper = |env: &AgentEnv| {
            env.build_cache(Some(&dir), &|_| false)
                .into_iter()
                .find(|(n, _)| n == "RUSTC_WRAPPER")
        };
        env.set_worktree_target(WorktreeTarget::Sccache, false);
        assert_eq!(wrapper(&env), None);
        env.set_worktree_target(WorktreeTarget::Sccache, true);
        assert_eq!(
            wrapper(&env),
            Some(("RUSTC_WRAPPER".to_string(), "sccache".to_string()))
        );
        assert!(
            env.build_cache(Some(&dir), &|name| name == "RUSTC_WRAPPER")
                .is_empty()
        );
    }

    /// The priority the process `script` runs in reports for itself, or `None` where this machine
    /// has no way to ask.
    async fn own_priority(priority: ProcessPriority) -> Option<String> {
        let (shell, script) = if cfg!(windows) {
            let shell = ["pwsh", "powershell"].iter().find_map(|name| {
                which::which(name).ok().map(|program| Shell {
                    program,
                    kind: if *name == "pwsh" {
                        ShellKind::Pwsh
                    } else {
                        ShellKind::PowerShell
                    },
                })
            })?;
            (shell, "(Get-Process -Id $PID).PriorityClass")
        } else {
            // BSD `nice` without a program prints its usage, not the value: ask `ps`.
            which::which("ps").ok()?;
            (Shell::resolve(""), "ps -o nice= -p $$")
        };
        let mut options = RunOptions::new(std::env::temp_dir());
        options.priority = priority;
        let result = run(&shell, script, options).await.ok()?;
        Some(result.output.render().trim().to_string())
    }

    /// A program an agent starts must not share the user's terminal: one that opens `/dev/tty`
    /// (ssh asking for a password) would read the keys meant for the UI and write into its input.
    /// `ps` has no `sid` on macOS, so a session leader is checked as the leader of its process group.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_agent_command_leads_a_session_of_its_own_with_no_terminal() {
        let shell = Shell::resolve("");
        let script = "[ \"$(ps -o pgid= -p $$ | tr -d ' ')\" = \"$$\" ] && echo leader; (: < /dev/tty) 2>/dev/null && echo tty || echo none";
        let mut options = RunOptions::new(std::env::temp_dir());
        options.priority = ProcessPriority::Normal;
        let result = run(&shell, script, options).await.unwrap();
        assert_eq!(result.output.render().trim(), "leader\nnone");
    }

    #[tokio::test]
    async fn a_lowered_process_runs_at_the_priority_the_setting_names() {
        // `normal` keeps whatever the test runner runs at (CI runners are often lowered
        // already), so the lowered levels are compared with it.
        let Some(normal) = own_priority(ProcessPriority::Normal).await else {
            return;
        };
        let (low, idle) = if cfg!(windows) {
            ("BelowNormal".to_string(), "Idle".to_string())
        } else {
            // `nice -n` adds to the runner's own value, which may be negative (macOS CI: -10).
            let base: i32 = normal.parse().unwrap_or(0);
            // macOS allows 20 where Linux stops at 19.
            let max = if cfg!(target_os = "macos") { 20 } else { 19 };
            ((base + 10).min(max).to_string(), (base + 19).min(max).to_string())
        };
        for (priority, wanted) in [(ProcessPriority::Low, low), (ProcessPriority::Idle, idle)] {
            let Some(got) = own_priority(priority).await else {
                return;
            };
            assert_eq!(got, wanted, "{priority} (normal here: {normal})");
        }
    }
}
