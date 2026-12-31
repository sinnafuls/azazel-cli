//! `shell` runs commands; `job` manages the ones started in the background. A command that
//! needs a terminal is started in one (see [`crate::pty`]).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use azazel_agent::{Access, Tool, ToolCtx, ToolOutput};
use azazel_core::config::ProcessPriority;
use azazel_core::hooks::Wake;
use azazel_core::process::{
    AgentEnv, DRAIN_AFTER_EXIT, Detached, OutputBuffer, RunOptions, Shell, pump_lines, run, spawn,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::pty::{self, Terminals};
use crate::util::{parse_input, resolve_path};

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Lines kept per background job.
const JOB_TAIL_LINES: usize = 2000;
const DEFAULT_JOB_TAIL: usize = 100;
/// How many ended jobs are kept, each with its output.
const KEPT_JOBS: usize = 50;
/// How many ended jobs nobody has been told about are kept beside those.
const KEPT_UNREAD_JOBS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JobState {
    Running,
    Exited(Option<i32>),
    Killed,
    /// A job that is not a process (a background script) has ended.
    Ended(TaskEnd),
}

/// How a job that is not a process ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskEnd {
    Finished,
    Failed,
    TimedOut,
    Killed,
}

struct Job {
    /// The agent the job belongs to; its jobs end with it.
    agent: Option<String>,
    command: String,
    started: Instant,
    /// Set when the job ends, before `state` says so.
    ended: Arc<OnceLock<Instant>>,
    output: Arc<Mutex<OutputBuffer>>,
    state: Arc<Mutex<JobState>>,
    kill: CancellationToken,
    /// What a running job that is not a process waits for the user to answer, when it does.
    waiting: Arc<Mutex<Option<String>>>,
    /// Whether an agent or the user has been told how the job ended. A script tells its agent
    /// itself, before it counts as ended.
    reported: bool,
}

impl Job {
    fn running(&self) -> bool {
        *locked(&self.state) == JobState::Running
    }
}

/// Background processes of one session. Dropping it kills them all.
#[derive(Default)]
pub struct Jobs {
    next: AtomicU64,
    next_task: AtomicU64,
    jobs: Mutex<BTreeMap<String, Job>>,
    /// The ids of the ended jobs that are no longer kept.
    dropped: Mutex<BTreeSet<String>>,
}

impl Jobs {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn start(
        &self,
        shell: &Shell,
        command: &str,
        cwd: &Path,
        env: &[(String, String)],
        priority: ProcessPriority,
    ) -> std::io::Result<String> {
        let mut child = spawn(shell, command, cwd, env, false, priority)?;
        let (tx, rx) = mpsc::unbounded_channel();
        if let Some(stdout) = child.stdout().take() {
            pump_lines(stdout, tx.clone());
        }
        if let Some(stderr) = child.stderr().take() {
            pump_lines(stderr, tx);
        }
        let output = OutputBuffer::new(0, JOB_TAIL_LINES);
        let running = Detached { child, lines: rx };
        Ok(self.track(command, Instant::now(), running, output))
    }

    /// Takes over a command that was started in the foreground and let go of while it ran. It
    /// becomes a job like any other, with the output it has produced so far; the process is the
    /// same one, never a new start.
    pub fn adopt(
        &self,
        command: &str,
        started: Instant,
        so_far: &OutputBuffer,
        detached: Detached,
    ) -> String {
        let mut output = OutputBuffer::new(0, JOB_TAIL_LINES);
        for line in so_far.render().lines() {
            output.push(line);
        }
        self.track(command, started, detached, output)
    }

    /// Records a running process as a job: collects its output and watches for its end.
    fn track(&self, command: &str, started: Instant, running: Detached, output: OutputBuffer) -> String {
        let Detached {
            mut child,
            lines: mut rx,
        } = running;
        let id = format!("job-{}", self.next.fetch_add(1, Ordering::Relaxed) + 1);
        let output = Arc::new(Mutex::new(output));
        let state = Arc::new(Mutex::new(JobState::Running));
        let kill = CancellationToken::new();
        let ended_at = Arc::new(OnceLock::new());
        let sink = output.clone();
        let mut collector = tokio::spawn(async move {
            while let Some(line) = rx.recv().await {
                locked(&sink).push(&line);
            }
        });
        let (task_state, task_kill, task_ended) = (state.clone(), kill.clone(), ended_at.clone());
        tokio::spawn(async move {
            let ended = tokio::select! {
                status = child.wait() => JobState::Exited(status.ok().and_then(|s| s.code())),
                _ = task_kill.cancelled() => {
                    let _ = child.start_kill();
                    let _ = child.wait().await;
                    JobState::Killed
                }
            };
            // Whatever the command left running in its group ends with it, as in the foreground.
            // Right after the wait: a group with members keeps its id from being given out again,
            // and an empty one has had no time to see it reused.
            let _ = child.start_kill();
            // The job counts as ended once its output is in. Bounded: a process that left the group
            // can keep the pipes open, and what it prints is still collected afterwards.
            let _ = tokio::time::timeout(DRAIN_AFTER_EXIT, &mut collector).await;
            let _ = task_ended.set(Instant::now());
            *locked(&task_state) = ended;
        });

        self.insert(
            id.clone(),
            Job {
                agent: None,
                command: command.to_string(),
                started,
                ended: ended_at,
                output,
                state,
                kill,
                waiting: Arc::default(),
                reported: false,
            },
        );
        id
    }

