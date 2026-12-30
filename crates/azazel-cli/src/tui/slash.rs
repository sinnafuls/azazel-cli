//! Slash commands and the pickers that go with them.

use std::collections::HashMap;

use azazel_ai::{ModelSpec, Role as MessageRole, ThinkingLevel};
use azazel_core::session::Entry;
use azazel_core::{EntryKind, PermissionMode, SessionStore};
use azazel_tui::{Glyph, GlyphLevel, Glyphs, Role, SelectItem, Theme};

use super::backend::Go;
use super::overlay::{Action, Kind, Overlay, RewindPoint};
use super::{SHELL_NOTE, Tui, extras, first_line};

/// Matching lines listed per session by `/search`.
pub(super) const SEARCH_LINES: usize = 3;

/// Where a row of the model picker stands: the groups follow each other in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Group {
    Role,
    Favourite,
    Recent,
    Other,
}

/// The rows of the model picker (`(spec, detail)`, as the session lists them) in the order
/// they are offered: the roles, the favourites in their own order, the models chosen lately
/// with the latest first, then every other model. Each row stands once, in its first group.
pub(super) fn picker_order(
    rows: Vec<(String, String)>,
    favourites: &[String],
    recent: &[String],
) -> Vec<(Group, String, String)> {
    let place = |list: &[String], spec: &str| list.iter().position(|known| known == spec);
    let mut rows: Vec<(Group, usize, String, String)> = rows
        .into_iter()
        .enumerate()
        .map(|(at, (spec, detail))| {
            let (group, at) = if spec.starts_with('@') {
                (Group::Role, at)
            } else if let Some(at) = place(favourites, &spec) {
                (Group::Favourite, at)
            } else if let Some(at) = place(recent, &spec) {
                (Group::Recent, at)
            } else {
                (Group::Other, at)
            };
            (group, at, spec, detail)
        })
        .collect();
    rows.sort_by_key(|(group, at, ..)| (*group, *at));
    rows.into_iter()
        .map(|(group, _, spec, detail)| (group, spec, detail))
        .collect()
}

const BUILTIN: &[(&str, &str)] = &[
    ("help", "List commands"),
    (
        "model",
        "Set the model: /model <name> [fallback …] (part of a name is enough); alone it opens /models",
    ),
    (
        "models",
        "Choose the model of every role, with fallbacks, thinking, the ctrl+p cycle and presets",
    ),
    ("thinking", "Pick the thinking level, or set it: /thinking high"),
    ("mode", "Pick the permission mode, or set it: /mode auto"),
    (
        "agent",
        "Pick the primary agent the lead is, or switch to one: /agent plan (tab in an empty input steps through them)",
    ),
    ("new", "Start a new session"),
    (
        "resume",
        "Reopen an earlier session of this project; its keys rename, delete, pin and preview",
    ),
    (
        "name",
        "Name this session: /name <text>, or /name alone to have one suggested",
    ),
    (
        "session",
        "What this session is: file, messages, tokens, cost, agents",
    ),
    (
        "search",
        "Find sessions of this project by what was said in them: /search <text>",
    ),
    (
        "tree",
        "Go back to an earlier point of this session; alt+l labels an entry",
    ),
    ("fork", "Continue from here in a copy of this session"),
    (
        "retry",
        "Send your last prompt again; the first attempt stays as a branch",
    ),
    (
        "continue",
        "Go on with the last run: one you stopped, one that failed or one cut short when azazel ended",
    ),
    (
        "fix",
        "Repair a conversation the provider refuses: answer tool calls left without a result, drop empty blocks",
    ),
    (
        "handoff",
        "Continue in a new session that starts from a brief of this one: /handoff [what matters]",
    ),
    (
        "consult",
        "Ask a saved session a question without resuming it: /consult [question]",
    ),
    (
        "compact",
        "Summarise the conversation so far: /compact [what to keep]",
    ),
    ("clear", "Clear the screen"),
    ("cost", "Tokens and money spent in this session"),
    (
        "context",
        "What the last request was made of: tokens by category; enter reads a category's text",
    ),
    (
        "export",
        "Write the conversation to a file: /export [path.md|.html|.jsonl]",
    ),
    (
        "share",
        "Upload the conversation, secrets hidden, as a secret gist and print its link (asks first)",
    ),
    (
        "issues",
        "List the repository's GitHub issues; enter puts #<n> in the input, o opens one in the browser",
    ),
    (
        "prs",
        "List the repository's pull requests; enter puts #<n> in the input, o opens one in the browser",
    ),
    (
        "pr",
        "Open a pull request from this branch: drafts the title and description, you edit them, asks before pushing: /pr [title]",
    ),
    (
        "review",
        "Review a pull request (this branch's by default) with the reviewer, then ask whether to post it: /review [number]",
    ),
    (
        "bug",
        "Write a bug report to a zip and offer to open an issue: /bug [what went wrong]",
    ),
    ("theme", "Pick the colour theme, or set it: /theme light"),
    (
        "style",
        "Pick a ready-made look, or switch to one: /style fuse; /style fuse colours takes its colours too",
    ),
    (
        "glyphs",
        "Pick the symbols the UI draws with, or set them: /glyphs nerd|unicode|ascii|auto",
    ),
    (
        "statusline",
        "Set up the status line: its segments, their order and what stands between them; \
         /statusline default|minimal|powerline|full takes a preset",
    ),
    (
        "keys",
        "List key bindings, and those that clash or that the terminal keeps for itself",
    ),
    (
        "terminal-setup",
        "Make Shift+Enter add a line in this terminal, where it does not already",
    ),
    (
        "rewind",
        "Go back to before an earlier prompt: files, conversation or both",
    ),
    (
        "permissions",
        "The permission rules in effect and where they come from; d removes one, a adds one",
    ),
    (
        "forget-approvals",
        "Forget every remembered approval and every rule added in this session",
    ),
    (
        "trust",
        "Whether this project is trusted, and what that covers: /trust [yes|no]",
    ),
    (
        "transcript",
        "Read the whole conversation full screen, with search and copy",
    ),
    (
        "copy",
        "Copy the last reply: /copy, /copy code for a code block, /copy <n> for an earlier reply, /copy last <n> \
         for the last n messages",
    ),
    ("vim", "Switch Vim keys in the input on or off"),
    (
        "tools",
        "List the tools offered to the agent, by where they come from",
    ),
    ("jobs", "Background jobs: read their output or stop them"),
    (
        "terminals",
        "Programs agents run in terminals: watch one, type into it or stop it",
    ),
    (
        "todo",
        "The agent's task list: /todo, /todo add <text>, /todo done <n>, /todo clear",
    ),
    (
        "reload",
        "Read skills, commands, agent definitions, hooks, key bindings, the theme and scripts again",
    ),
    (
        "add-dir",
        "Let agents work in another directory too: /add-dir <path>",
    ),
    (
        "changelog",
        "What changed in each release: /changelog [since version]",
    ),
    (
        "open",
        "Open a session of any project; /open link opens the last link of the last reply, /open <n>, \
         /open <path> and /open diagram the others",
    ),
    (
        "cd",
        "Go on in another directory: /cd <dir>; a directory of another project moves the session there",
    ),
    (
        "worktree",
        "Go on in a new git worktree with the uncommitted changes: /worktree [name], /worktree list, \
         /worktree remove <name>",
    ),
    ("dirs", "List the directories agents may work in"),
    (
        "rules",
        "List the rule files and whether each has applied in this session",
    ),
    (
        "hooks",
        "List the hooks, where they come from and how each last ran",
    ),
    (
        "btw",
        "Ask a question on the side while the agent works: /btw <question>",
    ),
    (
        "diff",
        "Review what changed: /diff [turn|session|uncommitted|<commit, branch, tag or range>]",
    ),
    (
        "commit",
        "Commit with a drafted message you can edit: /commit [what to say]",
    ),
    (
        "loop",
        "Send a prompt again and again: /loop 5 <prompt>, /loop 10m <prompt>, /loop until \"<condition>\" <prompt>; \
         /loop stop ends it",
    ),
    #[cfg(feature = "remote")]
    (
        "remote",
        "Share this session with a browser: /remote, /remote view, /remote tunnel, /remote tailscale, /remote stop",
    ),
    ("init", "Have the agent write AGENTS.md for this project"),
    (
        "migrate",
        "Bring over models, keys, skills, commands, MCP servers, chats and memory from other coding agents, \
         such as Claude Code and Codex CLI",
    ),
    ("doctor", "Check the installation and this project's setup"),
    (
        "debug",
        "Where azazel keeps its files, the state of the UI and the session, and the end of the log",
    ),
    #[cfg(feature = "voice")]
    (
        "voice",
        "Dictate: start recording, or stop and put the words in the input",
    ),
    #[cfg(feature = "voice")]
    ("speak", "Read replies aloud: /speak on|off|stop"),
    (
        "restart",
        "Start azazel again on this session, in this terminal: what picks up a new version after an update",
    ),
    ("quit", "Exit"),
];

