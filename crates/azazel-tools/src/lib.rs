//! Built-in tools: file access, search, shell, jobs, terminals, todos, user questions, web, LSP and skills,
//! and the addresses `read` resolves for sessions, jobs and GitHub.

pub mod ast_grep;
pub mod check;
#[cfg(feature = "debug")]
pub mod debug;
mod dotenv;
pub mod eval;
pub mod format;
mod fuzzy;
pub mod gh;
pub mod guards;
pub mod loop_guard;
#[cfg(feature = "lsp")]
pub mod lsp;
pub mod misc;
pub mod notebook;
#[cfg(feature = "office")]
pub mod office;
pub mod patch;
#[cfg(feature = "pdf")]
pub mod pdf;
pub mod pty;
pub mod read;
pub mod recall;
pub mod scan;
pub mod schemes;
pub mod search;
pub mod secret;
pub mod shell;
pub mod skill_write;
pub mod util;
pub mod web;
pub mod write;
mod xml;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use azazel_agent::Tool;
use azazel_core::config::{PatchMode, ReadGuard};
use azazel_core::permissions::gate::TerminalDirs;
use azazel_core::process::{AgentEnv, Shell};
use azazel_core::{
    ArtifactScheme, ArtifactStore, Command, CommandHandler, CommandOutcome, EventKind, ExtCtx, ExtError,
    Extension, FileTracker, Registrar, Schemes,
};

pub use ast_grep::AstGrepTool;
pub use eval::EvalTool;
pub use misc::{AskUserTool, TodoItem, TodoStatus, TodoStore, TodoTool, todo_entry};
pub use patch::PatchTool;
pub use pty::{PtyTool, Terminal, TerminalEntry, TerminalState, Terminals};
pub use read::ReadTool;
pub use recall::SessionRecallTool;
pub use search::{GlobTool, GrepTool};
pub use shell::{Foreground, JobEntry, JobTool, Jobs, ShellTool, TaskEnd, TaskHandle};
pub use skill_write::SkillWriteExt;
pub use write::{EditTool, WriteTool};

/// Registers the core tools (`session_recall` among them, `patch` unless `tools.patch` is off,
/// and `ast_grep` when the ast-grep program is installed), the
/// `artifact://`, `session://` and `job://` schemes (and `pr://` and `issue://` when the `gh`
/// program is installed), `/allow-edit`, and the services they share: [`FileTracker`],
/// [`ArtifactStore`], [`Jobs`], [`Foreground`], [`Terminals`], [`AgentEnv`] and [`TodoStore`].
pub struct CoreToolsExt {
    pub shell: Shell,
    pub shell_timeout: Duration,
    pub artifacts_dir: PathBuf,
    /// `tools.read_guard`: what an agent must have read of a file before it changes it.
    pub read_guard: ReadGuard,
    /// `tools.patch`: which models are offered `patch`, and with it no `edit`.
    pub patch: PatchMode,
    /// Tool names that run somewhere else (on a connected machine) and so are not registered here.
    pub routed: Vec<&'static str>,
    /// `guards.todo_reminder`: send an agent back once per prompt when it stops with todo items open.
    pub todo_reminder: bool,
}

/// `/allow-edit <path>`: lets the next edit of one file through the read guard.
struct AllowEdit(Arc<FileTracker>);

#[async_trait]
impl CommandHandler for AllowEdit {
    async fn run(&self, args: &str, ctx: &ExtCtx) -> CommandOutcome {
        let name = args.trim();
        if name.is_empty() {
            return CommandOutcome::Error("usage: /allow-edit <path>".to_string());
        }
        let path = util::resolve_path(&ctx.cwd, name);
        if !path.is_file() {
            return CommandOutcome::Error(format!("{}: no such file", path.display()));
        }
        self.0.allow_once(&path);
        CommandOutcome::Show(format!(
            "the next edit of {} is allowed whatever the agent has read of it",
            util::display_path(&ctx.cwd, &path)
        ))
    }
}

/// Registers `$tool` unless the extension was told its name runs somewhere else.
macro_rules! routed_tool {
    ($ext:expr, $r:expr, $tool:expr) => {{
        let tool: Arc<dyn Tool> = $tool;
        if !$ext.routed.contains(&tool.name()) {
            $r.tool(tool);
        }
    }};
}

impl Extension for CoreToolsExt {
    fn id(&self) -> &str {
        "core-tools"
    }