    /// Records a job that is not a process, such as a background script, as `<prefix>-N`. What
    /// it appends to the handle is its output; cancelling the handle's token is `kill`.
    pub fn start_task(&self, prefix: &str, agent: &str, label: &str) -> TaskHandle {
        let id = format!("{prefix}-{}", self.next_task.fetch_add(1, Ordering::Relaxed) + 1);
        let handle = TaskHandle {
            id: id.clone(),
            output: Arc::new(Mutex::new(OutputBuffer::new(0, JOB_TAIL_LINES))),
            state: Arc::new(Mutex::new(JobState::Running)),
            kill: CancellationToken::new(),
            waiting: Arc::default(),
            ended: Arc::default(),
        };
        self.insert(
            id,
            Job {
                agent: Some(agent.to_string()),
                command: label.to_string(),
                started: Instant::now(),
                ended: handle.ended.clone(),
                output: handle.output.clone(),
                state: handle.state.clone(),
                kill: handle.kill.clone(),
                waiting: handle.waiting.clone(),
                reported: true,
            },
        );
        handle
    }

    /// Records a job and drops those that ended longest ago over [`KEPT_JOBS`], and over
    /// [`KEPT_UNREAD_JOBS`] among those whose end nobody has been told; never one that runs.
    fn insert(&self, id: String, job: Job) {
        let mut jobs = locked(&self.jobs);
        jobs.insert(id, job);
        for (reported, kept) in [(true, KEPT_JOBS), (false, KEPT_UNREAD_JOBS)] {
            let mut ended: Vec<(Option<Instant>, String)> = jobs
                .iter()
                .filter(|(_, job)| job.reported == reported && !job.running())
                .map(|(id, job)| (job.ended.get().copied(), id.clone()))
                .collect();
            ended.sort();
            let over = ended.len().saturating_sub(kept);
            for (_, id) in ended.into_iter().take(over) {
                jobs.remove(&id);
                locked(&self.dropped).insert(id);
            }
        }
    }

    /// Why there is no job named `id`.
    fn missing(&self, id: &str) -> String {
        if locked(&self.dropped).contains(id) {
            format!("`{id}` is gone: only the last {KEPT_JOBS} ended jobs are kept, with their output")
        } else {
            format!("no job named `{id}`")
        }
    }

    fn describe(job: &Job) -> String {
        match *locked(&job.state) {
            JobState::Ended(TaskEnd::Finished) => "finished".to_string(),
            JobState::Ended(TaskEnd::Failed) => "failed".to_string(),
            JobState::Ended(TaskEnd::TimedOut) => "timed out".to_string(),
            JobState::Ended(TaskEnd::Killed) => "killed".to_string(),
            JobState::Running => {
                let running = job.started.elapsed().as_secs();
                match &*locked(&job.waiting) {
                    Some(what) => format!("waiting for {what} (running for {running}s)"),
                    None => format!("running for {running}s"),
                }
            }
            JobState::Exited(Some(code)) => format!("exited with code {code}"),
            JobState::Exited(None) => "killed by a signal".to_string(),
            JobState::Killed => "killed".to_string(),
        }
    }

    /// The last `tail` output lines and the job's state.
    pub fn output(&self, id: &str, tail: usize) -> Option<String> {
        let mut jobs = locked(&self.jobs);
        let job = jobs.get_mut(id)?;
        job.reported |= !job.running();
        // The state first: an ended job has its output in, so none can be missing from the text.
        let status = Self::describe(job);
        let text = locked(&job.output).last(tail);
        Some(if text.is_empty() {
            format!("(no output)\n[{id}: {status}]")
        } else {
            format!("{text}\n[{id}: {status}]")
        })
    }

    /// False when there is no such job.
    pub fn kill(&self, id: &str) -> bool {
        match locked(&self.jobs).get_mut(id) {
            Some(job) => {
                job.kill.cancel();
                // Whoever asked knows how it ends.
                job.reported = true;
                true
            }
            None => false,
        }
    }

    /// One line per job: `id  state  command`.
    pub fn list(&self) -> Vec<String> {
        locked(&self.jobs)
            .iter_mut()
            .map(|(id, job)| {
                job.reported |= !job.running();
                format!("{id}  {}  {}", Self::describe(job), job.command)
            })
            .collect()
    }