/// Other names a built-in command answers to, as `(alias, command)`. `/help` and completion
/// list the command only.
const ALIASES: &[(&str, &str)] = &[("exit", "quit")];

/// Every name the UI answers to by itself: the built-in commands and their aliases.
pub(crate) fn builtin_names() -> impl Iterator<Item = &'static str> {
    let commands = BUILTIN.iter().map(|(name, _)| *name);
    commands.chain(ALIASES.iter().map(|(alias, _)| *alias))
}

/// How the note about a files-only rewind starts in the agent's context.
pub(crate) const REWIND_NOTE: &str = "I rewound the project files";

const INIT_PROMPT: &str = "Explore this repository and write AGENTS.md at the project root for the coding agents \
that will work here later. Use exactly these sections: Build, Test, Layout, Conventions. Read the build files, the \
CI configuration and a sample of the source before writing. Give exact commands. Keep it under 200 lines. If \
AGENTS.md already exists, correct and extend it rather than replacing what is still accurate.";

impl Tui {
    /// Every command as `(name, description)`: built-ins, then registered ones, then skills.
    pub(super) fn commands(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = BUILTIN
            .iter()
            .map(|(n, d)| (n.to_string(), d.to_string()))
            .collect();
        for (name, about) in self.backend.commands() {
            if !out.iter().any(|(known, _)| *known == name) {
                out.push((name, about));
            }
        }
        out
    }