    fn register(&self, r: &mut Registrar) -> Result<(), ExtError> {
        let schemes = r
            .services()
            .get::<Schemes>()
            .ok_or_else(|| ExtError("the scheme registry service is missing".to_string()))?;
        let tracker = Arc::new(FileTracker::new());
        let artifacts = Arc::new(ArtifactStore::new(self.artifacts_dir.clone()));
        let jobs = Arc::new(Jobs::new());
        let env = Arc::new(AgentEnv::default());
        let todos = Arc::new(TodoStore::default());
        let foreground = Arc::new(Foreground::new());
        // Logs of programs in terminals are saved where `artifact://` reads.
        let terminals = Arc::new(Terminals::new(self.artifacts_dir.clone()));
        r.service(foreground.clone());
        r.service(terminals.clone());
        // What is typed into a terminal is judged against the directory its program started in.
        let typed_in = terminals.clone();
        r.service(Arc::new(TerminalDirs(Box::new(move |id| {
            typed_in
                .target(id, false)
                .ok()
                .map(|terminal| terminal.cwd.clone())
        }))));
        r.service(tracker.clone());
        r.service(artifacts.clone());
        r.service(jobs.clone());
        r.service(env.clone());
        r.service(todos.clone());
        r.scheme(Arc::new(ArtifactScheme(artifacts)));
        r.scheme(Arc::new(schemes::SessionScheme));
        r.scheme(Arc::new(schemes::JobScheme(jobs.clone())));
        if let Some(gh) = schemes::gh_program() {
            r.scheme(Arc::new(schemes::GhScheme::pull_requests(gh.clone())));
            r.scheme(Arc::new(schemes::GhScheme::issues(gh)));
        }

        r.command(Command {
            name: "allow-edit".to_string(),
            description: "Let the next edit of a file through, whatever the agent has read of it".to_string(),
            argument_hint: Some("<path>".to_string()),
            handler: Arc::new(AllowEdit(tracker.clone())),
        });

        routed_tool!(self, r, Arc::new(ReadTool::new(tracker.clone(), schemes)));
        routed_tool!(
            self,
            r,
            Arc::new(WriteTool::new(tracker.clone(), self.read_guard))
        );
        routed_tool!(
            self,
            r,
            Arc::new(EditTool::new(tracker.clone(), self.read_guard, self.patch,))
        );
        if self.patch != PatchMode::Off {
            routed_tool!(
                self,
                r,
                Arc::new(PatchTool::new(tracker.clone(), self.read_guard, self.patch,))
            );
        }
        routed_tool!(self, r, Arc::new(GlobTool));
        routed_tool!(self, r, Arc::new(GrepTool));
        // The interpreter is looked for when the tool is called, so that one installed while the
        // session runs is used, and a missing one is named in the result.
        // `[tools.eval]` arrives as a service the application puts in; without it Python and
        // JavaScript are on, and with none on the tool is not offered.
        let settings = r
            .services()
            .get::<eval::EvalSettings>()
            .map_or_else(eval::EvalSettings::all, |settings| (*settings).clone());
        if !settings.languages.is_empty() {
            routed_tool!(
                self,
                r,
                Arc::new(
                    EvalTool::with_languages(
                        self.shell_timeout,
                        env.clone(),
                        settings.languages,
                        r.services().clone(),
                    )
                    .with_background_max(settings.background_max)
                    .with_background_approvals(settings.background_pause, settings.background_pause_max),
                )
            );
        }
        routed_tool!(
            self,
            r,
            Arc::new(ShellTool::new(
                self.shell.clone(),
                self.shell_timeout,
                jobs.clone(),
                env,
                foreground,
                terminals.clone(),
            ))
        );
        routed_tool!(self, r, Arc::new(JobTool::new(jobs)));
        routed_tool!(self, r, Arc::new(PtyTool::new(terminals)));
        routed_tool!(self, r, Arc::new(TodoTool::new(todos)));
        r.on(EventKind::BeforeRequest, Arc::new(misc::PlanReminder));
        if self.todo_reminder {
            let nudge = Arc::new(misc::TodoNudge::default());
            r.on(EventKind::UserPrompt, nudge.clone());
            r.on(EventKind::ToolResult, nudge.clone());
            r.on_stop_bounded(nudge);
        }
        routed_tool!(self, r, Arc::new(AskUserTool));
        // It writes a file here: not offered where the file tools work on another machine.
        if !self.routed.contains(&"write") {
            r.tool(Arc::new(secret::RequestSecretTool));
        }
        routed_tool!(self, r, Arc::new(SessionRecallTool));
        if let Some(program) = ast_grep::program() {
            routed_tool!(
                self,
                r,
                Arc::new(AstGrepTool::new(program, tracker, self.read_guard))
            );
        }
        Ok(())
    }
}