    /// Every job with its state, for a picker.
    pub fn entries(&self) -> Vec<JobEntry> {
        locked(&self.jobs)
            .iter()
            .map(|(id, job)| JobEntry {
                id: id.clone(),
                state: Self::describe(job),
                command: job.command.clone(),
                running: *locked(&job.state) == JobState::Running,
            })
            .collect()
    }

    pub fn kill_all(&self) {
        for job in locked(&self.jobs).values() {
            job.kill.cancel();
        }
    }

    /// How many jobs that are not processes (background scripts) are still running. Each of them
    /// wakes its agent when it ends.
    pub fn running_tasks(&self) -> usize {
        locked(&self.jobs)
            .values()
            .filter(|job| job.agent.is_some() && *locked(&job.state) == JobState::Running)
            .count()
    }

    /// Stops the jobs that belong to `agent`, which has ended.
    pub fn kill_agent(&self, agent: &str) {
        for job in locked(&self.jobs).values() {
            if job.agent.as_deref() == Some(agent) {
                job.kill.cancel();
            }
        }
    }
}

/// The running side of a job that is not a process: what the code behind it reports.
#[derive(Clone)]
pub struct TaskHandle {
    id: String,
    output: Arc<Mutex<OutputBuffer>>,
    state: Arc<Mutex<JobState>>,
    kill: CancellationToken,
    waiting: Arc<Mutex<Option<String>>>,
    ended: Arc<OnceLock<Instant>>,
}

impl TaskHandle {
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Cancelled by `job kill`, by the end of the agent the job belongs to, and by the end of
    /// the session.
    pub fn token(&self) -> CancellationToken {
        self.kill.clone()
    }

    /// Adds `text`, line by line, to what `job output` shows.
    pub fn append(&self, text: &str) {
        let mut output = locked(&self.output);
        for line in text.lines() {
            output.push(line);
        }
    }

    /// Shows the job as waiting for the user (`approval of write`), or as running again.
    pub fn set_waiting(&self, what: Option<String>) {
        *locked(&self.waiting) = what;
    }

    /// Records how the job ended; the first end counts.
    pub fn finish(&self, end: TaskEnd) {
        let mut state = locked(&self.state);
        if *state == JobState::Running {
            let _ = self.ended.set(Instant::now());
            *state = JobState::Ended(end);
        }
    }
}

impl Drop for Jobs {
    fn drop(&mut self) {
        self.kill_all();
    }
}

/// One background job as a picker shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobEntry {
    pub id: String,
    /// `running for 12s`, `exited with code 0`, `killed`.
    pub state: String,
    pub command: String,
    pub running: bool,
}

/// The commands agents are waiting on right now, by tool call, so that the person at the
/// terminal can move one to the background instead of waiting for it or losing it.
#[derive(Default)]
pub struct Foreground {
    runs: Mutex<BTreeMap<String, (String, CancellationToken)>>,
}

impl Foreground {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a command about to run for `call_id`; cancelling the returned token lets go of it.
    fn begin(&self, call_id: &str, command: &str) -> CancellationToken {
        let detach = CancellationToken::new();
        locked(&self.runs).insert(call_id.to_string(), (command.to_string(), detach.clone()));
        detach
    }

    fn end(&self, call_id: &str) {
        locked(&self.runs).remove(call_id);
    }

    /// The commands running in the foreground as `(tool call id, command)`.
    pub fn running(&self) -> Vec<(String, String)> {
        locked(&self.runs)
            .iter()
            .map(|(call_id, (command, _))| (call_id.clone(), command.clone()))
            .collect()
    }

    /// Asks the command of this tool call to go on as a background job. Its `shell` call then
    /// returns at once with the job's id. False when no such command is running.
    pub fn background(&self, call_id: &str) -> bool {
        match locked(&self.runs).get(call_id) {
            Some((_, detach)) => {
                detach.cancel();
                true
            }
            None => false,
        }
    }
}

pub struct ShellTool {
    shell: Shell,
    default_timeout: Duration,
    jobs: Arc<Jobs>,
    env: Arc<AgentEnv>,
    foreground: Arc<Foreground>,
    terminals: Arc<Terminals>,
    description: String,
}

impl ShellTool {
    pub fn new(
        shell: Shell,
        default_timeout: Duration,
        jobs: Arc<Jobs>,
        env: Arc<AgentEnv>,
        foreground: Arc<Foreground>,
        terminals: Arc<Terminals>,
    ) -> Self {
        let description = format!(
            "Run a command in {} on {}. stdout and stderr are returned together, followed by the exit \
             code; long output is cut in the middle, with a note that names the lines left out and the artifact that holds all of it. The default timeout is {} seconds \
             (`timeout_secs` overrides it). Set `background` to true for servers and other long-running \
             processes, then use the `job` tool to read their output or stop them. Set `interactive` to \
             true for a program that asks questions, waits for keys or draws a screen (an editor, a \
             REPL, an installer, `git rebase -i`): it runs in a real terminal the user sees, the call \
             returns its first screen and a terminal id at once, and the `pty` tool reads the screen, \
             types into it and stops it. With `wake_on_exit` you need not watch it: you get a message \
             with its last screen and its saved log when it ends. Prefer the dedicated read, edit, \
             glob and grep tools over shell equivalents.",
            shell.name(),
            std::env::consts::OS,
            default_timeout.as_secs()
        );
        ShellTool {
            shell,
            default_timeout,
            jobs,
            env,
            foreground,
            terminals,
            description,
        }
    }
}