    pub(super) async fn slash(&mut self, line: &str) {
        let (name, args) = match line.split_once(char::is_whitespace) {
            Some((name, args)) => (name, args.trim()),
            None => (line, ""),
        };
        let name = ALIASES
            .iter()
            .find(|(alias, _)| *alias == name)
            .map_or(name, |(_, command)| command);
        let echo = self.prompt_lines(&format!("/{line}"), &[]);
        self.say(echo);
        // What the commands read of the session is as the session is now.
        self.sync().await;
        match name {
            "help" => self.help(),
            "models" => self.open_models(Default::default(), None).await,
            "model" if args.is_empty() => self.open_models(Default::default(), None).await,
            "model" => {
                let specs: Vec<&str> = args.split_whitespace().collect();
                self.set_model(&specs).await;
            }
            "thinking" if args.is_empty() => {
                let picker = thinking_picker(&self.backend.thinking_levels(), self.backend.status().thinking);
                self.overlay = Some(picker);
            }
            "thinking" => match args.parse::<ThinkingLevel>() {
                Ok(wanted) => {
                    let level = wanted.nearest(&self.backend.thinking_levels());
                    if level != wanted {
                        let model = self.backend.model_label();
                        self.info(&format!(
                            "{model} does not take thinking {wanted}; {level} is the nearest level it takes"
                        ));
                    }
                    self.set_thinking(level).await;
                }
                Err(e) => self.fail(&e.to_string()),
            },
            "mode" if args.is_empty() => {
                let items = PermissionMode::ALL
                    .iter()
                    .map(|mode| SelectItem::new(mode.to_string(), mode.summary()))
                    .collect();
                let body = vec![format!("current: {}", self.backend.mode())];
                self.overlay = Some(Overlay::select(
                    "Permission mode",
                    body,
                    items,
                    false,
                    Action::Mode,
                ));
            }
            "mode" => match args.parse::<PermissionMode>() {
                Ok(mode) => self.set_mode(mode).await,
                Err(e) => self.fail(&e),
            },
            "agent" if args.is_empty() => self.open_agent_picker(),
            "agent" => self.set_agent(args, false).await,
            "new" => {
                if self.idle_to("start a new session") {
                    self.go(Go::New).await;
                }
            }
            "resume" => self.open_resume().await,
            "name" => self.name_command(args).await,
            "search" => self.search_command(args).await,
            "tree" => self.open_tree(),
            "fork" => self.fork().await,
            "retry" => self.retry().await,
            "continue" => self.continue_run().await,
            "fix" => self.fix_command().await,
            "handoff" => self.handoff(args),
            "consult" => self.open_consult(args).await,
            "compact" => {
                let instructions = (!args.is_empty()).then(|| args.to_string());
                self.backend.compact(instructions);
                self.notice = Some("compacting…".to_string());
            }
            "clear" => self.clear_screen(),
            "export" if args.split_whitespace().any(|word| word == "--sanitize") => {
                self.export_sanitized(args)
            }
            "export" => match self.backend.export(args, self.env.config.tui.redact).await {
                Ok(file) => self.info(&format!("exported to {file}")),
                Err(why) => self.fail(&why),
            },
            "issues" => self.github_list(azazel_tools::gh::Kind::Issue, azazel_tools::gh::State::Open),
            "prs" => self.github_list(azazel_tools::gh::Kind::Pr, azazel_tools::gh::State::Open),
            "pr" => self.pr_command(args),
            "review" => self.review_command(args),
            "share" => self.share_command(),
            "bug" => self.bug_command(args),
            "theme" if args.is_empty() => self.open_theme_picker(),
            "theme" => self.set_theme(args),
            "style" if args.is_empty() => self.open_style_picker(),
            "style" => self.style_command(args),
            "glyphs" if args.is_empty() => self.open_glyph_picker(),
            "glyphs" => match glyph_choice(args) {
                Some(level) => self.choose_glyphs(level),
                None => self.fail(&format!(
                    "unknown glyph set `{args}`: nerd, unicode, ascii or auto"
                )),
            },
            "profile" if args.is_empty() => self.open_profile_picker(),
            "statusline" if args.is_empty() => self.open_statusline(),
            "statusline" => self.statusline_preset(args),
            "keys" => self.show_keys(),
            "terminal-setup" => self.terminal_setup(),
            "rewind" => self.open_rewind().await,
            "permissions" => match args.strip_prefix("add") {
                Some(rule) if !rule.trim().is_empty() => self.add_rule(rule),
                _ => self.open_permissions(),
            },
            "transcript" => self.open_transcript().await,
            "copy" => self.copy_command(args),
            "debug" => self.debug_command().await,
            "vim" => self.toggle_vim(),
            "jobs" => self.open_jobs(),
            "terminals" => self.open_terminals(),
            "context" if args.is_empty() => self.open_context().await,
            "reload" => self.reload().await,
            "changelog" => match crate::changelog::text((!args.is_empty()).then_some(args)) {
                Ok(text) => {
                    let sources = vec![super::pager::Source::Markdown(text)];
                    super::pager::show(self, "Changelog", sources, super::pager::Start::Top).await;
                }
                Err(e) => self.fail(&e),
            },
            "open" if args.is_empty() => self.open_picker().await,
            "open" if args == "link" => self.open_command(""),
            "open" => self.open_command(args),
            "cd" => self.cd_command(args),
            "worktree" => self.worktree_command(args).await,
            "btw" => self.btw_command(args),
            "diff" => self.diff_command(args).await,
            "commit" => self.commit_command(args).await,
            "loop" => self.loop_command(args).await,
            "init" => self.send_prompt(INIT_PROMPT.to_string(), Vec::new()).await,
            "migrate" => self.migrate_command(),
            #[cfg(feature = "remote")]
            "remote" => self.remote_command(args).await,
            "voice" => self.voice_toggle().await,
            "speak" => self.speak_command(args),
            "restart" => self.restart_command(),
            "quit" => self.quit = true,
            #[cfg(feature = "mcp")]
            "mcp" if args.is_empty() && self.backend.local().is_some() => self.open_mcp(),
            "usage" if self.backend.local().is_some() => self.open_usage().await,
            "stats" if self.backend.local().is_some() => self.open_stats(args).await,
            // What the session says about itself, then what extensions added.
            _ => match self.backend.report(name, args).await {
                Some(Ok(report)) => self.info(&report),
                Some(Err(why)) => self.fail(&why),
                None => self.other_command(name, args),
            },
        }
    }

    /// `/agent`: the primary agents, the one the lead is highlighted.
    fn open_agent_picker(&mut self) {
        let (agents, current) = self.backend.agents();
        let items = agents
            .iter()
            .map(|agent| SelectItem::new(agent.name.clone(), agent.description.clone()))
            .collect();
        let at = agents.iter().position(|agent| agent.name == current).unwrap_or(0);
        let names = agents.into_iter().map(|agent| agent.name).collect();
        let body = vec![format!("current: {current}")];
        self.overlay =
            Some(Overlay::select("Agent", body, items, false, Action::Agent(names)).starting_at(at));
    }

    /// A skill (`/skill:<name>`) or a command registered by an extension. They run beside the
    /// UI loop (some wait on the network or on the user elsewhere); their outcome comes back
    /// through it.
    pub(super) fn other_command(&mut self, name: &str, args: &str) {
        self.commands_running += 1;
        self.backend.command(name, args, self.internal_tx.clone());
    }

    /// Sends a prompt, on `model` for this one prompt when it is given.
    pub(super) async fn prompt_on(&mut self, prompt: String, model: Option<Vec<ModelSpec>>) {
        if let Some(chain) = model {
            if self.busy {
                return self.fail("this command runs on its own model; wait until the agent is idle");
            }
            let usable = chain.iter().any(|spec| self.backend.resolves(&spec.to_string()));
            if usable {
                self.restore_chain = Some(self.backend.status().chain);
                self.backend.set_chain(chain);
            } else {
                self.warn("the command's model resolves to nothing; using the current one");
            }
        }
        let images = std::mem::take(&mut self.carried);
        self.send_prompt(prompt, images).await;
    }

    /// Whether the lead is idle; says what cannot be done otherwise.
    /// `/continue`: goes on with a run that was stopped, failed or cut short.
    async fn continue_run(&mut self) {
        if !self.idle_to("go on with the last run") {
            return;
        }
        match self.backend.continue_run().await {
            Ok(()) => self.info("going on with the last run"),
            Err(why) => self.fail(&why),
        }
    }

    /// `/restart`: ends this azazel and starts the binary again on the open session, with the
    /// options this one was started with.
    fn restart_command(&mut self) {
        if !self.idle_to("restart") {
            return;
        }
        // A convert that still waits for a model has no conversation to reopen: it starts anew.
        if matches!(self.welcome, Some(super::welcome::Welcome::Convert)) {
            let original: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
            let again = crate::restart::arguments(&original, &["convert".into()], false, &[]);
            crate::restart::request(again, None);
            self.restarting = true;
            self.quit = true;
            return;
        }
        match self.backend.reopen() {
            Ok(reopen) => {
                let original: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
                let live = self.backend.local().is_some();
                crate::restart::request(crate::restart::arguments(&original, &reopen, live, &[]), None);
                self.restarting = true;
                self.quit = true;
            }
            Err(why) => self.fail(&why),
        }
    }

    /// `/export [path] --sanitize`: the conversation, with secrets hidden and what files held left
    /// out, to share.
    fn export_sanitized(&mut self, args: &str) {
        use crate::export::{Format, default_file_name, render, sanitized};
        let path = args
            .split_whitespace()
            .filter(|word| *word != "--sanitize")
            .collect::<Vec<_>>()
            .join(" ");
        let Some(local) = self.backend.local() else {
            self.here_only("/export --sanitize");
            return;
        };
        let session = &local.active.session;
        let file = match path.is_empty() {
            true => local
                .app
                .paths
                .cwd
                .join(default_file_name(session, Format::Markdown)),
            false => local.app.paths.cwd.join(path),
        };
        let format = Format::from_path(&file).unwrap_or(Format::Markdown);
        let written = std::fs::write(&file, render(&sanitized(session), format, true));
        match written {
            Ok(()) => self.info(&format!("exported, sanitized, to {}", file.display())),
            Err(e) => self.fail(&format!("could not write {}: {e}", file.display())),
        }
    }

    /// `/fix`: repairs a conversation a provider refuses, and says what it changed.
    async fn fix_command(&mut self) {
        if !self.idle_to("repair the conversation") {
            return;
        }
        match self.backend.fix().await {
            Ok((report, moved)) => {
                if let Some(moved) = moved {
                    self.moved(moved, false).await;
                }
                self.info(&report);
            }
            Err(why) => {
                self.sync().await;
                self.fail(&why);
            }
        }
    }

    pub(super) fn idle_to(&mut self, what: &str) -> bool {
        if self.busy {
            self.fail(&format!("the agent is working; press esc first to {what}"));
        }
        !self.busy
    }

    fn help(&mut self) {
        let out = help_text(&self.commands(), self.width(), self.theme.glyph(Glyph::Ellipsis));
        self.info(&out);
    }

    // ------------------------------------------------------------ pickers

    /// The model picker: the roles, the favourites, the models chosen lately, then every
    /// other model, with the row of what the lead is on selected.
    pub(super) async fn open_model_picker(&mut self) {
        let recent = super::recent::load(&super::recent::file(&self.env.paths));
        let rows = picker_order(self.backend.models().await, &self.favourites, &recent);
        // Favourites are marked; ctrl+f on a row adds it to them or takes it out.
        let star = self.theme.glyph(Glyph::Favourite);
        let separator = self.theme.glyph(Glyph::Separator);
        let (specs, items): (Vec<String>, Vec<SelectItem>) = rows
            .into_iter()
            .map(|(group, spec, mut detail)| {
                if self.favourites.contains(&spec) {
                    detail = format!("{star} {detail}");
                }
                if group == Group::Recent {
                    detail = format!("{detail}{separator}recent");
                }
                (spec.clone(), SelectItem::new(spec, detail))
            })
            .unzip();
        let current = self.backend.place_in(&specs).unwrap_or(0);
        let body = vec![format!("current: {}", self.model_label()), self.favourites_line()];
        self.overlay = Some(
            Overlay::select("Model", body, items, true, Action::Model(specs))
                .with_keys(super::panels::model_keys())
                .starting_at(current),
        );
    }

    /// Servers to pick from; choosing one offers what can be done with it.
    #[cfg(feature = "mcp")]
    fn open_mcp(&mut self) {
        let manager = self
            .backend
            .local()
            .and_then(|local| local.app.registry.services.get::<azazel_mcp::McpManager>());
        let Some(manager) = manager else {
            return self.info("MCP is not available in this session");
        };
        let servers = manager.status();
        if servers.is_empty() {
            return self.info(&azazel_mcp::status_report(&manager));
        }
        let items = servers
            .iter()
            .map(|server| {
                let detail = match server.state {
                    azazel_mcp::State::Ready => format!("ready · {} tools · {}", server.tools, server.target),
                    _ => format!("{} · {}", server.state_text(), server.target),
                };
                SelectItem::new(server.name.as_str(), detail)
            })
            .collect();
        let body = manager
            .problems()
            .iter()
            .map(|(what, why)| format!("{what} was not loaded: {why}"))
            .collect();
        let rows = servers
            .into_iter()
            .map(|server| (server.name, server.state != azazel_mcp::State::Disabled))
            .collect();
        self.overlay = Some(Overlay::select(
            "MCP servers",
            body,
            items,
            false,
            Action::McpServer(rows),
        ));
    }

    fn open_theme_picker(&mut self) {
        let names = crate::settings::theme_names(&self.env.paths.home);
        // Each row shows the colours it would bring: accent, success, warning, error.
        let dot = self.theme.glyph(Glyph::Bullet);
        let items = names
            .iter()
            .map(|name| {
                let (theme, problem) = self.theme_named(name);
                match problem {
                    Some(_) => SelectItem::new(name.as_str(), "cannot be read"),
                    None => SelectItem::with_preview(
                        name.as_str(),
                        swatches(&theme.with_depth(self.theme.depth()), dot),
                    ),
                }
            })
            .collect();
        let current = names.iter().position(|name| *name == self.theme_name);
        let mut body = vec![format!("current: {}", self.theme_label(&self.theme_name))];
        if Theme::follows_background(&self.theme_name) {
            body.push(format!("follows the terminal: {}", self.background_note()));
        }
        self.overlay = Some(
            Overlay::select("Theme", body, items, true, Action::Theme(names))
                .starting_at(current.unwrap_or(0)),
        );
    }