#[derive(Deserialize)]
struct ShellInput {
    command: String,
    cwd: Option<String>,
    timeout_secs: Option<u64>,
    #[serde(default)]
    background: bool,
    #[serde(default)]
    interactive: bool,
    #[serde(default)]
    wake_on_exit: bool,
}

#[async_trait]
impl Tool for ShellTool {
    fn name(&self) -> &str {
        "shell"
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "command": {"type": "string"},
                "cwd": {"type": "string", "description": "Directory to run in; defaults to the working directory"},
                "timeout_secs": {"type": "integer", "minimum": 1},
                "background": {"type": "boolean", "description": "Start it and return a job id at once"},
                "interactive": {"type": "boolean", "description": "Run it in a real terminal, for a program that asks questions or draws a screen; returns a terminal id for the pty tool"},
                "wake_on_exit": {"type": "boolean", "description": "With interactive: do not watch it; a message with its last screen and log reaches you when it ends"},
                "description": {"type": "string", "description": "A few words on what this command does"}
            },
            "required": ["command"]
        })
    }

    fn access(&self, _: &Value) -> Access {
        Access::Exec
    }

    fn subjects(&self, input: &Value) -> Vec<String> {
        input
            .get("command")
            .and_then(Value::as_str)
            .map(str::to_string)
            .into_iter()
            .collect()
    }

    async fn call(&self, input: Value, ctx: &ToolCtx) -> ToolOutput {
        let input: ShellInput = match parse_input(input) {
            Ok(input) => input,
            Err(error) => return error,
        };
        let cwd = match &input.cwd {
            Some(dir) => resolve_path(&ctx.cwd, dir),
            None => ctx.cwd.clone(),
        };
        if !cwd.is_dir() {
            return ToolOutput::error(format!("{} is not a directory", cwd.display()));
        }
        let mut env = self.env.for_agent(ctx.agent.depth, &cwd);
        // A Python program writes to a pipe in blocks unless told otherwise, and the card of the
        // running call would stay empty until the block fills or the program ends.
        env.push(("PYTHONUNBUFFERED".to_string(), "1".to_string()));
        if input.interactive {
            return self.interactive(&input, &cwd, &env, ctx).await;
        }
        if input.wake_on_exit {
            return ToolOutput::error("`wake_on_exit` goes with `interactive: true`");
        }
        if input.background {
            return match self
                .jobs
                .start(&self.shell, &input.command, &cwd, &env, self.env.priority())
            {
                Ok(id) => ToolOutput::text(format!(
                    "started {id} in the background; use the job tool to read its output or stop it"
                ))
                .with_details(json!({"job_id": id})),
                Err(e) => ToolOutput::error(format!("could not start {}: {e}", self.shell.name())),
            };
        }
        let timeout = input
            .timeout_secs
            .map(Duration::from_secs)
            .unwrap_or(self.default_timeout);
        let update = ctx.update.clone();
        let mut options = RunOptions::new(cwd);
        options.env = env;
        options.priority = self.env.priority();
        options.timeout = Some(timeout);
        // The agent cuts the result once, to its size limit, and saves the whole text; cutting
        // here too would lose lines that the saved copy is meant to hold.
        // shortcut: output past the byte budgets is dropped here, so the saved copy lacks it too; upgrade when output is spooled to the artifact file as it arrives
        options.keep = (50_000, 50_000);
        options.keep_bytes = azazel_core::process::SPILL_KEEP_BYTES;
        options.line_chars = azazel_core::process::SPILL_LINE_CHARS;
        options.cancel = ctx.cancel.clone();
        options.on_live = Some(Arc::new(move |tail| update.replace(tail)));
        options.detach = Some(self.foreground.begin(&ctx.call_id, &input.command));
        let started = Instant::now();
        let result = run(&self.shell, &input.command, options).await;
        self.foreground.end(&ctx.call_id);
        let mut result = match result {
            Ok(result) => result,
            Err(e) => return ToolOutput::error(format!("could not start {}: {e}", self.shell.name())),
        };
        if let Some(detached) = result.detached.take() {
            let id = self.jobs.adopt(&input.command, started, &result.output, detached);
            return ToolOutput::text(format!(
                "moved to the background as {id}; use the job tool to read its output or stop it"
            ))
            .with_details(json!({"job_id": id}));
        }
        let mut text = result.output.render();
        if text.is_empty() {
            text.push_str("(no output)");
        }
        let (status, failed) = if result.timed_out {
            (
                format!(
                    "timed out after {} seconds; the process tree was killed",
                    timeout.as_secs()
                ),
                true,
            )
        } else if result.cancelled {
            ("aborted; the process tree was killed".to_string(), true)
        } else {
            match result.code {
                Some(code) => (format!("exit code: {code}"), false),
                None => ("killed by a signal".to_string(), true),
            }
        };
        let dropped = result.output.omitted();
        let status = if dropped > 0 {
            format!("{status}; {dropped} lines were dropped and are not saved")
        } else {
            status
        };
        ToolOutput {
            content: vec![azazel_ai::Block::text(format!("{text}\n{status}"))],
            is_error: failed,
            details: None,
        }
        .with_details(json!({"exit_code": result.code, "timed_out": result.timed_out}))
    }
}