    /// `/glyphs`: the symbol sets, each row drawn in its own symbols so the right one can be
    /// told by eye. A font without the symbols of a row shows boxes there.
    fn open_glyph_picker(&mut self) {
        let mut levels: Vec<Option<GlyphLevel>> = GlyphLevel::ALL.into_iter().map(Some).collect();
        levels.push(None);
        let items = levels
            .iter()
            .map(|level| match level {
                Some(level) => SelectItem::new(level.name(), glyph_preview(*level)),
                None => SelectItem::new("auto", "unicode, or ascii when the locale is not UTF-8"),
            })
            .collect();
        let setting = self.env.config.tui.glyphs.as_str();
        let mut body = vec![format!(
            "now: {} · a row that shows boxes needs a font this terminal does not have",
            self.theme.glyphs().level()
        )];
        if std::env::var("AZAZEL_GLYPHS").is_ok_and(|value| value.parse::<GlyphLevel>().is_ok()) {
            body.push("AZAZEL_GLYPHS is set and wins over the choice made here.".to_string());
        }
        let current = levels
            .iter()
            .position(|level| level.map_or("auto", GlyphLevel::name) == setting)
            .or_else(|| {
                let shown = self.theme.glyphs().level();
                levels.iter().position(|level| *level == Some(shown))
            });
        self.overlay = Some(
            Overlay::select("Glyphs", body, items, false, Action::Glyphs(levels))
                .starting_at(current.unwrap_or(0)),
        );
    }

    /// Draws with another symbol set from now on and keeps the choice as `tui.glyphs`. `None`
    /// is `auto`.
    pub(super) fn choose_glyphs(&mut self, level: Option<GlyphLevel>) {
        let name = level.map_or("auto", GlyphLevel::name);
        self.apply_setting("tui.glyphs", &toml::Value::String(name.to_string()));
        let saved = crate::init::set_config_value(
            &self.env.paths.home_config(),
            &["tui", "glyphs"],
            Some(toml_edit::value(name)),
        );
        let shown = self.theme.glyphs().level();
        match saved {
            Ok(()) if level.is_some_and(|level| level != shown) => self.warn(&format!(
                "glyphs: {name} is saved, but AZAZEL_GLYPHS keeps this terminal on {shown}"
            )),
            Ok(()) if level.is_none() => self.info(&format!("glyphs: auto ({shown})")),
            Ok(()) => self.info(&format!("glyphs: {name}")),
            Err(e) => self.warn(&format!("glyphs: {name}, for this session only: {e:#}")),
        }
    }

    /// Moves the session to an entry chosen in the tree and restarts the lead from there. One
    /// of your prompts is gone back to before, and put in the editor.
    pub(super) async fn jump_to(&mut self, id: &str, is_user: bool, prompt: &str) {
        let to = Go::Leaf {
            entry: id.to_string(),
            before: is_user,
        };
        if self.go(to).await && is_user {
            self.editor.set_text(prompt);
        }
    }

    async fn fork(&mut self) {
        if self.idle_to("fork the session") {
            self.go(Go::Fork).await;
        }
    }

    // ------------------------------------------------------------ rewind

    pub(super) async fn open_rewind(&mut self) {
        if !self.idle_to("rewind") {
            return;
        }
        let points = match self.backend.rewind_points().await {
            Ok(points) => points,
            Err(why) => return self.info(&why),
        };
        // The rows come from the session alone. What changed in the files since each arrives
        // from git a moment later (`Internal::RewindChanges`); until then the detail is `…`.
        let commits = points.iter().map(|point| point.commit.clone()).collect();
        let waiting = self.backend.rewind_changes(commits, self.internal_tx.clone());
        let none = HashMap::new();
        let items = rewind_items(
            &points,
            (!waiting).then_some(&none),
            self.theme.glyph(Glyph::Ellipsis),
        );
        let body = vec!["Go back to before:".to_string()];
        self.overlay = Some(Overlay::select(
            "Rewind",
            body,
            items,
            false,
            Action::Rewind(points),
        ));
    }

    /// Fills in the details of the open rewind list with what git said changed.
    pub(super) fn on_rewind_changes(&mut self, changes: &HashMap<String, String>) {
        let ellipsis = self.theme.glyph(Glyph::Ellipsis);
        let Some(overlay) = &mut self.overlay else {
            return;
        };
        let (Action::Rewind(points), Kind::Select { list, .. }) = (&overlay.action, &mut overlay.kind) else {
            return;
        };
        let selected = list.selected();
        list.set_items(rewind_items(points, Some(changes), ellipsis));
        if let Some(selected) = selected {
            list.set_cursor(selected);
        }
    }

    pub(super) async fn rewind(&mut self, point: RewindPoint, code: bool, conversation: bool) {
        match self.backend.rewind(&point, code, conversation).await {
            Ok(Some(moved)) => {
                self.moved(moved, false).await;
                self.editor.set_text(&point.prompt);
            }
            Ok(None) => self.sync().await,
            Err(why) => {
                self.sync().await;
                return self.fail(&why);
            }
        }
        self.info(match (code, conversation) {
            (true, true) => "files and conversation rewound; /rewind can bring the files back",
            (true, false) => "files rewound; /rewind can bring them back",
            _ => "conversation rewound; files are unchanged",
        });
    }

    // ------------------------------------------------------------ reports

    fn clear_screen(&mut self) {
        self.history.clear();
        self.calls.last = None;
        self.erase_all();
    }

    fn show_keys(&mut self) {
        let mut out = String::new();
        for action in self.keymap.actions() {
            let keys: Vec<String> = self
                .keymap
                .keys_for(action)
                .iter()
                .map(ToString::to_string)
                .collect();
            let keys = if keys.is_empty() {
                "(unbound)".to_string()
            } else {
                keys.join(", ")
            };
            out.push_str(&format!("{action:<20} {keys}\n"));
        }
        out.push_str(&format!(
            "\nchange them in {}",
            self.env.paths.keybindings_file().display()
        ));
        // Keys of extensions are bound by their scripts, not by the file.
        let bound = self
            .extras()
            .map(|extras| extras::bindings(&extras, &self.keymap))
            .unwrap_or_default();
        if !bound.is_empty() {
            out.push_str("\n\nkeys of extensions (azazel.shortcut):");
            for line in bound {
                out.push_str("\n  ");
                out.push_str(&line);
            }
        }
        self.info(&out);
        // What stands in the way of a binding, apart from the file itself.
        let conflicts = self.key_conflicts();
        if !conflicts.is_empty() {
            self.warn(&format!("key conflicts:\n  {}", conflicts.join("\n  ")));
        }
    }
}

/// `/thinking`: the levels a model that takes `supported` is offered, on the one in use.
fn thinking_picker(supported: &[ThinkingLevel], current: ThinkingLevel) -> Overlay {
    let levels = super::input::offered_thinking(supported);
    let at = levels.iter().position(|level| *level == current).unwrap_or(0);
    let items = levels
        .iter()
        .map(|level| SelectItem::new(level.to_string(), ""))
        .collect();
    let body = vec![format!("current: {current}")];
    Overlay::select("Thinking", body, items, false, Action::Thinking).starting_at(at)
}

/// What `/glyphs <name>` names: a level, or `None` for `auto`. `None` when it names neither.
fn glyph_choice(name: &str) -> Option<Option<GlyphLevel>> {
    match name.trim().to_ascii_lowercase().as_str() {
        "auto" => Some(None),
        other => other.parse().ok().map(Some),
    }
}

/// A handful of the symbols of `level`, as its row of the glyph picker shows them.
fn glyph_preview(level: GlyphLevel) -> String {
    let glyphs = Glyphs::new(level);
    [
        Glyph::Success,
        Glyph::Warning,
        Glyph::Fail,
        Glyph::Branch,
        Glyph::Context,
        Glyph::Rate,
        Glyph::Model,
        Glyph::Prompt,
    ]
    .into_iter()
    .map(|glyph| glyphs.get(glyph))
    .filter(|symbol| !symbol.is_empty())
    .collect::<Vec<_>>()
    .join(" ")
}