impl ShellTool {
    /// Starts the command in a terminal and returns its first screen.
    async fn interactive(
        &self,
        input: &ShellInput,
        cwd: &Path,
        env: &[(String, String)],
        ctx: &ToolCtx,
    ) -> ToolOutput {
        if input.background {
            return ToolOutput::error(
                "`interactive` and `background` do not go together: a program in a terminal goes on \
                 after the call returns anyway",
            );
        }
        // Only the lead can be given a message between its turns.
        let wake = ctx.services.get::<Wake>().filter(|_| ctx.agent.parent.is_none());
        if input.wake_on_exit && wake.is_none() {
            return ToolOutput::error(
                "nothing can wake you here; start it without `wake_on_exit` and wait for it with the \
                 pty tool (`read` with `wait: \"exit\"`)",
            );
        }
        let terminal = match self.terminals.start(
            &self.shell,
            &input.command,
            cwd,
            env,
            &[],
            &ctx.agent.id,
            self.env.priority(),
        ) {
            Ok(terminal) => terminal,
            Err(why) => return ToolOutput::error(why),
        };
        let output = pty::started(&terminal, &ctx.cancel).await;
        if let Some(wake) = wake.filter(|_| input.wake_on_exit) {
            tokio::spawn(async move {
                terminal.wait_exit().await;
                (wake.0)(pty::exit_notice(&terminal));
            });
        }
        output
    }
}

pub struct JobTool {
    jobs: Arc<Jobs>,
}