/// The accent, success, warning and error colours of `theme` as four dots, for its row of the
/// theme picker. Nothing in it resets styles, so the band of a selected row holds.
fn swatches(theme: &Theme, dot: &str) -> String {
    [Role::Accent, Role::Success, Role::Warning, Role::Error]
        .into_iter()
        .map(|role| format!("{}{dot}", theme.fg(role)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The rows of the rewind list. `changes` is what git said changed in the files since each
/// checkpoint, by commit; `None` while git has not answered.
fn rewind_items(
    points: &[RewindPoint],
    changes: Option<&HashMap<String, String>>,
    ellipsis: &str,
) -> Vec<SelectItem> {
    points
        .iter()
        .map(|point| {
            let detail = match changes {
                None => ellipsis.to_string(),
                Some(changes) => changes
                    .get(&point.commit)
                    .map(|changed| changed.trim())
                    .filter(|changed| !changed.is_empty())
                    .unwrap_or("no file changes since")
                    .to_string(),
            };
            let label = if point.prompt.is_empty() {
                "(files as they were before a rewind)".to_string()
            } else {
                first_line(&point.prompt)
            };
            SelectItem::new(label, detail)
        })
        .collect()
}

/// The checkpoints on the current branch, newest first, each with the prompt it preceded. The
/// branch is read in place: copying every entry of a long session would hold the session up.
pub(super) fn rewind_points(session: &SessionStore) -> Vec<RewindPoint> {
    let results = session.checkpoint_commits();
    session.with_branch(|branch| points_of(branch, &results))
}

fn points_of(branch: &[&Entry], results: &std::collections::HashMap<String, String>) -> Vec<RewindPoint> {
    let mut points = Vec::new();
    for (at, entry) in branch.iter().enumerate() {
        let EntryKind::Checkpoint { commit, .. } = &entry.kind else {
            continue;
        };
        // A snapshot that never finished is no checkpoint to go back to.
        let commit = if commit.is_empty() {
            match results.get(&entry.id) {
                Some(found) => found,
                None => continue,
            }
        } else {
            commit
        };
        // A checkpoint taken by a rewind is not followed by a prompt of its own.
        let mut prompt = String::new();
        for later in &branch[at + 1..] {
            match &later.kind {
                EntryKind::Checkpoint { .. } => break,
                EntryKind::Message { message }
                    if message.role == MessageRole::User && !is_note(&message.text()) =>
                {
                    // What was typed, not the files and memories added to it.
                    prompt = crate::retry::typed(&message.text()).to_string();
                    break;
                }
                _ => {}
            }
        }
        points.push(RewindPoint {
            entry_id: entry.id.clone(),
            commit: commit.clone(),
            prompt,
        });
    }
    points.reverse();
    points
}

/// Whether a user message in the transcript was written by the UI rather than typed as a prompt.
pub(crate) fn is_note(message: &str) -> bool {
    message.starts_with(SHELL_NOTE)
        || message == azazel_agent::agent::CONTINUE_TEXT
        || message.starts_with(REWIND_NOTE)
        || message.starts_with(crate::branch::BRANCH_NOTE)
}

/// The text of `/help` for a terminal `width` columns wide: each description gets what its
/// name leaves of the width, so it is cut only when the terminal is too narrow for it.
fn help_text(commands: &[(String, String)], width: usize, ellipsis: &str) -> String {
    let widest = commands.iter().map(|(name, _)| name.len()).max().unwrap_or(0);
    let room = width.saturating_sub(widest + 3).max(20);
    let mut out = String::new();
    for (name, about) in commands {
        let about = azazel_tui::text::truncate(about.lines().next().unwrap_or_default(), room, ellipsis);
        out.push_str(&format!("/{name:<widest$}  {about}\n"));
    }
    out.push_str("\n@path attaches a file · !command runs in your shell · /keys lists key bindings");
    out
}

#[cfg(test)]
mod tests {
    use azazel_tui::{RESET, SelectList, text};

    use super::*;

    #[test]
    fn the_model_picker_lists_roles_then_favourites_then_recent_models_then_the_rest() {
        let row = |spec: &str| (spec.to_string(), format!("about {spec}"));
        let list = |specs: &[&str]| specs.iter().map(|spec| (*spec).to_string()).collect::<Vec<_>>();
        let rows = vec![
            row("@default"),
            row("@smol"),
            row("virtual/auto"),
            row("mock/a"),
            row("mock/b"),
            row("mock/c"),
            row("mock/d"),
            row("mock/e"),
        ];
        let order = picker_order(
            rows.clone(),
            // A favourite role stays among the roles; one that is not offered is not a row.
            &list(&["mock/d", "@smol", "mock/gone", "mock/b"]),
            // A favourite chosen lately stays among the favourites.
            &list(&["mock/e", "mock/d", "mock/a"]),
        );
        let shown: Vec<(Group, &str)> = order
            .iter()
            .map(|(group, spec, _)| (*group, spec.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                (Group::Role, "@default"),
                (Group::Role, "@smol"),
                (Group::Favourite, "mock/d"),
                (Group::Favourite, "mock/b"),
                (Group::Recent, "mock/e"),
                (Group::Recent, "mock/a"),
                (Group::Other, "virtual/auto"),
                (Group::Other, "mock/c"),
            ]
        );
        // Every row keeps its detail, and none is lost or doubled.
        assert!(
            order
                .iter()
                .all(|(_, spec, detail)| *detail == format!("about {spec}"))
        );
        // Without favourites and recent models the list is as the session gave it.
        let plain: Vec<String> = picker_order(rows.clone(), &[], &[])
            .into_iter()
            .map(|(_, spec, _)| spec)
            .collect();
        assert_eq!(plain, rows.into_iter().map(|(spec, _)| spec).collect::<Vec<_>>());
    }

    #[test]
    fn thinking_offers_the_levels_the_model_takes_and_a_typed_level_snaps_to_one() {
        use ThinkingLevel::{High, Low, Max, Medium, Off, Xhigh};
        let offered = |supported: &[ThinkingLevel], current| {
            let picker = thinking_picker(supported, current);
            let super::super::overlay::Kind::Select { list, .. } = &picker.kind else {
                panic!("not a list");
            };
            let labels: Vec<String> = list.items().iter().map(|item| item.label.clone()).collect();
            (labels, list.selected_item().map(|item| item.label.clone()))
        };
        // Off is always there; the list starts on the level in use.
        assert_eq!(
            offered(&[Low, Medium, High], High),
            (
                vec!["off".to_string(), "low".into(), "medium".into(), "high".into()],
                Some("high".to_string())
            )
        );
        // A model that names no levels is offered every one.
        assert_eq!(offered(&[], Off).0.len(), ThinkingLevel::ALL.len());
        // A typed level the model lacks becomes the nearest below it, else the lowest above.
        assert_eq!(Xhigh.nearest(&[Low, Medium, High]), High);
        assert_eq!(Max.nearest(&[Xhigh]), Xhigh);
        assert_eq!(Low.nearest(&[High, Max]), High);
        assert_eq!(Off.nearest(&[High]), Off);
    }

    #[test]
    fn theme_swatches_carry_the_colours_of_their_theme_through_a_selected_row() {
        let theme = Theme::builtin("gruvbox-dark").unwrap();
        let preview = swatches(&theme, "●");
        assert_eq!(text::strip_ansi(&preview), "● ● ● ●");
        for role in [Role::Accent, Role::Success, Role::Warning, Role::Error] {
            assert!(preview.contains(&theme.fg(role)), "{role:?}");
        }
        // Nothing in it ends the band of a selected row.
        assert!(!preview.contains(RESET));
        let shown = Theme::dark();
        let list = SelectList::new(vec![SelectItem::with_preview("gruvbox-dark", preview.clone())]);
        let row = &list.view(40, 5, &shown).lines[0];
        assert!(row.contains(&preview));
        assert_eq!(row.matches(RESET).count(), 1);
        assert_eq!(text::width(row), 40);
    }
}

#[cfg(test)]
mod help_tests {
    use super::help_text;

    #[test]
    fn help_descriptions_use_the_width_and_are_cut_only_when_it_is_short() {
        let long = "a description that is clearly longer than seventy columns, which used to be cut with an ellipsis at that width".to_string();
        let commands = vec![
            ("model".to_string(), long.clone()),
            ("x".to_string(), "short".to_string()),
        ];
        let wide = help_text(&commands, 140, "…");
        assert!(wide.contains(&long), "{wide}");
        assert!(!wide.contains('…'));
        let narrow = help_text(&commands, 60, "…");
        assert!(narrow.lines().next().unwrap().ends_with('…'), "{narrow}");
        assert!(narrow.lines().all(|line| azazel_tui::text::width(line) <= 100));
        assert!(narrow.lines().next().unwrap().chars().count() <= 60);
    }

    use std::path::Path;
    use std::time::Instant;

    use super::rewind_points;
    use crate::tui::REWIND_NOTE;
    use azazel_ai::{AssistantMeta, Block, Message, StopReason, Usage, WireApi};
    use azazel_core::checkpoint::Checkpoints;
    use azazel_core::config::CheckpointsConfig;
    use azazel_core::session::{EntryKind, SessionStore};

    const TURN_ENTRIES: usize = 11;

    /// A session of about `entries` entries, in turns of eleven: a checkpoint, a prompt (a note
    /// of the UI before every tenth), and four tool calls with 4 kB results. The checkpoints
    /// name `commits` in turn. Returns the session and the prompt of each turn.
    fn long_session(dir: &Path, entries: usize, commits: &[String]) -> (SessionStore, Vec<String>) {
        let session = SessionStore::create_at(&dir.join("s.jsonl"), "s", dir, None).unwrap();
        let meta = || AssistantMeta {
            provider: "mock".into(),
            model: "lead".into(),
            api: WireApi::AnthropicMessages,
            usage: Usage::default(),
            stop: StopReason::Stop,
            response_id: None,
            duration_ms: 0,
            sources: Vec::new(),
            phases: Vec::new(),
        };
        let message = |message| EntryKind::Message { message };
        let mut prompts = Vec::new();
        for turn in 0..entries / TURN_ENTRIES {
            let commit = commits[turn % commits.len()].clone();
            session.append(EntryKind::Checkpoint {
                turn_entry_id: session.leaf().unwrap_or_default(),
                commit,
            });
            if turn % 10 == 9 {
                session.append(message(Message::user(format!(
                    "{REWIND_NOTE} to how they were before"
                ))));
            }
            let prompt = format!(
                "prompt {turn}
with a second line"
            );
            prompts.push(prompt.clone());
            // The first message after the checkpoint that is not a note is the prompt.
            session.append(message(Message::user(prompt)));
            for call in 0..4 {
                let id = format!("c{turn}-{call}");
                let input = serde_json::json!({ "path": format!("src/file{call}.rs") });
                let call = Block::ToolCall {
                    id: id.clone(),
                    name: "read".into(),
                    input,
                    signature: None,
                };
                session.append(message(Message::assistant(vec![call], meta())));
                let result = Message {
                    role: azazel_ai::Role::Tool,
                    content: vec![Block::tool_result(id, "x".repeat(4000), false)],
                    meta: None,
                };
                session.append(message(result));
            }
        }
        (session, prompts)
    }

    #[test]
    fn the_rewind_rows_of_a_long_session_are_its_prompts_newest_first_and_resume_before_their_checkpoint() {
        let tmp = tempfile::tempdir().unwrap();
        let commits: Vec<String> = (0..7).map(|i| format!("commit{i}")).collect();
        let (session, prompts) = long_session(tmp.path(), 3_000, &commits);
        let points = rewind_points(&session);
        assert_eq!(points.len(), prompts.len());
        for (point, prompt) in points.iter().zip(prompts.iter().rev()) {
            assert_eq!(&point.prompt, prompt);
        }
        // Turn 9 had a note before its prompt: the row shows the prompt, not the note.
        assert_eq!(
            points[points.len() - 10].prompt,
            "prompt 9
with a second line"
        );
        for (at, point) in points.iter().enumerate() {
            assert_eq!(point.commit, commits[(prompts.len() - 1 - at) % commits.len()]);
        }

        // Rewinding the conversation to a row resumes at the entry before its checkpoint.
        let point = &points[points.len() / 2];
        let resume_at = session.entry(&point.entry_id).and_then(|entry| entry.parent_id);
        assert!(session.set_leaf(resume_at.as_deref()));
        let branch = session.branch(None);
        let turn = prompts.iter().position(|prompt| *prompt == point.prompt).unwrap();
        // Ten entries a turn, and one more in every tenth turn for its note.
        let before: usize = (0..turn).map(|t| 10 + usize::from(t % 10 == 9)).sum();
        assert_eq!(branch.len(), before);
        assert!(branch.iter().all(|entry| entry.id != point.entry_id));
        assert!(!branch.iter().any(|entry| matches!(
            &entry.kind,
            EntryKind::Message { message } if message.text() == point.prompt
        )));
    }

    #[test]
    fn a_checkpoint_of_a_rewind_has_no_prompt_and_one_before_another_checkpoint_neither() {
        let tmp = tempfile::tempdir().unwrap();
        let session = SessionStore::create_at(&tmp.path().join("s.jsonl"), "s", tmp.path(), None).unwrap();
        let user = |text: &str| EntryKind::Message {
            message: azazel_ai::Message::user(text),
        };
        let checkpoint = |commit: &str| EntryKind::Checkpoint {
            turn_entry_id: String::new(),
            commit: commit.into(),
        };
        session.append(checkpoint("a"));
        session.append(user("first"));
        session.append(checkpoint("b"));
        session.append(checkpoint("c"));
        session.append(user(&format!("{REWIND_NOTE} to how they were")));
        session.append(checkpoint("d"));
        session.append(user("last"));
        let rows: Vec<(String, String)> = rewind_points(&session)
            .into_iter()
            .map(|point| (point.commit, point.prompt))
            .collect();
        let row = |commit: &str, prompt: &str| (commit.to_string(), prompt.to_string());
        assert_eq!(
            rows,
            [row("d", "last"), row("c", ""), row("b", ""), row("a", "first")]
        );
    }

    #[test]
    fn a_checkpoint_is_offered_once_its_result_is_written_and_not_before() {
        let tmp = tempfile::tempdir().unwrap();
        let session = SessionStore::create_at(&tmp.path().join("s.jsonl"), "s", tmp.path(), None).unwrap();
        let user = |text: &str| EntryKind::Message {
            message: azazel_ai::Message::user(text),
        };
        let pending = session.append(EntryKind::Checkpoint {
            turn_entry_id: String::new(),
            commit: String::new(),
        });
        session.append(user("first"));
        // Aborted or failed before the snapshot settled: nothing to go back to.
        assert!(rewind_points(&session).is_empty());
        session.append(EntryKind::CheckpointResult {
            of: pending,
            commit: "abc".into(),
        });
        let rows: Vec<(String, String)> = rewind_points(&session)
            .into_iter()
            .map(|point| (point.commit, point.prompt))
            .collect();
        assert_eq!(rows, [("abc".to_string(), "first".to_string())]);
    }

    /// Timing of opening the picker on a long session; run with
    /// `cargo test -p azazel-cli --lib opening_the_rewind_picker -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore = "a timing, not a test"]
    async fn opening_the_rewind_picker_on_a_long_session() {
        for entries in [300, 30_000] {
            let tmp = tempfile::tempdir().unwrap();
            let project = tmp.path().join("proj");
            std::fs::create_dir_all(project.join(".azazel")).unwrap();
            let paths =
                azazel_core::Paths::discover(&project, Some(&tmp.path().join("home").to_string_lossy()));
            let config = CheckpointsConfig {
                timeout_ms: 300_000,
                ..CheckpointsConfig::default()
            };
            let checkpoints = Checkpoints::new(&paths, "bench", &config);
            let mut commits = Vec::new();
            for i in 0..20 {
                std::fs::write(project.join(format!("f{}.txt", i % 5)), format!("content {i}")).unwrap();
                commits.push(checkpoints.snapshot("bench").await.unwrap().unwrap());
            }
            let (session, _) = long_session(tmp.path(), entries, &commits);
            let size = std::fs::metadata(session.path()).unwrap().len();

            let started = Instant::now();
            let points = rewind_points(&session);
            let rows = started.elapsed();

            let started = Instant::now();
            let now = checkpoints.snapshot("rewind list").await.unwrap().unwrap();
            let now_took = started.elapsed();
            let started = Instant::now();
            let stat = checkpoints.shortstat(&points[0].commit, &now).await;
            let one_stat = started.elapsed();
            println!(
                "{entries} entries, {} MB, {} rows: rows {rows:?}; snapshot {now_took:?}; one shortstat {one_stat:?} ({stat})",
                size / 1_000_000,
                points.len()
            );
            if std::env::var_os("BENCH_ALL_STATS").is_some() {
                let started = Instant::now();
                for point in &points {
                    checkpoints.shortstat(&point.commit, &now).await;
                }
                println!("  a shortstat for every row: {:?}", started.elapsed());
            }
        }
    }
}