impl JobTool {
    pub fn new(jobs: Arc<Jobs>) -> Self {
        JobTool { jobs }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum JobAction {
    Output,
    Kill,
    List,
}

#[derive(Deserialize)]
struct JobInput {
    action: JobAction,
    id: Option<String>,
    tail: Option<usize>,
}

#[async_trait]
impl Tool for JobTool {
    fn name(&self) -> &str {
        "job"
    }

    fn description(&self) -> &str {
        "Manage background jobs started by `shell` with `background: true`. `output` returns the last \
         `tail` lines (default 100) and the job's state, `kill` stops it, `list` shows every job."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["output", "kill", "list"]},
                "id": {"type": "string", "description": "Job id; required for output and kill"},
                "tail": {"type": "integer", "minimum": 1}
            },
            "required": ["action"]
        })
    }

    fn access(&self, input: &Value) -> Access {
        if input.get("action").and_then(Value::as_str) == Some("kill") {
            Access::Exec
        } else {
            Access::Read
        }
    }

    fn subjects(&self, input: &Value) -> Vec<String> {
        input
            .get("action")
            .and_then(Value::as_str)
            .map(str::to_string)
            .into_iter()
            .collect()
    }

    async fn call(&self, input: Value, _: &ToolCtx) -> ToolOutput {
        let input: JobInput = match parse_input(input) {
            Ok(input) => input,
            Err(error) => return error,
        };
        if input.action == JobAction::List {
            let jobs = self.jobs.list();
            return ToolOutput::text(if jobs.is_empty() {
                "no background jobs".to_string()
            } else {
                jobs.join("\n")
            });
        }
        let Some(id) = input.id else {
            return ToolOutput::error("`id` is required for this action");
        };
        let unknown = || ToolOutput::error(self.jobs.missing(&id));
        match input.action {
            JobAction::Output => match self.jobs.output(&id, input.tail.unwrap_or(DEFAULT_JOB_TAIL)) {
                Some(text) => ToolOutput::text(text),
                None => unknown(),
            },
            _ => {
                if self.jobs.kill(&id) {
                    ToolOutput::text(format!("stopping {id}"))
                } else {
                    unknown()
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use azazel_agent::{AgentInfo, Services, UpdateSink};

    use super::*;

    fn ctx(cwd: &Path, cancel: CancellationToken, update: UpdateSink) -> ToolCtx {
        let agent = AgentInfo {
            id: "lead".into(),
            def: "lead".into(),
            parent: None,
            depth: 0,
            session_id: "s".into(),
        };
        ToolCtx {
            agent_id: agent.id.clone(),
            session_id: agent.session_id.clone(),
            agent,
            call_id: "c1".into(),
            cwd: cwd.to_path_buf(),
            cancel,
            update,
            services: Arc::new(Services::new()),
        }
    }

    fn tools(timeout: Duration, logs: &Path) -> (ShellTool, JobTool, Arc<AgentEnv>) {
        let jobs = Arc::new(Jobs::new());
        let env = Arc::new(AgentEnv::default());
        (
            ShellTool::new(
                Shell::resolve(""),
                timeout,
                jobs.clone(),
                env.clone(),
                Arc::new(Foreground::new()),
                Arc::new(Terminals::new(logs.to_path_buf())),
            ),
            JobTool::new(jobs),
            env,
        )
    }

    fn echo_env(shell: &Shell, name: &str) -> String {
        if shell.is_posix() {
            format!("echo \"${name}\"")
        } else {
            format!("Write-Output $env:{name}")
        }
    }

    #[tokio::test]
    async fn runs_in_cwd_with_agent_env_streams_updates_and_reports_exit_code() {
        let dir = tempfile::tempdir().unwrap();
        let (shell, _, env) = tools(Duration::from_secs(60), dir.path());
        env.set(vec![("AZ_GUARD".into(), "on".into())]);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        let update = UpdateSink::live(move |view, _| sink.lock().unwrap().push(view));
        let command = format!("{}; exit 7", echo_env(&shell.shell, "AZ_GUARD"));
        let out = shell
            .call(
                json!({"command": command}),
                &ctx(dir.path(), CancellationToken::new(), update),
            )
            .await;
        assert_eq!(out.text_content(), "on\nexit code: 7");
        assert!(!out.is_error);
        assert_eq!(out.details.unwrap()["exit_code"], 7);
        // The card ends on the whole output. How many views led to it depends on how the output
        // arrived: a line ending read apart from its text sends the same view again.
        let views = seen.lock().unwrap().clone();
        assert_eq!(views.last().map(String::as_str), Some("on"), "{views:?}");
        assert!(
            views.iter().all(|view| "on".starts_with(view.as_str())),
            "{views:?}"
        );
        assert!(shell.description().contains(shell.shell.name()));
    }

    #[tokio::test]
    async fn the_card_gets_the_output_while_the_command_runs_and_the_result_is_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let (shell, _, _) = tools(Duration::from_secs(60), dir.path());
        // The command prints a line, waits until the test has seen it, then prints another: the
        // view of the first line can only come from the running command.
        let command = if shell.shell.is_posix() {
            "echo one; while [ ! -f go ]; do sleep 0.05; done; echo two"
        } else {
            "Write-Output one; while (-not (Test-Path go)) { Start-Sleep -Milliseconds 50 }; Write-Output two"
        };
        let views = Arc::new(Mutex::new(Vec::new()));
        let (seen, go) = (views.clone(), dir.path().join("go"));
        let update = UpdateSink::live(move |text, replace| {
            if replace && text == "one" {
                let _ = std::fs::write(&go, "");
            }
            seen.lock().unwrap().push((text, replace));
        });
        let out = shell
            .call(
                json!({"command": command}),
                &ctx(dir.path(), CancellationToken::new(), update),
            )
            .await;
        assert_eq!(
            out.text_content(),
            "one
two
exit code: 0"
        );
        let views = views.lock().unwrap();
        assert_eq!(views.first(), Some(&("one".to_string(), true)));
        assert!(views.iter().all(|(_, replace)| *replace));
    }

    #[tokio::test]
    async fn timeout_is_an_error_result_that_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let (shell, _, _) = tools(Duration::from_secs(60), dir.path());
        let command = if shell.shell.is_posix() {
            "sleep 60"
        } else {
            "Start-Sleep 60"
        };
        let out = shell
            .call(
                json!({"command": command, "timeout_secs": 1}),
                &ctx(dir.path(), CancellationToken::new(), UpdateSink::default()),
            )
            .await;
        assert!(out.is_error);
        assert_eq!(
            out.text_content(),
            "(no output)\ntimed out after 1 seconds; the process tree was killed"
        );
    }

    #[tokio::test]
    async fn a_running_command_moves_to_the_background_without_restarting() {
        let dir = tempfile::tempdir().unwrap();
        let (shell, job, _) = tools(Duration::from_secs(120), dir.path());
        let shell = Arc::new(shell);
        let command = if shell.shell.is_posix() {
            "echo started; sleep 30; echo finished"
        } else {
            "Write-Output started; Start-Sleep 30; Write-Output finished"
        };
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        let update = UpdateSink::live(move |view, _| sink.lock().unwrap().push(view));
        let context = ctx(dir.path(), CancellationToken::new(), update);
        let foreground = shell.foreground.clone();
        assert!(!foreground.background("c1"), "nothing runs yet");
        let (tool, call_ctx) = (shell.clone(), context.clone());
        let call = tokio::spawn(async move { tool.call(json!({"command": command}), &call_ctx).await });

        // The command is listed while it runs; wait until it has printed its first line.
        for _ in 0..300 {
            if !seen.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(*seen.lock().unwrap(), ["started"]);
        assert_eq!(foreground.running(), [("c1".to_string(), command.to_string())]);

        let asked = Instant::now();
        assert!(foreground.background("c1"));
        let out = call.await.unwrap();
        assert!(
            asked.elapsed() < Duration::from_secs(5),
            "the call returns at once"
        );
        assert!(!out.is_error);
        assert_eq!(
            out.text_content(),
            "moved to the background as job-1; use the job tool to read its output or stop it"
        );
        assert_eq!(out.details.unwrap()["job_id"], "job-1");
        assert!(foreground.running().is_empty());

        // The same process goes on: it is running, and keeps the output it had produced.
        let text = job
            .call(json!({"action": "output", "id": "job-1"}), &context)
            .await
            .text_content();
        assert!(text.starts_with("started\n[job-1: running"), "{text}");
        assert!(!text.contains("finished"), "{text}");
        let entries = shell.jobs.entries();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].running && entries[0].command == command, "{entries:?}");
        assert!(shell.jobs.kill("job-1"));
    }

    /// Starts `command` as a job and waits for it to end.
    #[cfg(unix)]
    async fn ended_job(jobs: &Jobs, dir: &Path, command: &str) -> String {
        let shell = Shell::resolve("");
        let id = jobs.start(&shell, command, dir, &[], Default::default()).unwrap();
        while jobs.entries().iter().any(|job| job.id == id && job.running) {
            tokio::task::yield_now().await;
        }
        id
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_ended_job_has_all_its_output_and_leaves_nothing_running() {
        let dir = tempfile::tempdir().unwrap();
        let jobs = Jobs::new();
        let id = ended_job(&jobs, dir.path(), "sleep 30 & echo $! > pid; seq 200000").await;
        let text = jobs.output(&id, 2).unwrap();
        assert!(text.starts_with("199999\n200000\n"), "{text}");
        let pid = std::fs::read_to_string(dir.path().join("pid")).unwrap();
        let stat = format!("/proc/{}/stat", pid.trim());
        let deadline = Instant::now() + Duration::from_secs(10);
        // Gone, or a zombie that waits for whoever took it over to reap it.
        while std::fs::read_to_string(&stat).is_ok_and(|stat| !stat.contains(") Z ")) {
            assert!(Instant::now() < deadline, "the job's child is still running");
            tokio::task::yield_now().await;
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_job_ended_by_a_signal_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let jobs = Jobs::new();
        let id = ended_job(&jobs, dir.path(), "kill -9 $$").await;
        let text = jobs.output(&id, 1).unwrap();
        assert!(text.ends_with("[job-1: killed by a signal]"), "{text}");
    }

    #[tokio::test]
    async fn only_so_many_ended_jobs_are_kept_and_never_one_nobody_has_heard_of() {
        let dir = tempfile::tempdir().unwrap();
        let jobs = Jobs::new();
        let shell = Shell::resolve("");
        let unheard = jobs
            .start(&shell, "exit 0", dir.path(), &[], Default::default())
            .unwrap();
        while jobs.entries()[0].running {
            tokio::task::yield_now().await;
        }
        let running = jobs.start_task("lua", "lead", "waits");
        let script = || jobs.start_task("lua", "lead", "done").finish(TaskEnd::Finished);
        (0..KEPT_JOBS + 2).for_each(|_| script());
        let has = |id: &str| jobs.entries().iter().any(|job| job.id == id);
        assert!(has(&unheard) && has(running.id()) && !has("lua-2"));
        assert!(jobs.missing("lua-2").contains("is gone"));
        assert!(jobs.missing("lua-999").contains("no job named"));

        // Once its end has been read, it is the oldest of those that may go.
        assert!(jobs.output(&unheard, 1).is_some());
        script();
        assert!(!has(&unheard) && has(running.id()));

        // It is when a job ended that counts, not when it started.
        running.finish(TaskEnd::Finished);
        script();
        assert!(has(running.id()));

        // Those nobody has read are bounded too.
        let unread = |id: &str| locked(&jobs.jobs).get_mut(id).unwrap().reported = false;
        let first = jobs.start_task("lua", "lead", "unread");
        first.finish(TaskEnd::Finished);
        unread(first.id());
        for _ in 0..KEPT_UNREAD_JOBS {
            let next = jobs.start_task("lua", "lead", "unread");
            next.finish(TaskEnd::Finished);
            unread(next.id());
        }
        assert!(has(first.id()));
        script();
        assert!(!has(first.id()));
        assert_eq!(jobs.entries().len(), KEPT_JOBS + KEPT_UNREAD_JOBS + 1);
    }

    #[tokio::test]
    async fn an_interactive_command_runs_in_a_terminal_and_wakes_the_lead_when_it_ends() {
        let dir = tempfile::tempdir().unwrap();
        let (shell, _, env) = tools(Duration::from_secs(60), dir.path());
        env.set(vec![("AZ_GUARD".into(), "on".into())]);
        let context = ctx(dir.path(), CancellationToken::new(), UpdateSink::default());
        let woken = Arc::new(Mutex::new(Vec::new()));
        let sink = woken.clone();
        context.services.insert(Arc::new(Wake(Arc::new(move |text| {
            sink.lock().unwrap().push(text)
        }))));
        let command = if shell.shell.is_posix() {
            "printf 'name? '; read answer; echo \"got $answer $AZ_GUARD\""
        } else {
            "$answer = Read-Host 'name?'; Write-Output \"got $answer $env:AZ_GUARD\""
        };

        // The call returns with the program's first screen while the program waits for input.
        let out = shell
            .call(
                json!({"command": command, "interactive": true, "wake_on_exit": true}),
                &context,
            )
            .await;
        let text = out.text_content();
        assert!(!out.is_error, "{text}");
        assert!(text.starts_with("started pty-1 in a terminal"), "{text}");
        assert!(text.contains("name?"), "{text}");
        assert!(text.contains("[pty-1: running for "), "{text}");
        let details = out.details.unwrap();
        assert_eq!(details["pty_id"], "pty-1");
        assert_eq!(details["state"], "running");
        assert!(woken.lock().unwrap().is_empty());

        // Once it ends, the lead gets its last screen and where the log is.
        let terminal = shell.terminals.get("pty-1").unwrap();
        assert_eq!(terminal.agent, "lead");
        assert!(terminal.type_text("Ada\n"));
        for _ in 0..300 {
            if !woken.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let woken = woken.lock().unwrap();
        assert_eq!(woken.len(), 1);
        assert!(
            woken[0].starts_with("<terminal-exit id=\"pty-1\">"),
            "{}",
            woken[0]
        );
        assert!(woken[0].contains("got Ada on"), "{}", woken[0]);
        assert!(
            woken[0].contains(&format!(
                "[pty-1: exited with code 0; full log: {}]",
                terminal.log_address()
            )),
            "{}",
            woken[0]
        );
    }

    #[tokio::test]
    async fn only_the_lead_is_woken_and_a_terminal_is_neither_a_job_nor_without_one() {
        let dir = tempfile::tempdir().unwrap();
        let (shell, _, _) = tools(Duration::from_secs(60), dir.path());
        let mut context = ctx(dir.path(), CancellationToken::new(), UpdateSink::default());
        context
            .services
            .insert(Arc::new(Wake(Arc::new(|_| panic!("nothing ran")))));
        let refused = |out: ToolOutput| {
            assert!(out.is_error);
            out.text_content()
        };
        let both = json!({"command": "echo x", "interactive": true, "background": true});
        assert!(refused(shell.call(both, &context).await).starts_with("`interactive` and `background`"));
        let alone = json!({"command": "echo x", "wake_on_exit": true});
        assert_eq!(
            refused(shell.call(alone, &context).await),
            "`wake_on_exit` goes with `interactive: true`"
        );
        // A sub-agent has no turns to be woken between.
        context.agent.parent = Some("lead".into());
        let woken = json!({"command": "echo x", "interactive": true, "wake_on_exit": true});
        assert!(refused(shell.call(woken, &context).await).starts_with("nothing can wake you here"));
        assert!(shell.terminals.entries().is_empty(), "nothing was started");
    }

    #[tokio::test]
    async fn background_job_can_be_read_listed_and_killed() {
        let dir = tempfile::tempdir().unwrap();
        let (shell, job, _) = tools(Duration::from_secs(60), dir.path());
        let command = if shell.shell.is_posix() {
            "echo ready; sleep 60"
        } else {
            "Write-Output ready; Start-Sleep 60"
        };
        let context = ctx(dir.path(), CancellationToken::new(), UpdateSink::default());
        let started = shell
            .call(json!({"command": command, "background": true}), &context)
            .await;
        let id = started.details.unwrap()["job_id"].as_str().unwrap().to_string();
        assert_eq!(id, "job-1");

        let mut text = String::new();
        for _ in 0..100 {
            text = job
                .call(json!({"action": "output", "id": id}), &context)
                .await
                .text_content();
            if text.starts_with("ready") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(text.starts_with("ready\n[job-1: running"), "{text}");
        assert!(
            job.call(json!({"action": "list"}), &context)
                .await
                .text_content()
                .starts_with("job-1  running")
        );

        assert_eq!(
            job.call(json!({"action": "kill", "id": id}), &context)
                .await
                .text_content(),
            "stopping job-1"
        );
        for _ in 0..100 {
            text = job
                .call(json!({"action": "output", "id": id}), &context)
                .await
                .text_content();
            if text.ends_with("[job-1: killed]") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(text.ends_with("[job-1: killed]"), "{text}");
        assert!(
            job.call(json!({"action": "kill", "id": "job-9"}), &context)
                .await
                .is_error
        );
        assert!(job.call(json!({"action": "output"}), &context).await.is_error);
    }
}
