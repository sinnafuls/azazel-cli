# Changelog

Every release of azazel, newest first. `azazel changelog` shows this file, and each release's notes on
GitHub are its section here.

## [Unreleased]

## [0.54.10] - 2027-01-02

### Added

- azazel's documentation is built in for agents: they can list, read and search it at `azazel://`, so you can ask any model what azazel can do or how to set something up.

## [0.54.9] - 2027-01-01

### Added

- Agents can search your other chats of the same project, so "how did we fix that last week?" works: `session_recall` takes `session`, either `all` or the id of one chat.

## [0.54.8] - 2027-01-01

### Changed

- The first time you open azazel in a project, it asks whether you trust it and remembers either answer. `/trust` changes it later.
- A project you have not trusted can only choose a stricter permission mode than yours. It could switch itself to `auto` before, which runs commands without asking.
- Writing `.azazel/models.yml`, `.azazel/mcp.json` or `.mcp.json` always asks, as these files can name programs to run.
- Of the ended background jobs, the 50 that ended last are kept, and up to 200 whose end has not been read.
- Opening a chat that is already open in another window gives you a copy of it, with a notice, instead of two windows writing into one file. The copy has the chat's scratch files and sub-agent transcripts (newest first, up to 128 MB) and is removed on close if nothing was added to it.
- A scheduled run for a chat that is open in a terminal is skipped. A one-time schedule ends with that reason.
- When a command runs in another directory than the agent's, the approval says `runs in <dir>`.
- The screens of the 16 terminal programs that ended last are kept. `pty` needs no `id` to read while only one program is running; `send` and `stop` need one once there is more than one terminal.
- azazel runs two runtime workers instead of one per core, so a long chat holds less memory: after 600 turns about 106 MB instead of 117 MB on a 16-core PC. `TOKIO_WORKER_THREADS` sets another number.
- On Windows, a command whose `cwd` is a network share outside the project is refused before azazel looks into the share. `/add-dir` adds it.
- `tools.call_timeout_secs` no longer applies to MCP tools, which have time limits of their own.
- `azazel remote` and `azazel serve`: a view device can no longer make links, or restart a session that stopped in the middle of a run.

### Fixed

- A link in a project, to a file or a folder, can no longer lead a write outside the project without a question: an `allow` rule has to cover the place the write lands.
- Editing a file through a symbolic link changes the file it leads to and keeps the link.
- On Windows, protected files can no longer be written without a question by adding dots, spaces or a stream name to their name.
- Trust decisions survive a crash or two saves at once, and a `trust.json` that cannot be read is kept aside.
- A full disk or a crash during a save no longer loses the earlier part of a chat or stops it from opening. azazel tells you when a chat cannot be saved, keeps trying, and tells you when it is saved again.
- An empty chat is no longer deleted on close when another window has written to it.
- Reopening and browsing long chats uses less memory: a chat of 600 turns takes about 70 MB to reopen instead of 84 MB.
- On Windows, a large paste shows up at once: 512 KB takes half a second instead of a minute.
- On Windows, emoji in pasted or typed text are no longer lost.
- `azazel -p` no longer ends without the last answer when a background script finishes just as the model does.
- Pressing `Esc` keeps the text the model had already written, in the conversation and in the session.
- A long turn that Anthropic pauses goes on instead of ending as if it were complete.
- A Gemini tool call that could not be read is tried again.
- An MCP server that is not running no longer fills the log: its failure is logged once, and azazel waits up to 10 minutes between tries.
- The log no longer grows without limit: past 10 MB its end moves to `azazel.log.1` and it starts over.
- A request no longer hangs while another azazel process holds the login lock: `Esc` ends the wait, and after two minutes a login that still works is used or the error names the lock file.
- Listing models no longer cuts off the renewal of a sign-in, which could sign you out.
- Sessions with many sub-agents or background jobs use less memory, and long reasoning is drawn faster.
- A command given a `cwd`, and text typed into a terminal, are checked in the directory they run in. A delete outside the project or a read of a secret file could pass without a question before.
- Language servers, MCP servers and other helper programs no longer get the machine secret of a session started by `azazel serve`.
- On Linux and macOS, commands end when azazel is killed or its terminal is closed, and what a background job left running ends with the job.
- A background job counts as ended only once its output is in, and one ended by a signal says so.
- Stopping a terminal program that ignores the hangup kills it after a second, on Linux and macOS, and such a program no longer outlives azazel.
- On Linux and macOS, deleting `..` from a linked folder is refused when the link leads to a place that may never be deleted, such as your home folder.
- An MCP server whose tools cannot be listed for a moment keeps the tools it had.
- Signing in to an MCP server no longer connects one you have not approved.
- Two azazel windows no longer renew the same MCP sign-in at once, which could sign you out.
- An MCP server that wants a login only when its tools are listed shows `needs login`.
- The name or arguments of a project's MCP server can no longer add lines to the question whether it may start.
- An MCP server that prints text that is not UTF-8 to its error output keeps working.
- A Cursor key that comes from a command is fetched again when Cursor refuses it.
- `azazel remote`: a mode written with spaces can no longer start a session in `bypass` while `remote.allow_bypass` is off.
- Opening an interrupted session from two places at once starts it once.
- Commit, pull and other git actions of the web page that change a repository get 10 minutes instead of 2, so git is not killed in the middle of a write.
- Strangers' wrong codes no longer keep you from pairing a PC, and a new link survives a wrong guess.
- A folder in a cloned repository that is laid out as a bare git repository can no longer run programs when azazel uses git there.
- `azazel connect` notices a dead link, stops on `Ctrl+C` while it waits to reconnect, and keeps its pairing when a proxy answers 401.
- `azazel serve` says when removing a PC could not be saved. The PC could come back after a restart before.
- Uploads no longer follow a linked `.azazel` folder out of the project, and more Windows device names are refused.
- A swarm that is aborted or fails while starting leaves no branch or worktree behind, and a `finish` that is aborted while it applies the result is still recorded.

## [0.54.7] - 2026-12-31

### Changed

- While no tool runs, the working indicator shows a changing phrase (`Pondering`, `Discombobulating`, `Herding cats`, …) instead of `working` or `thinking`. Set your own with `tui.indicator_text`; `["Working"]` keeps it plain.

### Fixed

- The star of the `claude` style no longer flashes as a green emoji in Windows Terminal.

## [0.54.6] - 2026-12-31

### Fixed

- Libraries with published security advisories are updated, in the program and in the web page.

## [0.54.5] - 2026-12-31

### Changed

- Cursor models that your plan does not include are no longer offered. The Cursor page of `/models` still shows them, dimmed and with the reason, and `azazel models --all` marks them `not in plan`.

### Fixed

- A Cursor model refused with "Buy credits" no longer marks the whole Cursor account as out of allowance.

## [0.54.4] - 2026-12-31

### Added

- Every question from an agent now takes an answer of your own: the choices always end with `Other…`, also for yes or no and where several can be ticked, and `e` opens the selected option so you can edit it before sending.

## [0.54.3] - 2026-12-30

### Fixed

- The context size shown for Cursor models, which also decides when a conversation is compacted, no longer drops to almost nothing after a tool call.
- When Cursor ends a sign-in, azazel says so and names the command to sign in again, instead of reporting a network problem and trying again.
- An `edit` call that names its fields the way other harnesses do (`oldText`, `old_string`, …) is carried out instead of refused.

## [0.54.2] - 2026-12-30

### Changed

- Agents are told to use the tool made for a job first, and to change files with `edit` or `patch` instead of a Python script, `sed` or a heredoc.

### Fixed

- Cursor models (`cursor/<model>`) now get the result of a tool call before they go on, instead of being told it comes later and answering without it.
- Cursor models no longer lose track of azazel's tools after a tool call, which made them look the tools up again and repeat calls, and no longer take the date note for a new request.

## [0.54.1] - 2026-12-30

### Added

- `azazel login cursor` signs in with a Cursor account (Grok Build or a Cursor plan); its models are listed and used as `cursor/<model>`, with azazel's own tools.
- `/usage` and `azazel usage` show what a Cursor account has used.
- `azazel usage` and `/usage` show what a SuperGrok or X Premium+ login (`xai-oauth`) has left of its weekly or monthly allowance.

### Fixed

- Grok requests (`xai`, `xai-oauth`) no longer ask for reasoning summaries and keep `xhigh` thinking where the model has it; used-up credits show as a limit and move on to the next model instead of looking like a failed sign-in.

## [0.54.0] - 2026-12-30

### Added

- `/style` picks one of 17 ready-made looks with a preview, and `/style <name>` switches to one; add `colours` to take its theme too.
- Seven more working indicators for `tui.indicator` (`star`, `bullet`, `dots`, `tide`, `comet`, `breathe`, `orbit`) and four themes for `tui.theme` (`clay`, `slate`, `violet`, `phosphor`).
- The input has fifteen shapes: set `tui.input` or pick Input shape in `/settings`. The status line gains the separators `slash`, `chevron`, `round`, `pills` and `gauge`, and the presets `claude`, `codex` and `pi`.
- Nine more tool call styles for `tui.tool_style` (`elbow`, `grouped`, `blocks`, `rail`, `metro`, `timeline`, `ledger`, `line`, `hidden`) and a new `tui.message_style` setting for how your own messages look (`band`, `tall`, `padded`, `plain`, `rail`, `time`, `right`, `stop`), both also in `/settings` under Appearance.

## [0.53.0] - 2026-12-30

### Added

- `azazel migrate` brings over Kilo Code too (`--from kilo`): its providers and models, API keys, skills, commands and workflows, agents and custom modes, rules, MCP servers, approval mode and chats.
- `azazel migrate` also reads Kimi CLI (`--from kimi`), Mistral Vibe (`--from vibe`) and DeepSeek TUI, now called CodeWhale (`--from deepseek`).
- `azazel migrate` brings over Gemini CLI too (`--from gemini`): its model, API key, skills, commands, agents, MCP servers, context files, approval mode, chats and memories.
- `azazel migrate` brings over Qwen Code too (`--from qwen`): its providers and default model, API keys, skills, commands, agents, rules, MCP servers, approval mode, chats and memories.
- `/usage`, `azazel usage` and the status line show what an OpenCode Go subscription has left of its 5-hour, weekly and monthly limits, for a key stored with `azazel login opencode-go`.
- `azazel migrate` can bring the own skills, commands, agents, rules and MCP servers of several projects in one run: give `--project` more than once, or `--all-projects`. A run that leaves other projects out names them, and `/migrate` offers them in a list of their own.
- `azazel convert` moves you over from another coding agent with the agent's help: it runs `azazel migrate`, asks what to bring, and then deals with what that leaves out. In a session, `/skill:convert` does the same.
- A new azazel home that finds another harness asks once whether to bring it over: with the agent, with `/migrate`, or later.
- `azazel migrate --from hermes` brings over the setup of Hermes Agent: providers and roles, keys, skills, MCP
  servers, the persona and project files, memories and conversations.
- `azazel migrate --from opencode` does the same for OpenCode, its custom agents and commands included.
- `azazel migrate --from continue` brings over Continue's models, keys, prompts, rules, MCP servers and chats.
- `azazel migrate --from crush` brings over Crush's providers, keys, commands, context files, MCP servers and chats.
- `azazel migrate --from goose` brings over Goose's providers, keys, extensions, hints, recipes, memories and chats.
- `azazel migrate --from cline` brings over Cline's providers, keys, MCP servers, rules, workflows, skills, agents and chats.
- `azazel migrate --from roo` brings over Roo Code's modes (as agents), MCP servers, rules, commands, skills and chats.
- `azazel migrate --from editors` brings over the MCP servers of Cursor, VS Code, Windsurf and Claude Desktop.
- `azazel migrate --from aider` brings over Aider's default model, keys, `read:` files and the chat history of a project.
- `azazel migrate --from openclaw` brings over OpenClaw's providers, default model, keys, MCP servers, workspace instructions, memories and skills. Its chats and sign-ins are not copied.
- `azazel migrate --from antigravity` brings over Antigravity CLI's instruction files, rules, skills and MCP servers, leaving Gemini CLI's own files to `--from gemini`.
- `azazel migrate --from copilot` brings over GitHub Copilot CLI's MCP servers, agents, skills and instruction files.
- `azazel migrate --from cloudroom` brings over Cloudroom's skills.

### Fixed

- The model list of OpenCode Go and Zen leaves out embedding and decision models, which cannot chat, and new models get their image support and thinking levels from it.

## [0.52.3] - 2026-12-29

### Fixed

- Reports of background agents reach a working lead at its next step, all at once. They waited until it was idle and then started a turn each, so old reports came in late and the lead repeated itself.
- `agent_wait` returns at once when the result it waits for came in just before the call.
- The summary of a long conversation no longer keeps agents' reports as if they were your messages.

## [0.52.2] - 2026-12-27

### Added

- A built-in `repo-cleanup` skill: ask azazel to clean up a git repository and it stops tracking screenshots, agent plans, logs and other working files, without deleting your copies.

## [0.52.1] - 2026-12-27

### Changed

- `Allow this session` and `Always allow` on a `screen` call now cover only the actions of that call: allowing a click no longer allows typing. A bare `screen` rule you saved earlier still allows every action.

### Fixed

- The numbers in a picture from `elements` keep off the text of tightly packed lists.

## [0.52.0] - 2026-12-27

### Added

- `screen` says when an action probably did nothing or only partly worked, and what to try next.
- `screen` can check an action's result (`expect`) and wait for something to appear (`wait_for`).
- Destructive Windows commands (`Remove-Item -Recurse`, `rd /s`, `format`, …) are asked about like `rm -r`.
- `screen` runs several steps in one call (`steps`).
- A built-in `computer-use` skill for working in desktop applications.
- Pictures from `elements` (with `image`) number the controls they show.
- `azazel doctor --live` checks that your providers answer; `--spend` also sends one small request.
- The `browser` tool shows the headers and body of a network request.

### Changed

- Sign-ins for Claude, Codex, Copilot and the Gemini CLI name current client versions; for Codex this keeps newly released models in the list.
- Deleting a drive root, your home folder, a system folder or a credentials folder is refused in every mode, `bypass` included.

### Fixed

- A control character in a window's text no longer breaks reading the window.
- A request refused as too large (HTTP 413) shrinks its images before the conversation is summarised.
- Saving a file at the moment azazel takes a checkpoint no longer loses that checkpoint (`checkpoints are off: … short read while indexing`); it is taken again.
- A message sent to a working agent at the moment its tool finishes, such as one between the workers of a swarm, is now read at its next step instead of a step later or not at all.
- A background session that is asked to end (`SIGTERM`, a shutdown) just as it starts now ends cleanly instead of staying in `azazel ps` as interrupted.
- A script that calls a tool with wrong arguments is told which field is wrong before anything runs.
- A script that uses more than 256 MB is stopped instead of exhausting the machine.
- A request without a system prompt no longer fails as `rate limited` with a Claude subscription.
- Looking for `rust-analyzer`, as `azazel doctor` does, no longer makes rustup download a project's whole Rust toolchain when it is missing.

## [0.51.3] - 2026-12-27

### Fixed

- On Windows, azazel could close without a word when it sent a desktop notification, leaving the terminal at the shell prompt with `[I` and `[O` typed into it on every change of focus.
- On Windows with WSL from the Microsoft Store, agents ran their commands in WSL instead of Git Bash, which emptied `$variables` in commands and garbled the keys you typed while a command ran. That `bash.exe` is now skipped like the one in `System32`; set `tools.shell` to its path to keep using it.
- On Windows, a program an agent starts no longer shares azazel's console, so it cannot change how your keys are read.

## [0.51.2] - 2026-12-26

### Changed

- Planning can use the web: `web_search`, `web_fetch` and `web_grep` are no longer refused in plan mode, but asked about as in `manual` mode unless an `allow` rule covers them. The `planner` agent is told to look up what the repository cannot answer and to name its sources in the plan.

### Fixed

- On Windows, commands reach Git Bash exactly as the agent wrote them. Two backslashes in a row arrived as one, which broke scripts, regular expressions and network paths in commands.

## [0.51.1] - 2026-12-26

### Fixed

- A git repository without a commit inside the project, such as one a build leaves in `target/`, no longer stops checkpoints (`checkpoints are off: git add --all: … does not have a commit checked out`). That folder is left out and everything else is saved.
- A DeepSeek model served without a tool-call parser now runs its tools: calls that arrive as `<｜DSML｜ …>` text at the end of a reply on an OpenAI-compatible provider are read as tool calls instead of being shown as markup (#35).
- Agents are now told to reply in the language you write in. Some models, DeepSeek among them, could switch to Chinese in the middle of an English session.
- The terminal of the web page no longer loses keys typed in the moment its screen is drawn, just after it opens or reconnects.

## [0.51.0] - 2026-12-25

### Added

- `azazel screen status`, `install` and `remove` (Windows): install Cua Driver 0.85.0, checked against digests built into azazel and its publisher's signature, into `~/.azazel/cua-driver` with Cua's licence and notices beside it. The `screen` tool fetches it by itself when first needed; `[screen] driver = "off"` turns that off.
- With Cua Driver (Windows), `screen` clicks, types, sets values, presses keys, scrolls and drags in a window in the background, by `ref` or by pixels of a window capture, without moving your pointer or taking the keyboard. It asks before it uses your real mouse and keyboard (`[screen] foreground`: `ask`, `allow`, `never`; bypass mode asks nothing, `never` always holds). A key, chord, scroll or text that no control of the window would receive in the background is refused instead of reported as sent.
- The `screen` tool has an `elements` action (Windows): the elements of a window by role, name and ref, read through Cua Driver. With the driver installed, `capture` and `zoom` of a window go through it too.
- Swarms: `/swarm <goal>` has the lead split a goal into parts that own separate files, and after you approve the split, workers build them at the same time, each in its own git worktree. Each part is tested, merged and tested again; a verifier checks the whole, and the result reaches your files as uncommitted changes. `/swarm`, `/swarm pause`, `/swarm resume` and `/swarm stop` control the run, and `[swarm]` limits how many workers run, for how long, at what cost and how often a part is retried.
- On Windows, you now see when an agent drives the desktop with the `screen` tool: a glow round the monitor it works on, a note at the top that `Esc` stops it, and its own cursor with its name, which travels to the target (150 to 250 ms) before the pointer jumps there and shows clicks, drags and typing. The overlay takes no input and does not appear in the agent's captures. `[screen] overlay = false` turns it off.
- An agent can ask you for credentials with the new `request_secret` tool instead of having you paste them into the chat: you type them into a masked form (terminal or web page) and they are written to a dotenv file. The model learns only which names were added or updated, and a later tool result that repeats a value has it hidden.

### Changed

- Secret files (`.env` and the like) are no longer shown by `/diff`, which says how many it leaves out, or sent to the model that drafts a `/commit` message, and "stage everything" no longer adds them: stage them yourself to commit them. The code index leaves them out too.
- The output of a `!command` is told to the agent with secrets hidden, as tool results are.

### Fixed

- On Windows, `azazel update` runs the `tar.exe` of the Windows system directory, not one found through the `SystemRoot` variable, and refuses a release archive with a link or an entry outside its own directory.
- An agent started by an agent that works in its own worktree now works in that worktree too, unless it gets one of its own. It worked in your folder before, and could change your files.
- `[screen] allow_apps` held only for the application in front when a `screen` call began: a call that named another window focused it and typed or clicked there. The named window is now checked before it is focused, the application in front again before the input is sent, and on Windows also the window under the pointer and the top-level window it is in. A Windows Store app is matched by its own program, not by the frame around it. `focus` refuses a window of an unlisted application.
- An untrusted project's config could replace your `[screen] allow_apps`, or empty it, which permits every application. The setting now needs the project to be trusted.
- An untrusted project's config could replace a trust-gated setting with an empty value or `false`: empty `triggers.github_authors` (then everyone with write access to the repository can start runs), or `tools.shell` (then the shell is picked automatically instead of the one you named). Every value of a gated setting is now ignored until the project is trusted.
- An untrusted project's `[presets]` added profiles, and so chose models, although `[profiles]` needs trust. `[presets]` now needs it too.
- An untrusted project could empty `tools.disabled` or `permissions.secret_paths`, turn `tools.redact_output` off, or raise or lift `limits.max_cost_usd` and `limits.max_turns`. It can now only make these stricter.
- An untrusted project could add folders to `permissions.additional_dirs`, even `/`, so that reading outside the project stopped asking, and could set `session.retention_days` or `team.agent_retention_days` to delete your old sessions and sub-agent transcripts. All three now need the project to be trusted.
- `azazel init` in a project with no detected check commands now writes a comment instead of an empty `verify.commands`. The empty line that earlier versions wrote makes no project ask for trust and is not reported; until the project is trusted it is ignored, so your own `verify.commands` stays.
- The remote page's Rewind list left out a prompt whose snapshot was still being saved until you opened the list again. It now appears as soon as the snapshot is done.

## [0.50.0] - 2026-12-24

### Added

- `azazel auth refresh [provider] [--account label] [--within minutes] [--json]` renews the stored sign-ins whose access token has that long left or less, with no model request, through the same renewal and lock every request uses. A refusal or a failed renewal exits 1 with the provider's words even while the token in hand still works, which a request's renewal would hide. A sign-in with nothing to renew it with is reported as `cannot_renew` and exits 0.

### Fixed

- A sign-in whose renewal worked but whose account could not be read afterwards is no longer lost: the new refresh token is saved, and the next use renews again and reads the account before sending anything.
- On Linux, `y` in the transcript and diff views and `/copy` now put the text where it can be pasted: through `wl-copy` under Wayland (Hyprland, Sway and others) or `xclip` under X11, and without them azazel keeps serving it while it runs. Under Wayland without `wl-clipboard` the terminal is asked to copy (OSC 52), and the message says so instead of claiming the system clipboard.
- The remote page no longer pulls you back down when you scroll up in a conversation, on a phone least of all: the smallest move up lets go of the bottom, momentum and a streaming reply leave you where you are, and older messages that load while you scroll keep your place (#32). Scroll back to the bottom or press Latest to follow again.
- `/continue` (also the RPC command `continue_run` and `azazel -c -p --continue-run`) now goes on with a run you stopped with `Esc` or one that failed, not only with one whose process was killed. A run you stopped still never restarts by itself.
- A request no longer fails when a sign-in is due for renewal and the provider's discovery page is down while the current token still works; the token is used and the renewal is tried again.
- A sign-in whose provider gives an absurdly long token lifetime is no longer stored as never expiring.

## [0.49.2] - 2026-12-20

### Changed

- Issue and pull request references (`#123`, `owner/repo#123`) and `@` mentions are now drawn in the accent colour, like image labels, in the input and in sent messages.

### Fixed

- A folded paste (`[paste #1 +49 lines]`) is now drawn in the accent colour in the input, like an image label, and stays accented in the transcript when a message queued with alt+enter is finally sent.

## [0.49.1] - 2026-12-20

### Added

- Images attached to the draft (pasted or dropped) now show as a row of cards above the input, each with its label, format, pixel size and file size, so you can see what will be sent. Too many for the width become `+N more`.

### Changed

- A sent message in the transcript now draws its `[Image #N]` labels and folded-paste tokens (`[paste #N +41 lines]`) in the same accent as the input editor, also after a resize redraw and for image labels of a resumed session. The same words typed without an attachment stay plain.

## [0.49.0] - 2026-12-19

### Changed

- A compaction summary now keeps your own messages from the summarised part word for word, newest first, as many as fit a budget taken from the context window (1k to 20k tokens) instead of only the last two; `compaction.keep_user_messages` now defaults to 50 and caps the count. A newest message over the budget is clipped to it. One long message (pasted logs) is cut at 8000 characters and marked `[clipped]`, and harness reminders are never kept.
- When a summary fails (an error, a reply cut off at the output limit, or summaries suspended after repeated failures) and the context is still over the compaction threshold, azazel now clears every old re-readable tool result outside the newest `keep_tool_results` without asking a model, and, if the context still fills the window, drops the oldest whole turns (the first message stays). It says so once in a notice and the session keeps everything for `session_recall`. The RPC has a new `notice` event with `text`.

### Fixed

- OpenAI Responses models keep the `phase` of each message (commentary or final answer) and get it back on the next request, as the Codex models expect; it is sent only to the provider that gave it.
- A sub-agent that leaves terminals running now names them in its result, so the lead can use or stop them.
- A sub-agent with a result schema whose report never matched it now returns that report and the validation errors to its caller instead of only "ended without a report"; terminals a sub-agent left running are named in its result.

## [0.48.1] - 2026-12-19

### Fixed

- The remote page no longer shows its reload screen when a tool call is opened before its input has arrived (#30); a card that cannot be drawn now fails alone.

## [0.48.0] - 2026-12-19

### Added

- The lead, when it tries to stop with items not done on a todo list it changed during this prompt (not in plan mode; sub-agents are not sent back), is sent back once per prompt with a note listing them; `guards.todo_reminder = false` turns it off.

### Changed

- Prompt tweaks: the rules ask for independent reads and searches in one message and no re-reading of what is already known, the compaction summary ends with "If you were in the middle of a task, continue it; a newer user message takes precedence.", and the `todo` tool says to skip it for one-step tasks and to finish every item.
- After a pause longer than the provider's prompt cache lives (5 minutes unless the provider reports otherwise), old re-readable tool results are elided at the next request even below `micro_threshold` and `micro_min_savings`, since the cache was lost anyway (with `cache.warming`, after `warm_minutes` plus that lifetime).
- The compaction summary now has fixed sections (objective, user requirements, decisions and why, work state with what was committed or pushed, next step, relevant files, errors still relevant), skips instruction files and the environment, and when an earlier summary exists the summariser updates it instead of summarising it again, so summaries stay short across compactions.
- Long tool output is cut once, with one note that names the lines (or bytes, for one very long line) left out and the `artifact://` copy that holds everything; `read` of that artifact now takes `offset` and `limit`. `shell` and `eval` no longer cut output to 100 + 300 lines before that; they keep up to 2 MB of the start and 6 MB of the end in memory, so huge output (a 20 MB line) cannot fill it. Hooks, scripts and connected PCs get the cut text, secrets are redacted before it is saved, the note pages the cut part, `read` of an artifact returns at most 2000 lines, artifacts are named by session; they are deleted with their session (`azazel sessions delete`, `azazel sessions prune`, `retention_days`), and the daily retention sweep removes `.txt` ones older than 14 days that belong to no session, leaving patches, screenshots and downloads alone. A huge error message is cut the same way.
- A tool call whose input does not fit the tool's schema (a missing required field, a wrong type, arguments that are not valid JSON because they were cut off) now fails with a result that names the tool, the field and the problem and lists the fields the tool takes, so the model can retry correctly at once.
- Server errors (5xx), overload and network failures are retried up to `retry.transient_attempts` times (5 by default) before the request moves down the model chain, with the usual backoff also when a stream breaks mid-way; other retryable errors, such as rate limits, keep `retry.max_attempts`.

### Fixed

- Opening a goal no longer breaks the prompt cache from the first MCP or script tool on: the goal tools (`goal_done`, `goal_blocked`) are now listed after every other tool, so the tools before them keep their place.
- A model id the catalogue has no entry for under its provider, such as a reseller's `deepseek-v4.1-flash-1214` (issue #29), now takes the smallest context window and output limit, and the capabilities all listings agree on, of the same model under other providers (a trailing date or build number, `:free` tags and `@region` suffixes are ignored). The overflow-behind-billing check uses that window too. Entries and `[models.*]` settings still win.
- Context compaction no longer stays off after three failed summaries once the context reaches the model's whole window, and the text sent to the summariser leaves room for its system prompt and previous summary (issue #29).
- `patch` keeps the file's own text for context lines of a loosely matched hunk by position, so a removed line that reappears later as context no longer shifts them.
- A provider that answers a request larger than the model's context window with a billing error ("Insufficient Balance") no longer ends the turn with that message alone: when the model's window is known and the request (images counted at about 1500 tokens each) is estimated well over it, it is treated as a context overflow, so the agent compacts once and retries. Billing errors from Anthropic, for unlisted models and for requests that fit keep the provider's own message.

## [0.47.0] - 2026-12-18

### Added

- Built-in skill `prompt-audit`: reviews your AGENTS.md, rules, skills, agent definitions, permissions, hooks and memories for outdated, redundant, conflicting or over-forceful instructions, and proposes edits without making them.

### Changed

- The built-in prompts ask agents to state only what they read, report failing checks with their output, stop and ask after two failed attempts, and name what is missing instead of leaving stubs. Briefs to sub-agents are asked to carry what is known, paths and lines, and whether the agent may edit. The note that a file changed under an agent is now a `<system-note>`.
- `edit` and `patch` find text that differs only in trailing spaces, indentation or typographic quotes and dashes when exactly one place fits, and say so; when nothing fits, the error shows the closest block with its line number and first differing line, and a repeated match lists its lines. An `edit` whose `old` equals `new` is refused.
- A tool result that is too long keeps its end as well as its start, so the errors at the end of build and test output stay visible; the note says how much was left out and how to `read` the full output.
- After a summary, the contents of the files you read or edited last (up to five, newest first, each clipped to about 5k tokens) are read from disk and attached to it, so the agent keeps working from the real files. Files still visible in the recent messages or no longer on disk are skipped, and so are files whose call failed or was denied, secret files and files outside the project; the text is redacted like any tool result, and small windows get no files.
- Only results that can be got again (`read`, `shell`, `grep`, `glob`, web tools, `edit`, `write`, `patch`, `job`, `pty`, `eval`, `browser`, `screen`, `lsp`, `debug`, `memory_search`, `session_recall`) are elided from old context; sub-agent reports, plans, answers and MCP results are kept.
- The summary request now sets an output limit of at most 16k tokens (and never more than `compaction.reserve_tokens` or the model's limit), so a summary always fits in the room left.
- `[limits] stop_hook_retries` (default `3`, `0` is no cap): a `stop` or `subagent_stop` hook, or a Luau `stop` handler, that keeps blocking sends the agent back for another turn only that many times; then the agent stops and a warning shows the last reason.

## [0.46.0] - 2026-12-17

### Added

- `login --status` and `get_logins` say why the provider refused a refresh token: `last_refresh` carries `error` (`status`, `code`, `description`) beside `at` and `ok`. The refusal is logged as a warning and named in the error a request ends with. The provider's text is stripped of control characters and of any token or secret it echoes.
- The lead's `message_end` frame carries `context_tokens` and `context_window`, the figures `get_state` reports, so a client reading frames (or a replay of them) has the context size at the reply that made it.
- A `todo` frame carries the lead's whole task list, in the shape `get_state` gives, whenever the list changes (a hand-off that clears it sends an empty one) and once when a session opens with one. A replay may not reach back to the last one, so on attach take the list from `get_state` and follow `todo` frames from there.

### Changed

- A refresh token the provider refused with `invalid_grant` is not sent again until you sign in again (`azazel login <provider>`), its token, client id or token URL changes, or 6 hours pass. Other refusals are not remembered: a 429 ends as a rate limit, a 408 or 5xx as a network error that is tried again, and another 400, 401 or 403 (a wrong client id, a proxy) as a sign-in error that names the reason and says to sign in again or check `[providers.<id>.oauth]`.
- For users of the `azazel-protocol` crate: `Refreshed` has a new `error` field and is no longer `Copy`.

## [0.45.2] - 2026-12-15

### Fixed

- A command whose output is cut off by the reader, such as `azazel models --json | head -n 1` or quitting `less`, now ends quietly with exit code 0 instead of panicking with `failed printing to stdout: Broken pipe`.
- The agent bar no longer covers the chat on a phone when the lead has started many sub-agents: it is one row that scrolls sideways, and agents that have ended fold into a single "N done" chip that shows them again when tapped.

## [0.45.1] - 2026-12-10

### Fixed

- The ChatGPT (Codex) login lists gpt-6.2-sol and gpt-6.2-astra: azazel told the backend it was an older Codex version, which hid models that need a newer one.

## [0.45.0] - 2026-12-08

### Added

- The Browser tab of the page of `azazel remote` and `azazel serve` has a strip of the agents' browser tabs (title, else host): a device that may control can switch to a tab, close it or open a new one, and a tab the agent opens or switches to shows there live. The strip scrolls sideways when the tabs do not fit. It uses a new command, `browser_tab`, with the same access as the other browser controls (control devices only).
- The agent bar of the page of `azazel remote` and `azazel serve` has a **Stop all** button that, after one question naming how many, stops every sub-agent of the session that is still working (it is off when none is, and the lead goes on).
- The Providers pane of `azazel serve` and `azazel remote` signs in to GitHub Copilot, xAI and ChatGPT (Codex, **Get a code**) with a device code: the page shows the code with a copy button, a link and a countdown while the server waits for the provider, then shows the provider as signed in (`POST /api/providers/{id}/login`, `GET /api/providers/{id}/login/status`).

### Changed

- Reading a window of a large file is faster: `read` with `offset` and `limit` on a file of 8 MiB or more streams the file once and keeps only the lines asked for, and no longer hashes it. At offset 400000 of a 50 MB file on Windows it takes 194 ms instead of 234 ms (wall of `-p`, baseline 125 ms, median of 11). An edit after such a read is still refused when the file changed, judged by its size, modification time and (on macOS and Linux) inode instead of a content hash, so a rewrite that keeps the size and sets the time back is not noticed.
- Reading or editing a 50 MB file is faster on Windows: `read` 204 to 186 ms and `edit` 312 to 297 ms (wall of `-p`, baseline 104-114 ms, median of 10): the file's fingerprint is hashed on several threads and `read` and `edit` make fewer whole-file copies.
- The page of `azazel remote` and `azazel serve` is easier to read in both themes: every colour of text (status words, labels, links, the red of a failure, the terminal's dim grey) now reaches 4.5:1 on every surface it is drawn on, hovered, chosen and selected rows included, and switches, radio buttons, checkboxes, idle dots and chart segments reach 3:1. The accent and the dark page are unchanged.
- With thinking off, the thinking chip shows an empty meter instead of a single dot, and the message box no longer grows a second row of controls while the agent works on a wide window.

### Fixed

- The message box of the web page is one row (56 px) in a 1280 px window with the sidebar open, as at 768, 1024, 1440 and 1920 px; it wrapped to 96 px tall, at rest and while the agent worked. Between 1101 and 1399 px the status chips are narrower (at most 80 px each) and the text field's minimum width is smaller.
- The first screen no longer waits 2 s on Linux and macOS when the terminal or SSH link never answers the keyboard-protocol query; the wait is capped at 500 ms (a terminal that answers is unaffected). Measured on macOS with a terminal that answers nothing: first frame 2070 ms median before, 569 ms after (10 runs, fresh home each).

## [0.44.0] - 2026-12-06

### Added

- Each release now publishes the Docker image `ghcr.io/sinnafuls/azazel` (`<version>`, `<major>.<minor>`, `latest`; linux/amd64 and linux/arm64), built from the release's Linux archives. `compose.yaml` and the `deploy/` stacks pull it (`AZAZEL_IMAGE` overrides it); see docs/hosted.md.
- `[serve] max_sessions` (default 8) limits how many background sessions `azazel serve` runs at once; starting another from the page is refused with a 429 until one ends.
- The Git panel on `azazel serve` has a **Write message** button that asks the small model (`roles.smol`, else `default`) for a commit message from the staged or all changes; it asks before replacing text you typed.
- On `azazel serve` and `azazel remote`, a background session whose process is gone (a container restart, a crash) shows as **Lost** on the page, with a **Resume** button that starts it again from its saved session (`POST /api/sessions/{id}/resume`).
- The page shows a notice when a newer azazel release exists, checked by the server at most daily (not with `update.check = false`): in a container it says to pull the new image, otherwise to run `azazel update`.

### Fixed

- `ast_grep` on a connected PC works again with `paths` naming a subfolder when the shared folder holds the PC's azazel home; only the folders it searches are checked, and the refusal says to name a subfolder.

## [0.43.0] - 2026-12-06

### Added

- Projects on a connected PC now have **Files** and **Terminal** on `azazel serve`, and the **Where** picker in New chat opens a PC's shared folders to pick a subfolder (`GET /api/folders?machine=<id>&path=<folder>`). Files are read through the PC with the usual limits (1 MiB, no binary or secret files); the terminal runs on the PC and needs that PC's `allow = "full"`.

### Fixed

- On Windows, files and folders whose full path is longer than 260 characters in a shared folder are no longer refused as outside it.

- Sharing a folder that contains azazel's own home on a PC no longer lets the server read it: reading, searching, listing and opening a terminal in the home are refused at every access level, and the home is left out of listings.

- A session started on a connected PC can no longer begin in a folder outside its shares (`..`, `.git` or a link pointing out); the PC checks the folder itself.

- On macOS and Linux the terminal of `azazel serve` and of a connected PC starts your own shell (`$SHELL`) instead of the first `bash` on `PATH`.

- On Windows, a refused write to an alternate data stream name (`file.txt:stream`) no longer leaves an empty temporary file in the folder.

- **Files** no longer lists or opens a project's `.azazel` folder (its settings and commands), as it already did not for `.git`.

- **Files** of a PC that is not connected now fail at once with "<PC> is offline" (HTTP 503) instead of waiting for it.

## [0.42.0] - 2026-12-05

### Added

- On `azazel serve`, each card on the Projects page has **Files** (a read-only viewer with quick open) and **Terminal** (a shell in the project folder that keeps its last 256 KiB of output for a reconnect). The routes are `GET /api/projects/{id}/files?path=`, `…/file?path=` and `…/terminal`.

### Fixed

- On a phone, the name of the connected PC beside a session's title on the hosted page is no longer cut to one letter: the title ends in an ellipsis first.

## [0.41.0] - 2026-12-05

### Added

- `azazel connect <server>` connects a PC to a hosted azazel, so the page can start sessions whose files and commands are on that PC. `[connect] folders` and `allow` (`read`, `edit` by default, `full`; or `--allow`) limit what the server may do there; `[serve] machine_wait_secs` is how long a call waits for an offline PC.
- The hosted page has **Settings > Machines**: the connected PCs with their online state, system, shared folders and access, **Connect a PC** (the `azazel connect` command with a one-time code and a Copy button, waiting until the PC connects) and **Revoke**. **New chat** has a **Where** picker for this server or an online PC and its shared folders, and sessions on a PC show its name on their row and beside their title.

## [0.40.1] - 2026-12-05

### Changed

- A session's first reply no longer waits for its first checkpoint: the snapshot starts while azazel starts up (unless a `user_prompt` hook is set), and tools still wait for it.

## [0.40.0] - 2026-12-04

### Added

- `azazel serve`: the web page has a Projects page (sidebar, Projects) listing the workspaces by recency, with Clone from GitHub (sign in with a token, search your repositories) and New folder; the Git panel of a project gets a branch switcher, New branch, Fetch, Pull, Push and Open pull request (Push and the pull request ask first); Settings > Providers shows the GitHub account with Sign out.

### Fixed

- An agent's slot is now freed before its result is published, so a script or agent that starts the next agents the moment one finishes no longer finds them queued (`agents.run` failed with "the agent left no result").

## [0.39.0] - 2026-12-04

### Added

- `azazel serve` can sign in to GitHub with a token (`PUT /api/github/token`, through `gh`), list and clone repositories into the workspaces, make folders, and run the Git panel's operations in a project: stage, unstage, commit, branches, switch, fetch, pull (fast-forward only), push and open a pull request. The routes need a control device and `remote.full_access`.

## [0.38.2] - 2026-12-04

### Fixed

- A bracketed paste whose end never arrives (`ESC [ 200 ~` without `ESC [ 201 ~`) no longer freezes the question popup and every key after it: the paste is delivered after a second of silence (#21).

## [0.38.0] - 2026-12-04

### Changed

- `azazel remote` on a phone: every control a finger presses is 44px tall (sidebar rows and folders, the Browser pane's buttons and address, the Panes drawer's Preview field, the heads of sheets and Settings, the link and sign-in pages), the Browser pane's header is the 52px bar of the other phone screens, the sidebar drawer is 310px wide, and the headers, drawers, covers and composer keep clear of the notch and the home indicator. Desktop sizes are unchanged.

## [0.37.0] - 2026-12-04

### Changed

- The remote page's ways in are redrawn after the design boards: linking a device, a link that did not work, a signed-out device, a server it cannot reach and a page that failed are each one centred card, and the link page takes a pasted link and copies the command. `azazel serve`'s sign-in asks for the two-step code in six boxes (a pasted code fills them) with "Use a recovery code instead", and Settings, Security lists the password and two-step sign-in as rows, names each signed-in browser ("Chrome on Windows"), and opens changing the password and setting up two-step sign-in in a sheet with numbered steps and Copy and Download for the recovery codes.

## [0.36.0] - 2026-12-04

### Changed

- `azazel remote`: the sidebar lists sessions by project folder, newest first, each row ending in its state (a dot while it works, Needs you, Failed, or its age), and Needs you opens a page of its own that says what each session waits for and lets you deny an approval or approve a plan from there.

## [0.35.0] - 2026-12-04

### Added

- The remote page's settings have a Providers pane. With full access (`azazel serve`, or `azazel remote` with `remote.full_access`) it lists the model providers, saves an API key, starts a browser sign-in and finishes it with the code or address pasted back, and signs a provider out. A saved key is never shown back.

### Changed

- The remote page's settings window is redrawn after the design boards: the list of panes with a search field at the left, every setting a row in a bordered group, and 32px controls throughout; on a phone it fills the screen, with the list as its first page. General gains "Install as an app", Keyboard shortcuts gains "Restore default keys", and permission rules are one row each with Remove.
- The panes of the web page's session view are restyled: usage is a context meter over a table of its numbers with the build plan below, agents are a tree with their times and Stop buttons, a session with sub-agents has a row of agent chips over its chat (with Stop on an agent's page), the code pane shows the branch in a box, file rows with + and − counts and a full-width Commit button, a file opens with its name and folder path above the code, and the terminal has a Shell tab with its folder and close button and, on a phone, keys as tall as a finger.
- The remote page's message box is one rounded box: a + button attaches an image, uploads a file, mentions a file or starts a command, and the mode, the model and the thinking level sit beside Send. Approvals, questions and plans are a card above the message box at every width (in its place on a phone) with Allow once first and Deny last, a denial can say what to do instead, several questions are answered one at a time with Back and Next, and the arrows of the card step through several waiting requests. With `azazel serve` the page asks "Trust this folder?" before a session starts in a folder nobody trusted.

### Fixed

- Opening a sub-agent's page on the web page by its address, or reloading it, shows what the agent said before; it used to show only its live tool call.

## [0.34.0] - 2026-12-04

### Changed

- The remote page has its pinwheel logo and icons back, and its dark theme is near-black again. The orange accent is replaced by emerald in both themes, and the dark theme now meets 4.5:1 contrast for text everywhere.
- The web page's session view has a new frame. The six tabs of the right pane are buttons in the session header (Code, Terminal, Browser, Preview, Usage and agents) that open one pane at a time beside the chat; the terminal opens under the chat. At 1024 px and below the buttons fold into one Panes menu, from 769 to 1100 px an open pane folds the sidebar to its rail of icons, and at 768 px and below a pane covers the chat with a way back. The sidebar lists the sessions by project folder under New chat, Needs you and Resume, with what the device may do beside Settings at the bottom.

## [0.33.0] - 2026-12-04

### Added

- The status bar's `cost` item shows the whole chat's cost with its sub-agents, `$1.20 ($0.42)` (total, then the lead's share), once a sub-agent has cost something; `/cost` and the web page's Usage settings show "with sub-agents" / "Total with agents" too. Only for token-priced models (issue #20).

## [0.32.0] - 2026-12-03

### Changed

- The web page of `azazel remote` has a new look: ember on warm greys in the dark and light themes, Inter and JetBrains Mono served by the page itself, 36px controls with 8px corners, and the Azazel wordmark and app icon. Settings > General no longer offers an accent colour; "Match terminal" still takes the terminal theme's page, text, accent and status colours.

## [0.31.0] - 2026-12-03

### Added

- Model providers over HTTP on `azazel serve`: `GET /api/providers`, `PUT /api/providers/{id}/key`, `DELETE /api/providers/{id}` and a two-step browser sign-in, for a page to use. See [models-and-logins.md](docs/models-and-logins.md#signing-in-on-a-server).

## [0.30.0] - 2026-12-03

### Added

- Two-step sign-in for `azazel serve`: turn on an authenticator-app code from the security page (QR code, 10 single-use recovery codes); sign-in takes `totp` or `recovery`. See [hosted.md](docs/hosted.md#two-step-sign-in).

## [0.29.0] - 2026-12-03

### Added

- Skill curator: `azazel skills curate [--dry-run]` lists skills nobody used for `skills.stale_days` and, with `skills.archive_days` set, archives unused skills an agent or a review made (pinned and your own are never touched). It also runs at start, at most once a day per skills folder, and uses no model.
- An optional review after each turn saves what was learnt as memories, and as skills with `review.skills` (`[review] enabled`, off by default; runs on the `review` role). See [memory.md](docs/memory.md#review-after-each-turn).

## [0.28.0] - 2026-12-03

### Added

- Port previews: with `remote.full_access`, the page's Preview tab opens a dev server the agent started on the host's localhost (HTTP and its hot-reload WebSocket) in a new tab, through a link that works for one hour and only for that port. See [remote.md](docs/remote.md#previews).

## [0.27.1] - 2026-12-03

### Changed

- `azazel remote` serves its web page with Brotli to browsers that accept it, and with gzip to the rest.

### Fixed

- Background sessions of `azazel remote`, `azazel serve` and `/remote` read the voice settings (and the shell setting of browser terminals) with the environment and `--set` overrides the server was started with, so `AZAZEL_VOICE__STT` and `--set voice.stt=...` now take effect for them. A project's trust-gated settings still do not count.

## [0.27.0] - 2026-12-03

### Added

- `azazel login --status [--output json]` lists the stored sign-ins with when each was made (`signed_in_at`, now kept with the login), when its access token stops working and how the last renewal went. The RPC command `get_logins` answers the same, and `login_begin` and `login_finish` sign in again without a terminal on the machine: begin answers with the page to open, finish takes the address the browser ends up at, or the code. `get_logins` is for control links on `azazel remote`; `login_begin` and `login_finish` need full access, since they replace the sign-in every session on the machine uses.

## [0.26.1] - 2026-12-02

### Fixed

- Messages queued for an agent run in the order they were sent: a sub-agent's result no longer reaches the lead after the start or the result of the agent queued behind it.
- A background session started again after it was killed now runs the follow-ups that were queued, keeps the model it last used, and gives resuming clients a `gap` (its `epoch` changes), so they drop the half-shown message. A background session given a `.jsonl` session file that does not exist yet creates it. These shipped in 0.25.1 without a note. See [background-and-remote.md](docs/background-and-remote.md#when-a-background-session-dies).

## [0.26.0] - 2026-12-02

### Added

- The `azazel remote` page can be installed (manifest and service worker) and sends push notifications when a session needs you, fails or finishes, with a fixed line and no session text; turn it on in Settings, Notifications. New routes `GET`, `POST` and `DELETE /api/push`. See [remote.md](docs/remote.md#install-and-push-notifications).
- Voice input on the remote page: a microphone button in the composer (shown when `[voice] stt` or `stt_command` is set) records, transcribes on the server through `POST /api/transcribe` and puts the text in the input to edit. A failed transcription keeps the recording for a retry.

## [0.25.1] - 2026-12-02

### Added

- Tabs of `azazel remote` in one browser cooperate: signing in or out in one updates the others, the unsent draft of a session is shared between them (and now kept in `localStorage`, so it also survives closing the tab), and one tab at a time raises notifications. See [remote.md](docs/remote.md#several-tabs).

### Fixed

- Background sessions replay their log from the file in a bounded way (at most the newest 8 MiB per attach, then `gap`), `snapshot.tail` holds at most 256 KiB, and a log over 64 MiB is cut to its newest 16 MiB while nobody is attached and the lead is idle.
- The documentation no longer claims a session forgets request names after 256: they are kept as long as the session file, and says that a host killed after its run finished leaves only the session file.
- `azazel rpc --attach` whose background session's process was killed now exits with code 1 and says so on standard error, within about a second; it exited 0 after two seconds with no message.
- A malformed `attach` (`since: -1`, `"abc"`, `1.5`) now answers with the parse error instead of asking to send `attach` first.
- A `follow_up` or `steer` sent with a `request_id` already used now answers `duplicate: true`, as `prompt` does, instead of an empty success.
- A background session (`azazel host`) that gets SIGTERM (Unix) or Ctrl+Break or a console close (Windows) now ends like `stop --now`: the session is written, the interrupted run is recorded and the entry is removed.
- The processes a tool starts end with the background session: on Windows they are in a job that closes with it, on Unix a watcher kills their process group within a second of the host's death, so a killed host no longer leaves a shell command running.

## [0.24.0] - 2026-12-02

### Fixed

- Background sessions: a replay sends the requests that were answered, each followed by `request_closed`; `snapshot.requests` carries the requests that wait; a question from `ask_user` that waits when the host dies is asked again after the restart; request ids (`r1`, `r2`, …) no longer start again after a restart, so a late answer cannot answer a newer request.

### Added

- A `failed` frame carries a `kind` (auth, rate limit, network, context too long, provider, compaction). The remote page offers Retry, Switch model or Compact to match, says how to sign in again, and notes when a running turn has produced nothing for two minutes.
- `azazel remote` has a Terminal tab: a shell in the session's folder drawn with xterm.js (loaded on first use), with an on-screen row for Esc, Tab, Ctrl and the arrows, copy and paste, and a redraw at the same width after a reconnect. It is only for a control link on a server with `remote.full_access`; shells are capped at 3 per device and 8 per server, end when the device signs out or expires or the session ends, and each opening is logged with its address. The page stops retrying on an expired sign-in or a full server, and shows when the shell ended. See [remote.md](docs/remote.md#the-terminal-pane).
- `azazel remote` cuts the text of a tool result sent to the page at 64 KiB and marks it `truncated_bytes`; the tool card shows Show all, which fetches the rest with the new `get_tool_output` command (view links too; secrets stay hidden).
- On the `azazel remote` page you can edit a text file in the Code tab (Edit, then Save or Ctrl/Cmd+S) and attach files from the composer's upload button. The page asks before you leave unsaved edits, says why Edit is unavailable when some lines are hidden as secrets, refuses files over 25 MB, and sends a photo it cannot decode as it is.
- `POST /api/uploads` in `azazel remote`: a control device sends a file (up to 25 MB) into `.azazel/uploads/` of the session's folder under a cleaned name that never replaces another file. The folder ignores itself in git, and an `AGENTS.md` uploaded into it is not read as instructions. The composer has an upload button with progress and cancel.
- `write_file` RPC command: control links replace a text file of the session's folder, with a base hash so a file the agent changed is refused (`conflict`), through a temporary file and a rename. Refused to view links and in plan mode. The Code tab edits and saves text files (Ctrl/Cmd+S, also from the phone sheet) and shows a banner when the agent changes the open file; a rewind cannot undo a page edit made between prompts.
- The remote page has a command palette (Ctrl/Cmd+K) that runs any action, Ctrl/Cmd+1 to 9 jump to a session, and Settings → Keyboard shortcuts records, removes and resets every key. The choice is kept on the server (`GET` and `PUT /api/keys`).
- In `azazel remote`, the Code tab opens a file by name with `Ctrl+P` and has a Search view for text in the session's folder; a hit opens the file at its line. The sidebar's Messages search finds text in every saved session and opens the session at that message. The RPC commands are `find_files`, `search_text` and `search_sessions`.
- In `azazel remote`, messages queued while the agent works can be edited, moved up or down, removed or sent now from the page, and the terminal sees the same queue. The RPC commands are `queue_edit`, `queue_remove`, `queue_move` and `queue_send_now`; queue entries carry an `id`, and a `queue` frame carries the whole queue after a change.

### Fixed

- The Linux release starts on Ubuntu 22.04 and 24.04 and on servers without a display: it is built on Debian 12 (needs glibc 2.34 at most, not 2.43) and without the `screen` tool, which was the only reason it linked `libgbm`, `libwayland-client` and `libxcb`. The release workflow now fails when a Linux binary needs a newer glibc or a graphics library.
- Print mode no longer ends before the lead has read the result of a background script that finished just as the lead's turn ended; the lead gets its turn with the result.
- `/review` means one thing everywhere: `/review 12` or `/review #12` reviews pull request 12 (terminal UI only; RPC and the web page refuse a number), and `/review` or `/review <ref>` reviews local changes. The terminal UI used to refuse anything but a number.
- An agent that is not offered the `task` tool (with `--tools`, `--disallowed-tools`, `[tools] disabled` or a primary agent that leaves it out) no longer gets the `# Team` list of sub-agents in its system prompt, about 1.9 KB for the built-in ones.

### Added

- The remote page marks the current find match, offers Load earlier when a search may need older messages, lists Find in Settings → Keyboard shortcuts, and keeps unread marks in the browser across reloads and tabs. The session list now reports the last run's error and how many sub-agents are at work, so every row can show those marks.
- The remote page can find text in the conversation: Ctrl/Cmd+F opens a find bar with the number of hits, Enter and Shift+Enter step through them, and Esc closes it. Turns the page has not drawn yet are searched too.
- The remote page has a Needs you list that gathers the sessions waiting for an approval, a question or a plan, and every session shows one status icon (working, waiting for you, failed, idle).
- Approvals on the remote page have three buttons, Deny, Allow for session and Allow once; the one you pressed shows a spinner until the answer arrives.
- The conversation on the remote page stays at the bottom while the agent writes and stops following when you scroll up; a Latest button takes you back. Older messages load as you near the top and keep your place.
- The conversation on the remote page is a log for screen readers, and a change of state (working, waiting for approval, idle) is announced politely.
- The Git view of the remote page can stage, unstage, discard and commit (`git_stage`, `git_unstage`, `git_discard`, `git_commit`): buttons per file or folder, a confirm dialog for discard and a commit box with amend. Control links only; nothing is pushed.
- A sign-in page for `azazel serve` (`/login`, with a code step for authenticator apps and a `next` link back to where you were) and a security page (`/settings/security`): change the password, see and revoke signed-in sessions, read recent sign-in attempts. See docs/hosted.md.
- The Code tab of the remote page has a read-only Git view: the branch with ahead and behind, the changed files as a tree with staged, partly staged, unstaged, new and conflicted state and +/- (a folder shows the strongest state below it), and a History view with a commit graph where a commit opens its files and diffs. View links need `[remote] view_files = true`.
- The remote page has a read-only Code tab: the files the session changed with their diffs, and the session's folder with a viewer that opens files up to 100 MB. Secret files and paths outside the folder are never shown. View links need `[remote] view_files = true`. An untracked symlink in a diff shows its target.
- A Docker image for `azazel serve` (`Dockerfile`, `compose.yaml`, `.env.example`): `docker compose up -d --build` runs the server with the account from your `.env`, its data in one volume; CI builds the image and signs in to it. `deploy/` has ready setups behind a reverse proxy with HTTPS: Caddy, Traefik and Nginx Proxy Manager. See docs/hosted.md.

### Changed

- `[team] worktree_target` now defaults to `own`. With `shared`, worktrees of one workspace with different code reused each other's workspace-crate artifacts (cargo names them by their path in the workspace, so freshness came down to file times), and builds or clippy runs could silently use another worktree's code. `shared` still works but is only safe when worktrees do not differ in workspace crates; `sccache` shares compiled crates safely.

### Fixed

- On the remote page, a tab left open across an upgrade that follows a link now loads the page it was going to, not the one it was leaving, when the page's old files are gone.
- Stopping agents or ending a session no longer deletes a worktree or branch that holds commits on no other branch, or uncommitted changes. They are kept and the report or session note says where; `worktree_discard` keeps such a branch and gives the `git branch -D` command.
- Code-first mode no longer hides the team tools (`agent_send`, `agent_stop`, `agent_wait`, `agent_list`, `agent_status`, `worktree_apply`, `worktree_discard`) from the lead: they stay in its tool list, so the lead can still manage sub-agents. (`task` was never hidden.) `worktree_apply` and `worktree_discard` are also in the default `[tools] defer` list, so on Claude 4.5 and later the model finds them through tool search.
- A worktree kept at the end of a session no longer makes the next isolated agent of that project fail with "worktree already exists": the new agent takes the next free name. At the end of a session azazel prints where each kept worktree is and the `git worktree remove` and `git branch -D` commands that clean it up.
- The check for unsaved work counts commits against real branches and remote-tracking branches, not a detached `HEAD`, and also keeps a worktree whose own detached `HEAD` holds commits no branch has. `worktree_discard` refuses a worktree with uncommitted changes when no patch of them was saved, and names the patch when one was; `worktree_apply` keeps the worktree when it changed after the patch was saved. A locked worktree is never deleted.

### Changed

- Startup is faster: the first request of a prompt no longer waits for the checkpoint snapshot, which is taken in the background; tools and `!` commands still wait for it, so a rewind restores the files as they were.
- Agents can no longer end azazel through kills hidden in `powershell -EncodedCommand` scripts, bash brace expansion, `killall` globs, script files they run (the refusal names the file) or process names held in variables. A PID in a variable is still allowed.
- The kill guard also refuses a kill hidden behind a variable before a command or wrapper (`timeout $T killall azaz?l`, `$SHELL -l -c 'pkill azazel'`); plain uses such as `$CARGO build` stay allowed, and a command with more wrapper readings than it can follow is refused with its own message.
- The remote page has a quieter, tighter look. Finished turns recede, live steps shimmer instead of spinning, and text is larger on phones.
- Long sessions scroll faster on the remote page.
- Large tool output on the remote page shows its start and end, with *Show N more lines* for the rest.
- The remote page survives upgrades, restarts and a waking phone: it reloads itself once when a file of the page is gone on a newer build or the server comes back as another version (never while you are typing or an approval is open, and a message you typed and did not send is kept per session and comes back), shows a Reload screen instead of a blank page when something breaks, waits 3 failed attempts and 5 seconds before saying it cannot reach the computer, and returns a signed-out device to the session it was on. On a phone it explains once how to add the page to the home screen, and it no longer bounces.

### Fixed

- On iPhone the message box on the remote page stays above the keyboard.

### Fixed

- Agents can no longer end azazel itself: a command that kills processes by a name that can match azazel (`taskkill /IM azazel.exe`, `pkill azazel`, `Stop-Process -Name azazel`) or that ends every process (`Get-Process | Stop-Process`, `ps -eo pid= | xargs kill -9`, `kill -9 -1`, `taskkill /F /FI "STATUS eq running"`) is refused. Kills narrowed to one process (by id, `pkill -P`, a `WINDOWTITLE` filter) are still allowed.

## [0.23.0] - 2026-11-28

### Added

- `azazel serve`: the server of `azazel remote` as a program for a machine nobody sits at, behind the user name and password of one account (argon2id, sessions you can list and revoke, limits on guessing, optional TLS and trusted reverse proxies). The first account comes from `AZAZEL_ADMIN_USER` and `AZAZEL_ADMIN_PASSWORD` (or `AZAZEL_ADMIN_PASSWORD_FILE`); `azazel serve password` and `azazel serve sessions [--revoke-all]` manage it. New `[serve]` settings; see docs/hosted.md.
- `azazel update` refuses to run when `AZAZEL_IN_CONTAINER` is set and tells you to pull the new image.
- `azazel remote` page: when the connection to your computer keeps failing, a banner says so with a Reconnect button that retries at once. Before the banner the page retries with a growing delay of up to 15 seconds; after it, every 15 seconds give or take a fifth. A page that went quiet is probed with the new `ping` command, and a connection that never completes its handshake is replaced.
- `azazel rpc`: the `ping` command; `request_id` on `steer` and `follow_up` (input sent again with the same one is taken once) and on the `user_input` frame; `epoch` on `attach` and its response, and `last_at` in the response; the `gap` frame of a shared terminal.
- A loop guard notices when an agent repeats a failing call with the same result, keeps failing with one tool or goes round in a cycle, and caps web calls and sub-agent starts per prompt. After a file change the counts are cleared, so a refused call gets `stuck_after` fresh failures; after another successful `shell` or `eval` call it runs once more. A call that fails 4 × `stuck_after` times, or a cycle whose results differ every round, is refused all the same, and a wait-and-poll pair (`shell sleep` and `job output`) is never a cycle. In runs nobody watches (`-p`, `azazel goal`, `azazel mcp serve`, schedules and triggers) a refused repeated failure or cycle stops the run as failed; the first reply with a refusal gives the model one more turn, and interactive clients, or a background session with a person attached, are never stopped (a schedule's own run has no client; trigger runs and a prompt sent to a running session attach as automated) (`[guards]`: `stuck_after` now covers every tool, plus `tool_fail_after`, `cycle_after`, `max_web_per_turn`, `max_spawns_per_turn` and `stop_unattended`). `azazel rpc`'s `attach` takes `automated: true` for a program that drives a session with nobody behind it.
- Agents can write their own skills: the `skill_write` tool creates, patches and archives skills of the project (`.azazel/skills`), asks for approval like `write`, and is on by default (`skills.agent_write = false` turns it off). It never changes skills you wrote, pinned skills or built-in ones, patches only a skill the agent has read in the session, and archives to `.azazel/skills/.archive/` instead of deleting. The tool is off (agents do not see it) with `skills.agent_write = false`, when `write` or `edit` is disabled (`--disallowed-tools` or `[tools] disabled`), for an agent whose definition disallows `write` or `edit`, and with `--no-skills`; `write`, `edit` and `patch` still ask before touching skill folders. Who made each skill is kept in `.azazel/skills-state.json`, guarded by a lock file in the azazel home. A new skill is loadable at once and appears in the prompt's skill list from the next session, so the prompt cache stays valid. See [skills agents write](docs/skills-and-commands.md#skills-agents-write).
- `azazel skills list` shows who made each skill, how often it was used and when last; `--stale` lists your skills unused for `skills.stale_days` (60). New `azazel skills pin`, `unpin`, `archive` and `restore`.

### Changed

- `write`, `edit` and `patch` now ask before writing in a skill folder of the project (`.azazel/skills`, `.claude/skills`, `.agents/skills`, and copies of them in agent worktrees) or to `.azazel/skills-state.json`, in every mode but `bypass`; `plan` mode refuses. A skill an agent made whose file was changed by hand stays restricted and locked against `skill_write` until you claim it with `azazel skills pin`; `azazel skills list` and `/skills` mark it `changed by hand`.
- The reason of a `Stop` hook reaches the model wrapped in `<stop-hook>`.
- A compaction summary now ends with the file paths, URLs, commit hashes, error codes and `backticked` names the summarised part mentioned, and keeps your last two messages there word for word (`compaction.keep_user_messages`, `0` keeps none). A second summary keeps your earlier words too, harness notes are not kept as yours, and URLs lose credentials and queries and secrets are left out of the name list.
- One-off requests (session names, routing ratings, quick judgements) no longer ask Anthropic, Bedrock Claude or OpenRouter Anthropic models to write a prompt-cache entry that is never read again.

### Fixed

- A background session no longer shows other clients, logs or queues a prompt, steer or follow-up that the session refused (for example while a hand-off is being written). A prompt sent again that a shared terminal already took is answered with `duplicate: true`, and the `azazel remote` page then does not add it to the conversation a second time.
- The `azazel remote` page no longer applies a frame twice after a reconnect, and a reconnect no longer skips the frame sent just as the connection dropped. A prompt sent while the connection dropped is sent again once, not lost or doubled.
- A browser on a shared terminal that falls behind is told to attach again instead of sitting on an open connection that brings nothing.
- The page's reconnect delay starts over only after a connection stayed open for a few seconds, so a host that accepts and drops at once is no longer hammered.
- Compaction no longer keeps the reasons of `Stop` hooks as your messages after a resume, and secrets are redacted before names are collected for the summary.
- A new session lists the skills written in the previous one.
- File tools now ask before writing a project's Luau extensions (`.azazel/extensions`), custom commands (`.azazel/commands`, `.claude/commands`) or any folder skills are loaded from, including `~/.claude/skills`, `~/.agents/skills` and the folders of packages, `--skill` and `-e`, in every mode but `bypass`. An agent could otherwise add code that runs without a prompt in a later session.
- A checkout that converts line endings no longer marks every skill an agent made as changed by hand; an agent's skill entry from an older version, which has no seal, stays locked until you pin it.
- `skill_write` claims a new name under the state lock and undoes only what the call itself wrote, so a lock timeout no longer deletes another process's folder or file.

## [0.22.1] - 2026-11-27

### Fixed

- `get_state` of `azazel rpc` sent right after `set_model` names the new model chain, instead of sometimes the one before it.

## [0.22.0] - 2026-11-26

### Added

- A running `shell` or `eval` call (Python, JavaScript or Luau) shows its newest 12 lines of output live in its card as they are printed, partial lines and `\r` progress bars included, instead of staying blank until it ends. `shell` sets `PYTHONUNBUFFERED=1` so Python programs print as they run. The `tool_update` frame of `azazel rpc` has a `replace` field for these updates, and the `azazel remote` page shows them too.

### Fixed

- The rewind list (Esc twice, `/rewind`) opens at once in long sessions: it used to run one `git diff` per checkpoint before appearing, which took minutes. The rows come from the session alone, and what changed in the files since each checkpoint fills in a moment later, from a single git run in the background.
- Rewinding to an earlier prompt, or jumping to it in `/tree`, puts back only what you typed: the `<memory>` block recalled for it and the files attached for `#<n>` mentions are no longer copied into the input.
- Long text in popups (`ask_user` questions, their context and code, plans, permission prompts) no longer runs off the box: it wraps at the box width and scrolls with PageUp/PageDown, the mouse wheel, Home/End, and the arrows on a form's `Send` tab, with `↑ N more lines` / `↓ N more lines` rows, while the options stay in view and the selected option is shown in full.

### Changed

- Release builds use a `dist` profile with thin LTO, and the release workflow caches dependencies and builds Intel macOS on its own runner, so a release takes much less time. The binary is about 4% larger.
- `@` file completion lists the project's files in the background, so typing `@` in a large project no longer freezes the input; the menu shows `indexing…` until the list is ready.
- `/tree` and the agent view open faster in long sessions (about 5 times faster for `/tree` at 30,000 entries), and the status line reads the agent list once per frame instead of up to three times.

## [0.21.4] - 2026-11-25

### Fixed

- An MCP server that could not be reached when the session started (a local server started later, such as a reverse-engineering tool's) no longer stays out of the session for good. azazel keeps trying it every 60 seconds, and tries it again at once at the start of each turn, when one of its tools is called and when `tool_search` runs, so its tools appear without `/mcp reconnect` or a restart.

## [0.21.3] - 2026-11-24

### Fixed

- With `[tools] code_first = true` the `screen` tool stays in the tool list. Hidden behind `eval`, models could not get its captures back as pictures, so they drove the desktop from scripts of their own, without its Esc abort, session lock or `[screen] allow_apps`.

## [0.21.2] - 2026-11-24

### Fixed

- MCP servers that check the protocol version (Cue4ParseMcp 1.2.0 among them) connect again. azazel asked for version 2026-07-28 in its `initialize` handshake, which such servers refuse with error -32022, so their tools never appeared; it now asks for 2025-11-25, the newest version that uses `initialize`.

## [0.21.1] - 2026-11-22

### Fixed

- Long sessions no longer slow the interactive UI: typing and the agent's activity kept up only in fresh sessions, because every frame copied the whole conversation to find the session's profile and scanned it for its name and pin. These are now kept up to date as the session grows.

## [0.21.0] - 2026-11-22

### Added

- `screen` (desktop control) is safer: pressing Esc while an agent drives the desktop stops the turn and refuses further input in it (Windows; best effort elsewhere), and clicks, drags and key holds stop as soon as the turn is cancelled. Only one session drives the mouse and keyboard at a time; another is told which session holds them. `[screen] allow_apps` (default empty, any app) limits input to the applications listed.
- `screen` has new actions and options: `zoom` reads a region at full resolution without changing where clicks land, `cursor` reports the pointer, `open` starts an application or opens a file; clicks take `count` (up to a triple click) and `modifiers`, `scroll` takes `dx`, `key` takes `repeat`, and `drag` starts at the pointer when `from` is left out. Long or non-ASCII text is typed through the clipboard, which is restored afterwards.
- The `screen` tool tells the model that what is on screen is untrusted, to check each action with a new capture, and to ask before anything that cannot be undone.

### Changed

- `screen` captures are sent and saved as JPEG, which costs fewer tokens than PNG. Each window, display and region keeps its own capture, and a pointing action on a window that moved or changed size since its capture asks for a new capture instead of clicking in the wrong place.

### Fixed

- `screen` `focus` on Windows no longer fails, or leaves input going to another window, when Windows refuses the switch to the foreground; it retries and checks the window is in front. A click, drag, scroll or key that names its `window` brings that window to the front first, so the first click is no longer lost to activating it.
- `azazel remote`: the tool cards of a sub-agent that was stopped, failed or finished no longer show Running forever; they show Stopped ([#9](https://github.com/sinnafuls/azazel-cli/issues/9)).

## [0.20.0] - 2026-11-21

### Fixed

- Reading a PDF whose fonts the parser cannot read no longer prints `failed to parse` panic messages over the terminal UI, one per page; the pages it cannot read are skipped as before, and the log gets one line per file.

### Added

- `/security-check [path or focus]` checks the project's lockfiles, runtimes, base images and CI pins for known vulnerabilities and end-of-life versions, with osv-scanner or trivy when installed (else the OSV API), the CISA KEV catalogue and endoflife.date, and reports what to upgrade now, soon or not at all, with the exact version and command. It changes nothing. The same instructions are the built-in `dependency-audit` skill.
- `[team] wait_secs` (default 300; `0` waits for every agent): a `task` call that has waited this long returns with the reports that are in and names the agents still running; their reports arrive later as messages ([#8](https://github.com/sinnafuls/azazel-cli/issues/8)).

### Fixed

- A sub-agent waiting for its own agents no longer holds a `team.max_parallel` slot, which could leave its queued agents unable to start and hang the agents above it ([#8](https://github.com/sinnafuls/azazel-cli/issues/8)).
- The terminal UI no longer falls behind a fast stream of text: it takes in everything the session has already said before it draws, instead of drawing once per event ([#8](https://github.com/sinnafuls/azazel-cli/issues/8)).
- A tool call whose end the UI missed no longer shows as running forever; it is cleared when the agent's next request starts ([#8](https://github.com/sinnafuls/azazel-cli/issues/8)).

## [0.19.0] - 2026-11-21

### Added

- Saved Luau scripts: `/script save <name> [description]` keeps the last successful Luau `eval` of the session; `/script list`, `/script show` and `/script delete` manage them, as does `azazel scripts list|show|delete`. User scripts live in `~/.azazel/scripts/`, project scripts in `.azazel/scripts/` (trusted projects only). A script runs another with `tools.run(name, input)`, and `tools.search` finds saved scripts too.
- A background Luau script pauses at a tool call that needs your approval and asks you (the request names the job); once you allow it, the script runs again with its earlier results replayed, so nothing runs twice. `step(name, fn)` keeps a value such as `os.time()` the same across runs. `[tools.eval] background_approval = "pause" | "deny"` and `background_pause_secs` choose what happens; `azazel -p` still refuses. The RPC `approval_request` frame has an optional `job` member.

### Changed

- Code-first mode lists the tools it hides by name only (MCP tools counted per server), and the model gets arguments with `tools.search` and `tools.describe`: the tool list is about 12.7 KB instead of 17 KB. `[tools] code_first_listing = "signatures"` keeps the one-line signatures; `tools/code-first-compare.py` compares both.

## [0.18.1] - 2026-11-21

### Changed

- The Browser tab of `azazel remote` fills its pane in width and height: while a control device watches, the agents' page is laid out for the room that device has (320 to 1920 CSS px a side), and has its own size again when the last device stops watching. A tab the agent sized itself with `resize` keeps its size.

### Fixed

- A `task` call no longer blocks while its agents wait for a free `team.max_parallel` slot: it returns at once naming which agents started and which are queued, the results and the start of each queued agent arrive as messages, and `agent_stop` cancels a queued agent before it starts ([#7](https://github.com/sinnafuls/azazel-cli/issues/7)).

## [0.18.0] - 2026-11-21

### Added

- The Browser tab of `azazel remote` has an **Open** button while no browser runs: a control device starts the agents' browser on a blank page (`browser_open`) and can take it over before the agent has opened anything.
- **Forward** beside Back and Reload while you hold the browser (`browser_input` kind `forward`).

### Changed

- In a narrow pane the Browser tab's address field takes its own line under Back, Forward and Reload, so a long address can be read.

## [0.17.0] - 2026-11-20

### Added

- `eval` runs Luau scripts that call your other tools (`language: "luau"`), with `parallel`, `agents.run`, `store`/`load` and a permission check on every call. Switch each language on or off with `[tools.eval] python`, `javascript` and `luau`, in any combination.
- Background Luau scripts: `eval` with `language: "luau", background: true` runs the script as a job (`lua-N`). `job output` and `job kill` work on it, and the agent is woken with its result. It never asks for permission: a call that would ask is refused. It stops after `[tools.eval] background_max_secs` (default 7200 s, 0 for no limit); `azazel -p` waits for running scripts, for at most their limit and 2 hours.
- Code-first mode, off by default: with `[tools] code_first = true` the model gets full schemas only for read, edit, write, shell, eval, ask_user, todo and task (plus patch and the goal and report tools); every other tool is a one-line signature in `eval`'s description and is called from a Luau script. It needs Luau in `eval`. `tools/code-first-compare.py` compares tokens, cache and cost of both modes on your own tasks.
- `azazel config unset <key> [--project]` takes a setting out of the config file.
- A session shared with `/remote` can start, list and continue background sessions from a browser with control access, under the same folder rules as `azazel remote` (`[remote] folders`, or any folder with `[remote] full_access`).

### Changed

- The Browser tab of `azazel remote` has one header row: the page's title over its address, a status badge (Watching, Working, Holding), and Take over / Hand back and Sign in as icon buttons. The live picture fills the pane edge to edge. While you hold the browser, Back, Reload and the address field stand in a row under the header. Until the first picture arrives the tab says "Waiting for the first picture…", and a tab that has gone nowhere is called "Blank page".
- `run_code` is now `eval` with `language: "luau"`. Permission rules, `[tools] disabled`/`defer` entries, hook matchers and agent `tools:` lists that name `run_code` are rewritten when loaded, with a warning; a `run_code` call from an older session still works in this release.

### Fixed

- `azazel remote`: in the Agents list an agent stands under the agent that started it, not under the last agent started: when the lead starts x and y and x starts z, z shows under x ([#7](https://github.com/sinnafuls/azazel-cli/issues/7)).
- Typing a search that matches no profile on the Profiles page of `/models` no longer crashes the UI.
- ChatGPT image generation is no longer switched off for good by an unknown model, a proxy's 404 page, a 404 on one endpoint only, or a 400 whose message merely contains the word "plan".
- The note the agent gets after you use its browser no longer includes the query string, fragment or credentials of a page you went to.
- Hidden secrets now include lower-case assignments (`password=`, `api_key=`), URL query values (`?access_token=`) and JSON strings such as `"access_token": "…"`.
- A usage-limit profile switch whose window has reset no longer blocks the next switch in a long run, and a limit that cannot switch says why.
- Changing `profiles.on_limit` in `/settings` now takes effect for the profile editor's protection of that profile.
- `/fork` and moving in the session tree keep the `⚠ unchecked` state of files edited before.
- Removing a setting under a table that does not exist no longer writes empty tables into the config.
- A slow double click in the live browser is two presses, not three, and a triple click three, not five.
- `azazel remote`: while you hold the agents' browser, a phone shows its keyboard when you tap the picture, and text from an input method, a dead key, autocorrect or dictation reaches the page once; before, only plain key presses did.
- **Sign in** from the Browser tab before the agent had opened a page left the tab on "Watching" with an empty grey box, and taking over could not go to an address. The browser's blank page is now the tab shown, so a picture arrives and you can navigate from it.

## [0.16.1] - 2026-11-20

### Fixed

- Typing quickly and then pressing Shift+Enter in the Windows console no longer types `[13;2u`, and Esc followed by `O` and a letter in vim mode keeps the letters.
- The live browser picture on a slow `azazel remote` connection no longer stays on an old frame when the page stops changing.
- Holding the agents' browser no longer ends after 10 minutes of reading a page or signing in by hand: signing in, any command from the holder and the web page (every 3 minutes) renew the hold.
- Scrolling the live browser with the mouse wheel is no longer replayed slowly after you stop.
- Taking the browser back right after handing it back, from the same device, keeps the hold.
- Closing the browser waits for a running action before it lets go of the hold.
- The `checked` status-line segment no longer shows `✔ checked` when another agent edited a file while the check was running.
- `azazel <typo>` says how to send the word as a prompt (`azazel -- <word>`), and every subcommand's `--help` lists the options it accepts.
- `azazel remote`: the Agents, Usage and Browser tabs stay inside the right-hand pane at 1024 px with wider fonts.

## [0.16.0] - 2026-11-20

### Added

- Built-in skills `writing-style` (write prose a person would write, and rewrite or edit text that reads as machine-written), `lean` (take the smallest complete change; mark a deliberate limit with `shortcut: <limit>; upgrade when <trigger>`), `debt-ledger` (list those shortcuts) and `audit` (a ranked audit of a whole repository in a reviewer sub-agent).
- A built-in primary agent `lean`, reached with Tab or `/agent lean`, that takes the smallest complete change and pushes back on scope the need doesn't justify.
- `/commit` and `/pr` ask the drafting model for plain wording with no filler; every agent's built-in rules ask for plain prose and a closing line on what wasn't checked and any risk; the `coder` agent loads the `lean` skill; `code-review` reports a finding only with a concrete failing case, numbers findings across severities, says what happens if each is skipped, and ends with a verdict and what wasn't reviewed.
- The status line has a `checked` segment, on by default: `⚠ unchecked` after the lead or any sub-agent changes a code file, and `✔ checked` once a build, test or lint command has run since (whether it passed or not). RPC `get_state` carries it as `checked`.
- In the input, Up on the first row moves the cursor to the start of the text and Down on the last row moves it to the end before they step through prompt history; wrapped rows count as rows, and a recalled prompt puts the cursor where the next press keeps stepping.
- Edit profiles without touching the config: the Profiles view of `/models` (also opened from the `/profile` picker) switches, creates, copies, renames and deletes profiles, sets a profile's roles with the model picker, and turns built-in profiles off and on (`[profiles] disabled`). Editing a built-in saves your own copy, and `x` goes back to the built-in.
- `azazel remote`: a Browser tab beside Agents and Usage shows the agents' browser live. With a control link, **Take over** lets you click, scroll, type and go to an address while the agents' browser actions wait, and **Hand back** returns it; the agent is told what you did, never what you typed. **Sign in** opens the agents' browser profile in a window on the computer running azazel.
- `azazel config get <table.key>` prints a setting's value and the layer that sets it; `azazel config set <table.key> <value> [--project]` checks and writes it like the settings screen does.
- `azazel browser open [URL]` shows the agents' browser profile in a window, so you can sign in to sites yourself; the logins stay for later agent runs.
- RPC: commands `browser_watch`, `browser_take`, `browser_input` and `browser_sign_in`, and frames `browser_frame` and `browser_state`, which are never logged or replayed. Settings `[browser] live_fps`, `live_quality` and `live_max_width` set the live picture; `[remote] view_browser` (default off) lets view links watch it, while taking over always needs a control link.
- Generate images with your ChatGPT login: `[media.models] image = "openai-codex:gpt-image-2"` after `azazel login openai-codex`. It isn't on the Free plan and uses your Codex limits; if the ChatGPT backend doesn't offer it, azazel says so once and stops asking.
- Profiles: a set of models per role that you switch as one. Six are built in: `claude`, `gpt` (on a ChatGPT/Codex login: Astra, Sol, Terra and Luna in the places of Fable, Opus, Sonnet and Haiku), `cheap`, `thorough`, `frontend` and `research`; save your own with `/profile save <name>` or `[profiles.<name>.roles]`, which replaces a built-in of the same name. Switch with `/profile <name>` or `azazel --profile <name>`. A profile that needs a login you don't have is listed with the `azazel login <provider>` it needs and is not applied.
- `/profile` with no name opens a picker, and the status line has a `profile` segment.
- `[profiles] on_limit = "<name>"`: when a request hits a usage limit with a reset time, the lead moves to that profile once, the request is retried there, and you are told that the change starts a new prompt cache. Ordinary overload retries never switch. When the limit resets, `on_reset` = `ask` (default) offers the way back, `auto` takes it, `off` stays.
- `azazel remote`: a profile chip beside the model in the message box, a Profiles section in Settings, Models and roles (saving needs full access), and a notice when a usage limit moved the session and until when.
- RPC: `set_profile`, `save_profile`, `profile` and `profiles` in `get_state`, and the `profile_changed` frame (`reason` `user`, `limit` or `reset`). A control device may switch profiles; saving one needs full access.

### Changed

- Presets are now profiles: `[profiles]`, `/profile` and `--profile`. `[presets]`, `/preset` and `--preset` still work; when both name the same profile, `[profiles]` wins with a warning.

### Fixed

- `azazel --profile <name> <subcommand>` (and `--preset`) applies the profile, for example to `azazel --profile gpt roles`; an unknown name exits with status 2.
- A profile switch (on a usage limit, with `/profile`, or on the way back) leaves sub-agents that are already running on their models; agents started afterwards use the new profile. After a usage-limit switch the request is sent again with the tools and instructions of the new model.
- `on_reset = "auto"` asks instead of going back by itself when the provider did not say when the limit resets; a model picked by hand after the switch is kept; going back to no named profile is recorded, so the status line and a resumed session no longer show the on_limit profile.
- An Anthropic API account that is out of credit (`billing_error`, "credit balance is too low") counts as out of allowance: the request moves to the next account in `[accounts] order` with the same model, and that account stays marked until you pick it again in `/account`. Before, azazel only fell to the next model.
- A usage limit that asks for a wait of more than a minute (a 429 with a long `retry-after`) reaches `[profiles] on_limit` at once instead of being retried in place first.
- A profile that names a provider this session doesn't have (a typo, an extension that isn't installed) is listed as unusable and refused by `/profile`, instead of counting as logged in; RPC `profiles` entries carry `unknown_providers`.
- `azazel remote`: long prompts in the rewind sheet and long agent names in the agents panel end in an ellipsis instead of widening the panel; an agent's state dot stands on its name's line; a long agent name no longer runs under the header buttons on a phone; the sidebar rail no longer sticks out of the phone drawer.
- Key reports a terminal sends as escape sequences, such as kitty's Shift+Enter (`ESC[13;2u`), are read as keys in the Windows console, and unknown ones are ignored instead of being typed into the input.
- Starting azazel and leaving without sending anything no longer leaves an empty session in `/resume`; a session with no message is listed only when it is named or pinned.
- Saving a setting no longer replaces a symlinked `config.toml` with a plain file, keeps the file's permissions and flushes it to disk; two saves at once no longer lose one of them.
- A profile changed on the Profiles page is what a usage limit switches to, and what `on_reset = "auto"` goes back to, straight away instead of after a restart; editing one of its roles keeps the comments on the others, and a profile still stored as `[presets.<name>]` moves to `[profiles.<name>]`.
- A rate limit that asks for more than a minute is waited out on the same model (at the capped delay) when nothing else can take the request; it is given up at once only when another account or model can take it, or when `[profiles] on_limit` can move the lead. Sub-agents always wait it out.
- `openai-codex` image generation is switched off per ChatGPT account, and only by a 404, 405 or 501, or by an error that names the plan; a passing or proxy 403 no longer turns it off for the session.
- A mistyped one-word subcommand (`azazel sesions`) fails with a "did you mean" hint instead of being sent to the model as a prompt; a bad `--thinking` value exits with status 2 like other usage errors.
- A subcommand's `--help` lists only the options that apply to it; `azazel doctor` shows how many providers have no credential instead of naming them all; `azazel browser open` says it waits until the window is closed; the `--agent` help points at `/agents`.
- While a provider is retried, the working line says so as it waits (`retrying 2/3 in 4s: provider overloaded`), and a run that fails says how to send the prompt again (`/retry`, and the key bound to `retry`). The `retry` frame of `azazel rpc` carries `max_attempts`, `delay_ms` and `error`.
- The Profiles page of `/models` lists exactly the keys that act on the selected row, and hiding or showing a built-in with `d` says what happened and how to undo it; `/models` titles its context, output and price columns; `/help` descriptions use the full terminal width; the start hint wraps between phrases; the `ascii` spinner no longer uses `-` or `|`, so it can't be mistaken for a separator.
- `/memory` stays a known command when memory is turned off (`--no-memory`, `--bare`, `[memory] enabled = false`) and says how to turn it on, instead of answering "unknown command".
- The agents' browser in `azazel remote`: an agent action already waiting can no longer reach the page after a device takes it over; a hold with no input for ten minutes ends and the agent is told; `browser_take` accepts `force`; handing back no longer overtakes the last clicks; **Sign in** is refused while another device holds the browser; the page stops showing it held after the browser shuts down.
- A view link without `remote.view_browser` no longer receives the address and title of the agents' browser, a client is told of the browser only after it asks about it, and with `remote.redact` on, tokens in the address and title are hidden.
- `azazel remote`: toasts sit at the top, under the header and the "Full access" banner, so they no longer cover the Send button on tablets and desktops or the header on phones; the rewind list no longer shows automatic notes such as `<done-check>` as your prompts; the Browser tab's address bar no longer sticks out of its panel.
- `azazel remote` pings every connection and closes one that stays silent for 20 seconds after a ping (close code `4410`), so a laptop that slept or a dropped tunnel no longer holds a connection, or the agents' browser, open; a client of `azazel rpc` that reads slowly is sent one browser picture at a time instead of all of them queueing in memory.
- Taking over the agents' browser before the agent has opened a page is refused with "no browser is running", even with `force`; the "browser is running on this profile" message no longer contains a long run of spaces.
- A new watcher of the agents' browser is sent the latest picture without every other watcher being sent it again; the Profiles page warns when you hide or show a profile in a project whose config sets its own `profiles.disabled`, since that list replaces yours there.
- `azazel remote`: a button's tooltip no longer opens when focus returns to it after a sheet closes, only on hover or Tab; drawer footers lay their buttons in a row from 640 px, giving tall sheets more room at 200% zoom.
- A project's config may set `[roles]` and `[profiles]` only once the project is trusted, like `providers`: they choose which models, providers and accounts the work goes to.
- `azazel remote`: the Send button sends again; since 0.15.0 only Enter did, on phones and desktop alike.
- `azazel remote`: view-only devices are no longer asked for settings on the Models page, and saving a profile says it needs full access; the Tailscale clean-up leaves an entry with Funnel on alone.
- `azazel remote --tailscale` cleans up after a hard kill: the next start turns off the `tailscale serve` entry the dead run left behind, and says so. An entry azazel did not make is never touched.
- `azazel remote`: long words and trailing spaces in your messages, thinking and branch summaries wrap inside their box on narrow screens.

## [0.15.0] - 2026-11-19

### Added

- `azazel remote`: the web page can continue an earlier session. `/resume`, "Resume…" in the sidebar, the New chat sheet and "Continue" on an ended session open a searchable list of earlier sessions; picking one continues it in the background (needs a control link; `POST /api/history`, and `resume` in `POST /api/sessions`).
- `azazel remote`: Settings, General, **Thinking** (Follow terminal, Show, Hide). The page follows the terminal's `tui.show_thinking`, which the RPC `State` now carries as `show_thinking`, so view links get it too (#5).
- The `cache` segment of the status line counts down the time left in the prompt cache (`cache 87% 4:12`, then `cold`), and the web status bar shows the same countdown. `get_state` carries `cache_left_secs` and `cache_ttl_secs`.
- `/handoff` writes a structured brief (requests with their status, where things stand, rules you set, ranked files, errors already solved, next steps). A draft made without a model, with secrets removed, is saved first, so a failed request still leaves a brief; it is removed once the hand-off succeeds. `/handoff` works from the web page and over RPC (`handoff`); while the brief is written the session counts as busy and refuses new prompts, and Stop (`abort`) cancels it.
- `[session] handoff_at` offers `/handoff` once per session when the context passes that many tokens; `[cache] suggest_handoff_at` suggests `/handoff` or `/compact` a minute before a warm cache runs out under a large context. Both are off by default and make no request.
- Sub-agent model routing: set `[team] model_routing` to `suggest` or `auto` and the `smol` role rates each sub-agent's task as fast, balanced or deep and picks its model (`routing_fast`, `routing_balanced`, `routing_deep`, `allow_deep`, `min_upgrade_confidence`, `min_downgrade_confidence`). A model you set yourself is never changed. Each decision and its estimated saving appear in `/agents` and `/cost`.
- `[tools] slim_results` (on by default) drops `node_id`, HTML copies and empty fields from large JSON results of MCP tools and web fetches, and avatars, colours and API links from GitHub- and Linear-shaped results, before the model sees them. When anything is dropped, the result says so and the original is saved as `artifact://slim-<call id>`.
- `[tools] digest = "smol"` replaces a large MCP, web or PDF result with notes from the `smol` model and saves the full text as `artifact://digest-<call id>`; tune it with `digest_min_chars` and `digest_min_pages`. Off by default.
- `[browser] screenshot_scale` (for example `0.5`) scales screenshots before the model gets them, about a quarter of the image tokens at `0.5`; `click` and `hover` coordinates are read in pixels of the image.
- `[browser] snapshot_diff` (on by default) keeps refs stable within a tab and sends a snapshot of a page the model has already seen as what changed.

### Changed

- `azazel remote`: the web page has a new design: neutral dark and light themes, the Geist fonts and shadcn-svelte components throughout (sidebar, menus, dialogs, pickers, settings); tool calls that open in place in the transcript, one card per call with its command, the change with line numbers and scrollable output with copy buttons, and `Failed` on a failed call's row; a resizable Agents/Usage pane that slides open and shut; an Accent colour (Emerald, Blue, Violet, Rose, Orange, Amber, Neutral) and a preview of each theme in Settings, General; status pickers inside the message box; full session titles in the sidebar; and rows, icons and menus that line up at every width, which a layout test measures at four widths in both themes.
- The cache lifetime is read from the provider's usage when it reports one (Anthropic's five-minute or one-hour cache) and counted from when the request was sent.
- Sessions belong to the folder you start azazel in. In a sub-folder of a project, `-c`, `[session] resume = "last"`, `/resume`, `azazel sessions` and attaching to a background session see only that folder's sessions (`ctrl+f` in `/resume` and `azazel sessions --all-folders` show the whole project), and agents write without asking only inside that folder; `--add-dir ..` or `/add-dir ..` widens it. Configuration, rules, trust, `AGENTS.md`, memory and checkpoints still come from the project root.
- The Windows `azazel.exe` has the azazel logo as its icon and file details in its Properties dialog (description, product name, version, copyright, and https://sinister.codes).

### Fixed

- Running `azazel` in a folder whose session runs in the background (for example one started from the browser) attaches to it instead of stopping with "running in the background"; a prompt on the command line is sent to it, and flags that cannot change a running session (`--model`, `--thinking`, `--mode`, `--name`, `--continue-run`) are refused with what to do instead. Quitting `azazel remote` lists the sessions started from the browser that are still running and how to reach them (`azazel attach <id>`, `azazel kill <id>`).
- `azazel remote`: Settings, About shows the version on a device that has just paired, instead of `unknown`.
- `azazel remote --tailscale` finds Tailscale on Windows where its installer puts it (`C:\Program Files\Tailscale`, which is not on `PATH`) instead of saying it is not set up.
- `azazel remote`: clicking outside a menu, picker, sheet or dialog closes it (#5).
- `azazel remote`: the session menu in the sidebar opens next to its row, and notices stay clickable above an open dialog.

## [0.14.0] - 2026-11-18

### Added

- `azazel remote`: the browser has a `/` menu in the message box. It lists the session's own commands (compact, retry, name, fork, new, export, btw, model, mode, thinking, rewind), the commands of extensions and every skill, filtered as you type; what a command prints appears as a card in the conversation that only you see. A browser is offered only the commands it may run.
- `azazel remote`: a settings window (`Ctrl+.`, or the gear in the sidebar) with panes for the look, models and roles, permissions, usage and cost, the context window as a chart with a Compact button, every setting of the terminal's settings screen (for this session, your config or the project's), paired devices, keyboard shortcuts and the version.
- `azazel remote`: the page can follow the terminal's theme (Settings, General, **Match terminal**), or stay dark or light; a terminal colour too faint to read on the page keeps the page's own.
- `azazel remote`: a sidebar that groups sessions by project folder into Needs you, Running and Recent, can be resized, collapses to a rail (`Ctrl+Shift+S`) and is a drawer on phones; each session has a menu to rename, fork, export or end it. `Ctrl+K` searches sessions.
- `azazel remote`: messages can be copied, the last reply retried, a conversation forked or rewound from a message, and the last prompt edited and sent again. Esc stops a run, `Ctrl+Shift+O` starts a new chat and `Ctrl+/` lists the shortcuts.
- `azazel remote`: the list of paired devices and signing every device out from the browser (`GET` and `DELETE /api/devices`).
- azazel has a logo: the browser tab, the phone home-screen icon and the page show it.
- `azazel remote`: `[remote] full_access` lets a browser with a control link do everything the terminal can (shell, settings files, sign-ins, trust, any folder); `azazel remote` warns when it is on and view links stay view-only. [Full access](docs/remote.md#full-access) lists what a browser may do without it.
- RPC: `get_settings` and `set_setting` (scope `session`, `home` or `project`) for every setting of the settings screen, `get_theme` and a `theme` frame, `get_context`, `get_cost`, `trust_project`, `add_dir` and `forget_approvals`. A session without a terminal changes only `tui.theme` for itself (by name, never a path) and says so for the other settings.
- RPC: `list_commands` rows have a `source` (`builtin`, `skill`, `mcp`, `custom` or `script`), `run_command` takes `only` to run a command only from those sources, and a refused command answers with `code: "refused"`.
- `azazel remote`: `/mcp` is limited to `list` and `reconnect <server>`, `/preset` to `<name>`, `/memory` to `list` and `/media` to nothing, for a browser without full access; a project's custom commands cannot pass for them. Custom commands cannot be named `skill:…` or `mcp:…`.
- `azazel remote`: with `full_access`, the page offers the `bypass` mode, and `/remote` in the terminal shows the full-access warning.

### Changed

- `azazel remote`: messages you send while a run is going are shown above the message box until the run takes them.
- `azazel remote`: the summary of a branch you left is a quiet note, not your own message.
- `azazel remote`: an unknown `/word` stays in the message box with a notice instead of going to the model.
- `azazel remote`: a view link shows "not available from this device" for what it may not see, instead of an empty pane.
- `azazel remote`: the message box and the segmented controls have stronger edges.
- `azazel remote`: a theme change in the terminal reaches the page in the palette for its own light or dark background; settings that need full access are locked in the list for other devices.

## [0.13.0] - 2026-11-17

### Added

- `azazel remote`: **New chat** starts a background session from the browser, in a folder you pick, with an optional first message and permission mode; the pen at the top of a session starts one in the same folder. A browser may name the projects sessions have worked in and the folders of the new `[remote] folders` (and the folders inside them), or any folder once `[remote] allow_bypass` is set. A folder that is not trusted starts only once you answer `y` in the terminal of `azazel remote`, unless bypass is allowed.
- The model picker of the browser lists the roles above the models: picking one puts the lead on that role.

### Changed

- The web page of `azazel remote` has a new design on phones and desktops: dark first, with a warm glow over a cool ground, cards and panels with a lit top edge and real depth, round and pill-shaped controls, larger reading text, the main action in ember, buttons that rise under the pointer and sink when pressed, sheets with a round close button and a centred title, a floating message box, usage as grouped cards with meters, and a session that needs you glowing in the list. Tool calls that follow one another are one quiet row (`Created a file, ran 2 commands`) that opens them on a timeline, each with its command, changes and output and a copy button, instead of a card per call. A device that is not paired yet opens on a first screen that shows what the page does and the command that makes a link.
- The model chip of the browser shows the role the lead follows with the model it answers with (`@lead · deepseek/deepseek-chat`) instead of `@lead` alone.

### Fixed

- Several shadows and edges of the web page were never drawn because their colour was written in a form browsers reject; the page had less depth than it was meant to.
- Bedrock and Vertex models filled the model lists (`/model`, `Ctrl+L`, `azazel models`, the browser's picker) on machines with no AWS or Google Cloud credentials, and so did local servers that need no key (`llamacpp`, `lmstudio`, …) that nobody had set up. Bedrock and Vertex are listed once their credentials or settings can be found, and a local server once `[providers.<id>]` names it, a variable of its address or key is set, or it listed its models; a model named in full still works.

## [0.12.0] - 2026-11-17

### Fixed

- `/remote`: a picture sent from the browser reached the model but the page showed only the text; the message now shows its pictures, and the thumbnail in the message box shows the whole picture.
- A pasted picture's placeholder `[Image #1]` was read as a GitHub reference and attached issue or pull request #1 to the prompt.
- `/remote`: the model picker of a browser on a shared terminal session waited on "Loading models…" forever, because the terminal answered `list_models` with an error the page never showed. A shared terminal now answers the model, provider, role, command, file and usage lists, and the picker shows an error when a list cannot be read.
- Long sessions used up a Claude subscription many times faster than they should. Once the context passed 60% of the window, an old tool result was elided before nearly every request, which changed history the provider had cached, so each request wrote the whole conversation (up to ~860k tokens) to the cache again. Old results are now elided in batches, once they add up to 10% of the window (`[compaction] micro_min_savings`), so the cache holds between batches.
- `/remote`: the thinking picker offered only `off` and said "This model does not think" until the model list had loaded. It now offers every level until it knows the model, then that model's own levels.
- On a Claude subscription login the prompt cache is now kept for an hour instead of 5 minutes, so a pause between prompts no longer makes the next one send the whole conversation again. The expiry notice, `/cost` miss causes and `[cache] warming` follow the longer lifetime.
- A subscription login now summarises the conversation once it nears 300k tokens instead of the model's whole window (up to 1M), since every request counts against the usage window by its size (`[compaction] login_max_tokens`, `0` for the old behaviour).
- Long conversations on the Anthropic API now carry a cache mark deep inside them as well, so a rewind or a retried reply near the end still reads the older half from the cache. The tools no longer take a mark of their own where the system prompt's covers them.
- The `run_code` tool's description named every callable tool with its arguments, about 1,300 tokens of every request; it now names them only (`tools.describe` gives the arguments).
- On Claude 4.5 and later through Anthropic's API, MCP tools and seldom used built-in tools (`browser`, `screen`, `debug`, `schedule`, `pty`, `http`, …) are now kept out of the prompt until the model searches for them, about 6k tokens of every request without MCP servers and far more with them (`[tools] defer`). Finding an MCP tool no longer makes the provider cache the whole conversation again: it used to be added to the tool list through `tool_search`.
- A number in a long paste (`step #1 failed`), an attached file or a code block was read as a GitHub reference and attached that issue or pull request to the prompt. Only `#N` in your own words is looked up now, and a folded paste reaches the agent in `<attachment>` tags.
- When an automatic summary failed, the next turn tried again, and every turn after it; after 3 failures in a row no automatic summary is tried until one succeeds (`/compact` still works).
- One-off requests (summaries, memory extraction, hook judges) no longer write a prompt cache nothing reads again; on a subscription login that write cost twice the input price.
- `/remote`: your messages showed the `<memory>` block of recalled memories azazel adds for the model; the page now shows only what you wrote, live and after a reload. The model still receives the memories.
- `/remote`: the `@` menu of the message box never opened in a session without sub-agents, and picking several pictures at once attached only the first.

### Added

- `[compaction] auto_percent`: summarise once the context fills that percentage of the window (`70` summarises at 70%), or earlier when `reserve_tokens` comes first.
- `[editor] paste`: how a folded paste reaches the agent: `attachment` (default), `file` (saved as `local://paste-N.md` for the agent to read when it needs to, keeping a huge log out of the conversation) or `inline`.
- `/remote`: a redesigned web page in a light and a dark theme: the session sits on a raised panel beside the session list, sessions that wait for you are counted and listed first, and tool cards show running and failed states, on phones and desktops.

## [0.11.0] - 2026-11-16

### Fixed

- A browser joining or reconnecting after a failed run now shows why it stopped, instead of leaving a prompt with no answer. A shared terminal session also includes the reply and tool calls already in progress when a browser joins.
- Joining while a tool is running no longer duplicates its card or leaves an old copy stuck as running after the call finishes.
- On Windows, a background session (`azazel bg`, `/bg`, or one that `azazel attach` or `azazel remote` starts again) ended with the command that started it when that command ran in a job that ends its processes, as a terminal, a CI runner or an agent harness may run it. The session now leaves that job when the job allows it. When it does not, `azazel bg` says so, and the session may end with the job; `azazel attach` starts it again.

### Added

- RPC: a client of a background session can resume after a dropped connection. Every logged frame carries `at`, `attach` takes `since` (the `at` of the last frame it saw) and replays exactly the frames after it, and the answer has `cursor` and `gap` (true when `since` is unknown, so the client reloads with `get_messages`).
- RPC: `get_messages` takes `before` and `limit` to load the history in pages, and the new `get_agent_messages` reads the transcript of a sub-agent the same way.
- `azazel remote` serves the background sessions of this machine to a web page on `127.0.0.1:7420`. A browser pairs with a single-use link or QR code, watches a session live and, with a control link, answers approvals and questions, steers and stops it. `--tunnel` reaches it from a phone through a Cloudflare quick tunnel (azazel offers to install `cloudflared`), `--tailscale` through Tailscale; `--view` makes a watch-only link. Settings are in `[remote]`; see `docs/remote.md`. The `remote` Cargo feature is on by default.
- `/remote` shares the session of your terminal with browsers: it shows a control link and QR code in a box (`/remote view` for watch-only, `/remote tunnel`, `/remote tailscale` or `/remote share` for a phone, `/remote stop` to end). Approvals and questions appear at the terminal and in the browsers at once, and the first answer wins. See `docs/remote.md`.

## [0.10.7] - 2026-11-15

### Fixed

- Memory extraction no longer stores notes about one failed or refused tool call, a retry, or the model's own status (a refused model name became a permanent instruction in every request); preferences and conventions need a standing rule the user gave or the codebase shows.
- A memory that says what a stored one already says updates that one (newer wording, merged tags) instead of being added again; on the first start of this version, existing near-duplicate memories are merged once.

### Added

- GitHub, through the `gh` program when it is on `PATH`: `issue://<n>` and `pr://<n>` read one issue or pull request with its labels, state, comments and, for a pull request, its branch, checks and changed files. A `#12` in a prompt attaches that issue or pull request, and is left as plain text when it does not exist. `/issues` and `/prs` list them (`Tab` open/closed/all, `Enter` puts `#<n>` in the input, `o` opens the browser). `/pr [title]` opens a pull request from the current branch with a drafted title and description you edit first, and `/review [n]` has the `reviewer` review one and offers to post the findings as a comment. Anything that posts to GitHub asks first in every mode but `bypass`. See [GitHub](docs/github.md).

## [0.10.6] - 2026-11-15

### Fixed

- `task` takes a bare model id when exactly one usable provider has it (`deepseek-flash` runs `deepseek/deepseek-flash`, with `:level` kept). A name two providers share, or a near miss, is refused with the full names to use (for example both `deepseek/deepseek-pro` and `openrouter/deepseek-pro`, or `did you mean …`), so the model gets it right on the next try instead of retrying the same name.

## [0.10.5] - 2026-11-15

### Added

- The usage history is imported in the background on the first start, once across every azazel running (`/stats` says so while it runs), and imported replies of providers you are signed in to are marked as subscription use (`≈`).
- A permanent usage log, `~/.azazel/usage/YYYY-MM.jsonl`, with a line for every answered model request: the lead's, every sub-agent's and the side requests (`/btw`, prediction, memory, naming, advisor, judges, compaction). Deleting sessions or agent transcripts no longer takes the history with it. `[usage] ledger = false` turns it off. The history of your existing sessions is imported the first time; `azazel stats --rebuild` imports again.
- `azazel stats --period day|week|month|year|all`, `--since DATE`, `--by provider|model|project|agent` and `--rebuild`; `/stats` opens a panel with tabs for Today, 7 days, 30 days, Month, Year and All, a chart, and rows with bars that `g` groups by provider, project or agent.

### Changed

- `azazel stats` counts each request on the day it was made, not the session on the day it was last used, and shows fresh tokens (input, output, cache writes) apart from cache reads. A cost from a subscription login is marked `≈`: it is the API price, not what was paid.

## [0.10.4] - 2026-11-15

### Fixed

- The `lean` status line preset follows `statusline.separator`: with `dot` (the default) it is drawn with dots, not as powerline blocks. Pick `powerline` as the separator for blocks.

## [0.10.3] - 2026-11-15

### Fixed

- On Linux and macOS, MCP servers, language servers, debug adapters, language-server installs and Luau's `azazel.exec` also run in a session of their own with no terminal, as agent commands do since 0.10.2: none of them can print a password prompt into the input or read the keys meant for azazel.

## [0.10.2] - 2026-11-15

### Fixed

- On Linux and macOS, a program an agent ran could open the terminal itself (`ssh` or `sudo` asking for a password, `git` asking for credentials): its prompt landed in azazel's input, and it swallowed the start of key and focus sequences, so `[I`, `[O`, `[C` and `[D` were typed into the input. Agent commands now run in a session of their own with no terminal, and git, ssh and Git Credential Manager are told not to prompt; such a command fails instead of waiting for an answer nobody can give.

## [0.10.1] - 2026-11-15

### Added

- Status line preset `lean`: mode, agent, branch, directory and tok/s on the left; model, thinking level and context on the right, drawn as blocks (`/statusline lean`).

### Changed

- When the thinking segment is on the status line, the model segment no longer repeats the level as `:high`.

### Fixed

- `Ctrl+P` (and any other model switch) shows the new model in the status line at once, not after the next message.
- The process-priority test compared against a fixed priority, so it failed on CI runners that already run lowered (Windows) and on macOS, whose `nice` prints its usage instead of the value.

## [0.10.0] - 2026-11-15

### Added

- `team.agent_retention_days` (default 14, also under `/settings` → Advanced): finished sub-agents older than that leave the agent hub, and their transcript files are deleted at the next start; `0` keeps them.
- Agents no longer take over the machine: processes started for them (`shell`, jobs, terminals, `eval`, checks, hooks) run at lower priority (`[tools] priority = "low" | "idle" | "normal"`, default `low`), cargo, make and cmake are held to half the cores (`[tools] build_jobs = "half" | <number> | "all"`), and agents in worktrees of a Cargo project share the main checkout's `target/` (`[team] worktree_target = "shared" | "own" | "sccache"`, default `shared`). All three are rows of `/settings`; your own `!` commands are unchanged.
- Language servers install themselves: when a file's default server (rust-analyzer, typescript-language-server, pyright, gopls) is missing, azazel installs it into `~/.azazel/lsp/` on first use and starts it. `[lsp] install = "ask" | "auto" | "off"` (default `ask`, trust-gated) decides whether it asks first; with nobody to ask, the tool result gives the command. New `azazel lsp list` and `azazel lsp install <server>`, and `azazel doctor` names the missing servers of the project's languages with the command that installs them.
- Ghost text in the input: while you type prose, the rest of the word is shown dim, from your earlier prompts, the run and the project's file names. `Tab` accepts it with a space, `Right` without. Turn it off with `tui.autocomplete = "off"` (Input page of `/settings`).
- `tui.predict_next = true` asks the session's model after each finished turn what you will say next and shows it as ghost text in the empty input; `Tab` or `Right` accepts it. It costs one more request per turn, shown in `/cost` as `prediction`; off by default.
- `azazel schedule add --on pr-comment "<prompt>"` runs an agent when someone writes `@azazel …` (the handle is `[triggers] handle`) on an open pull request of the repository, and `--on slack:<channel id>` does the same for a message that mentions the Slack bot. Each mention runs in a background session and a git worktree of its own (`[triggers] mode`, `accept-edits` by default), never pushes, and is answered on the pull request or in the Slack thread with the agent's last message and the commits it made. Only the user `gh` is signed in as and users with write access (`[triggers] github_authors`), or the Slack user ids in `[triggers] slack_users`, can start a run. See [comments and messages](docs/background-and-remote.md#comments-and-messages-as-triggers).
- The repository map: the `repo_map` tool and `/repomap` give an outline of the project's most referenced definitions (Rust, Python, Go, JavaScript, TypeScript), ranked by how the code refers to them and fitted to a token budget. `[context] repo_map_tokens` puts it in the lead's system prompt (off by default). It is in the default build: a line scanner reads the files; `--features repomap-treesitter` reads them with tree-sitter grammars instead (5.3 MB larger).
- The `debug` tool: agents debug a program through the Debug Adapter Protocol with `start`, `break` (with a condition), `continue`, `step`, `pause`, `state`, `eval`, `output` and `stop`, one session per agent. It uses `lldb-dap` or `codelldb` (Rust, C, C++), `debugpy` (Python) or `dlv dap` (Go) from `PATH`, and says how to install a missing one. `[debug.adapters.<language>]` names another adapter and `debug.timeout_secs` (30) sets how long a call waits for a stop. Starting a program is asked about like `shell`.
- A `read`, `grep` or `glob` call that gives the result it gave before, while that result is still in the context, is answered with a one-line note instead of the result again, which saves its tokens (`[tools] cache_reads`, on by default). Web, LSP and read-only MCP calls are run again after a transient failure (timeout, reset connection, HTTP 429 or 5xx; `[tools] retries`, default 2, and the result says so), and a call of a tool with no limit of its own is stopped after `[tools] call_timeout_secs` (120) with an error the model can act on; `Esc` still cancels at once.
- An agent with a turn limit is told in its last two turns how many are left, and sub-agents whose definition has no `max-turns` now stop after `[team] max_turns` requests (default 200; 0 is no limit).

### Changed

- The agent hub lists the agents at work first, then finished ones newest first.
- The `Resume this session with` / `azazel -r <id>` lines printed on exit are in the theme's muted colour, and the command is no longer indented.
- `/settings` has nine pages: the status line settings moved from a page of their own to a group at the end of Appearance.

### Fixed

- A message you send while the agent is busy is on the screen at once. With the agents roster or running tool cards standing above the input, the input area could rise over the newest rows of the conversation and hide your message until the cards finished; rows written to the conversation are now never covered, and only menus and boxes rise over it.

## [0.9.1] - 2026-11-15

### Fixed

- `azazel acp` exits with status 0 when the editor closes the connection while azazel is still writing to it; it printed `the ACP connection failed: … Broken pipe` and exited with 1.

## [0.9.0] - 2026-11-15

### Added

- Leaving the terminal UI prints how to come back to the session (`Resume this session with` / `azazel -r <id>`), once the session holds a conversation and is kept on disk.
- `azazel mcp import jcode` copies the MCP servers of jcode (`~/.jcode/mcp.json`, or `$JCODE_HOME`, and `<project>/.jcode/mcp.json`), reading its `servers` key and its `timeout_secs`. Every client's `timeout_secs` now becomes `timeout`.
- `local://<name>` files: a scratch directory of the session, shared by the lead and its sub-agents. `read`, `write`, `edit`, `patch`, `glob` and `grep` take `local://` addresses, `read local://` lists them, and writing there is never asked about. `write`, `edit` and `patch` now refuse other schemes with a clear message instead of writing to a mangled path.
- The `eval` tool runs Python (`python`, `python3` or `py` on `PATH`) or JavaScript (`node`, `bun` or `deno`) the agent writes, in the project directory, approved like a shell command; `AZAZEL_LOCAL` names the `local://` directory to the program. `[tools.eval] python` and `javascript` (both on; also on the Tools page of `/settings`) turn each language off; with both off, `eval` is not offered.
- While sub-agents work, a header above the input counts them (`Agents · 2 running`, with the key of the agent hub), with a row each for the first three (definition, current tool, time, tokens) and `… N more` for the others.
- `Left` twice on an empty input opens the agent hub. The hub lists every sub-agent of the session, finished ones and those of earlier runs included, with parent, cost and task. `Enter` opens the agent's chat: its whole transcript from its file, followed live, with a line to message it; `Esc` or `Left` twice goes back. `x` stops the agent, `f` follows it in the transcript.
- `tui.todo_max` (default 8; Appearance page of `/settings`): a long todo list above the input folds the finished items into one row (`✓ 11 done`), shows the item in progress and the next ones, and counts the rest (`… 3 more`); `0` hides the list.
- `agent_status` (and `agent://<id>/status`, `agent://all/status`) tells at once what an agent is doing, without asking a model: state and time, the tool it runs now and for how long, its last lines, the files it changed, an isolated agent's uncommitted changes and commits, tokens and cost.
- `agent_send` with `ask: true` asks an agent a question on the side, like `/btw`: it is answered in seconds from the agent's conversation on its own model, the agent keeps working and nothing is added to its transcript. The cost counts to the agent that asked, under `btw` in `/cost`.
- `agent_send` says how the message reached each agent: `delivered at its next step`, `woke it` or `queued` (a message to an agent still waiting to start now goes with its prompt instead of failing).
- A tool card appears as soon as the model starts writing the call: its header fills in with the path, command or pattern as the arguments arrive, and a `write` or `edit` shows the last lines of the text being written. The same holds for the sub-agent you follow and in an agent's popup.
- `tui.complete_ignored` (also under `/settings` → Input): `@` offers files that `.gitignore` leaves out, such as `ref/`; `.git/`, `target/` and `node_modules/` are still skipped. Off by default, as before.

### Changed

- The `minimal` status-line preset counts sub-agents at work. In the agent hub, `Enter` opens the agent's chat instead of following it; following is `f`, stopping is `x`.
- `Ctrl+O` now expands or collapses the output of every tool call on screen, not only of calls that finish afterwards: the screen and scrollback are erased and the last 300 things written are drawn again. Inside tmux, screen or zellij it works as before.
- Tool cards that follow one another are set apart by a blank row; compact rows still stand together.
- The lead may push again when you ask it to (`git push`, `gh pr create`, …); the push guard now holds for sub-agents only, whose commands and processes are still refused any push in every mode.

### Fixed

- What you type while the lead waits in `task` or `agent_wait` reaches it at once: the wait ends, the result names the agents still running, and their reports arrive later as messages. Before, the message waited until every agent had finished.
- A message that reaches an agent just as it finishes its turn gets a turn of its own instead of waiting for the next prompt.
- No more band of blank rows between the transcript and the input after the `/` or `@` menu closes (or a tall input, the agents roster or the todo list shrinks): the menu now opens over the last transcript rows and gives them back when it closes.
- Making the window taller or changing its width no longer leaves a gap above the input: once the window has settled, the transcript is drawn again at the new size, as `Ctrl+O` does. Inside tmux, screen and zellij, which keep what is erased, the old behaviour stays.

## [0.8.0] - 2026-11-14

### Added

- The mouse works in popups: move over a row to highlight it, click to select, click the selected row (or
  tick a check box) to pick it, scroll with the wheel; in `/settings` a click on a tab opens its page. The
  terminal reports the mouse only while a popup or the transcript viewer is open, so its own selection and
  scrolling work everywhere else. `tui.mouse = false` (or `/settings` → Appearance) leaves the mouse to the
  terminal.
- RPC: `list_roles`, `set_role`, `save_preset` and `apply_preset` list the model roles with where each value comes from (built-in, home, project, session) and change them for the session or in a config file.
- `/models` (and `/model` alone): one screen for the model of every role. It lists the roles with where each value comes from, their fallbacks, thinking levels and place in the `Ctrl+P` cycle, beside the models of every provider with their context window, output limit, price and what they can do. `Enter` on a model makes it a role's model or fallback, then offers the levels it thinks at; in the Roles view `t` sets the thinking level, `f` adds a fallback, `x` clears, `[` `]` reorder, `c` puts a role in the `Ctrl+P` cycle, `n` makes a new role, `s` and `l` save and load presets, and `w` saves to the project's config instead of the home one. Typing searches every provider at once, providers are asked for their current models in the background (`F5` asks again), and a provider without a credential can be signed in to or given a key from the screen. It works for sessions in another process too, and with the mouse.
- RPC: `list_providers` lists every provider with whether it can be used and how; `refresh_models` asks one for its current models; `list_models` takes `all` for the models of every provider, and its rows carry the provider, the id, the name, the thinking levels, whether the provider can be used and whether it is a subscription.
- `azazel roles` lists every model role with its chain, the model it resolves to, its thinking level and where
  it is set. `azazel roles set <role> <model> [fallback…] [--thinking LEVEL] [--project]`, `azazel roles clear
  <role>` and `azazel roles preset save|load <name>` change them in the home or project config; `--json` on each.
- `[session] resume = "last"` (or `/settings` → Sessions → Open at start) makes the interactive UI open the
  project's most recent session, as `-c` does; `--new` starts a new one anyway. Print mode is not affected.

### Changed

- Model lists write a context window of 1.5 million tokens as `1.5M`, not `1500k`.
- `/settings` → Models: a role's row, and the new row `Models for the lead and each agent`, open `/models`; the provider-then-model prompts are gone. After the first sign-in with no default model, `/models` opens on that provider to choose one. Without the screen (a session in another process), a role's models are typed.
- `/model` alone opens `/models`; `Ctrl+L` and `Alt+P` still open the quick picker for this session's model.
- A thinking level chosen for the session (`/thinking`, `Alt+T`, `--thinking`, RPC `set_thinking`, an agent's
  `thinking`) now wins over the `:level` of the role's model, so `/thinking low` lowers a lead whose role is
  written `:high`; without one, the role's level applies. The status line and `get_state` show the level
  requests go out at.
- `/thinking` offers only `off` and the levels the model takes, starting on the one in use; a typed level the
  model lacks is set to the nearest one it takes, with a note.
- `azazel models` heads the models per provider with where its credential comes from (`no credential` with
  `--all`), and has columns for the price (`subscription`, `free`), the thinking levels, vision and the roles
  that use each model. `--json` adds `name`, `thinking_levels`, `roles`, `login` and `usable`.

### Fixed

- Models now know their thinking levels: the catalogue takes the efforts models.dev lists for each model (4,338 of 7,429 models), and ChatGPT's own model list says which efforts each model takes. `/thinking`, `alt+t` and `/models` offer only those levels; before, the catalogue named none, so every level was offered. A provider's model list that names no levels no longer hides the catalogue's.
- `/models` kept its selection on a model only until a provider's model list arrived; a list that grew or shrank moved the selection onto another model.
- `--set` takes quoted key parts as TOML does, so `--set 'models."openai/gpt-5.5".context_window=400000'` reaches that model; the quotes were kept in the name before and the setting did nothing. An unclosed quote is an error.
- A reply that Anthropic's safety system stops (`stop_reason: refusal`) ended the turn with nothing on screen. It is now an error that gives the provider's reason and explanation, for example `the model declined to answer (cyber): Cyber safeguards flagged this message…`; it is not retried, and no other model is asked on its own.

## [0.7.0] - 2026-11-14

### Added

- Primary agents: the lead is one of several personas. `build` is the lead as before; `plan` investigates
  read-only, writes its plan under `.azazel/plans/` and hands over to `build` once you approve the plan.
  `tab` in an empty input switches between them, `/agent [name]` picks one, `--agent <name>` starts a run
  as one, and `[agents] default` sets the one sessions start as. A definition of your own with `mode: primary`
  (or `all`) is one more: its body replaces the lead's identity, and its `tools`, limits, `model`,
  `thinking`, `skills` and `color` apply to the lead while it is selected. The status line has an `agent`
  segment in its colour, the input's rules take the colour too, and the switch is kept in the session.
  RPC clients switch with `set_agent`, ACP clients with the session option `agent`.
- About 160 more built-in providers: every provider models.dev lists that speaks a wire API azazel has
  (`anthropic-messages`, `openai-responses`, `openai-chat`, `google-generative`), with its models in the
  catalogue. Set its key variable and its models appear in `/model` and `azazel models`. Each reads a
  variable of its own; the list, with addresses and variables, is in `docs/models-and-logins.md`.
  `cargo xtask catalog` writes these rows; a hand-written provider with the same id replaces one.
- `google` also reads its key from `GOOGLE_GENERATIVE_AI_API_KEY`.
- More sign-ins: `azazel login openai-codex --device` signs in to ChatGPT on a machine without a browser
  (enter a code on any device); `azazel login github-copilot --enterprise <domain>` signs in through a
  GitHub Enterprise and sends requests to its `copilot-api.<domain>`; `azazel login digitalocean`,
  `azazel login poe` and `azazel login snowflake` sign in in the browser (Snowflake beside
  `SNOWFLAKE_PAT`, keeping the account with the login). `/login` takes `--device` and `--enterprise` too.
- Azure through the Azure CLI: `[providers.azure] auth = "azure-cli"` sends a Microsoft Entra token from
  `az account get-access-token` instead of a key, and the model list of `azure` is now the resource's
  deployments (Azure Resource Manager with the Azure CLI, the resource's `/openai/deployments` with a key).
- Tool calls are mended before they run: a tool called by another harness's name (`bash`, `str_replace`,
  `apply_edit`, `grep_search`, `list_dir`, `ls`, `todowrite`) or in another case runs as the real tool, and
  an object or array sent as a JSON string, a number or boolean sent as a string, `null` for an optional
  field and an unknown field of a closed input are put right against the tool's schema. The result gets one
  `note:` line saying what was mended, and the session file keeps it with the call.
- A `patch` tool for OpenAI GPT and Codex models: one patch in the `*** Begin Patch` format adds, changes
  (with `@@` hunks), moves and deletes files. Every file is checked before any is written, permission is
  asked as for `write` for each file, and each file goes through the read guard, format on write, checks on
  write and the language server. `[tools] patch = "auto"` offers it in place of `edit` to those models;
  `"on"` offers both to every model, `"off"` none.
- Format on write knows 26 formatters and uses the one the file's project uses: `gofmt`, `rustfmt`, `zig
  fmt`, `terraform fmt`, `shfmt`, `dart format`, `mix format`, `gleam format`, `nixfmt`, `ktlint`,
  `cljfmt`, `dfmt`, `latexindent`, `htmlbeautifier` and `ormolu` when installed; `prettier` and `oxfmt`
  when `package.json` depends on them (the project's `node_modules/.bin` copy first), `biome` with a
  `biome.json`, `clang-format` with a `.clang-format`, `ocamlformat` with an `.ocamlformat`, `ruff format`
  with a ruff config or dependency, `uv format` with a `uv.lock`, `standardrb` or `rubocop` from the
  `Gemfile`, `pint` from `composer.json`, and `air` for R. Those that run the project's code wait for the
  project to be trusted. `azazel doctor` lists the formatters it would use for the project.
- `/open` (and `azazel open` in the shell) lists the recent sessions of every project, newest first, each with
  its directory; opening one of another project starts azazel again there, in the same terminal, with that
  project's trust, configuration and context files.
- `/cd <dir>` goes on in another directory, with `Tab` completing directory names; a directory of another
  project moves the session into that project's sessions.
- `/worktree [name]` makes a git worktree under `.azazel/worktrees/` on a new branch `azazel/<name>` from HEAD,
  moves the uncommitted changes into it (through `git stash`) and goes on there; `/worktree list` and
  `/worktree remove <name> [--force]` manage them.
- `azazel sessions import <file|URL> [--project <dir>]` makes a session from a session file or a JSON lines
  export, from disk or an `https://` address.
- `azazel export --sanitize` and `/export --sanitize` hide secrets in every format and replace what files held
  (the results of `read`, `grep`, `edit` and the like, and the text given to `write`) with
  `[file content removed]`.
- Print mode takes `-f/--file <path>` (up to 100: text inlined, images attached), `--worktree[=name]` (the run
  happens in a new worktree, whose path is printed at the end) and `--archived` (the session stays out of
  `/resume`, `/open`, `-c` and `azazel sessions list`, which lists it with `--all`).
- `{env:VAR}` and `{file:path}` in any string value of `config.toml`, `models.yml` and `mcp.json`, filled
  once when the file is read: `api_key = "{file:~/.secrets/gateway.key}"`. A `{file:}` path is relative to
  the file that names it. A variable that is not set or a file that cannot be read stops azazel with the
  file and the key named instead of becoming an empty value. A project's files read neither until the
  project is trusted.
- Client certificates per provider for gateways that require mutual TLS: `[providers.<id>.tls]` with
  `cert`, `key` and `ca`, as PEM paths or `{file:}` references. Only that provider's client uses them.
- Per-provider limits: `timeout_secs` (the whole request), `first_event_secs` and `stall_secs` in
  `[providers.<id>]` replace the `[retry]` ones for that provider.
- `{session_id}` in a provider's `headers` becomes the id of the conversation a request belongs to.
- Schedules can check before they run: `azazel schedule add --if "<command>"` runs the prompt only when the
  command holds at its due time (exit 0, or `--if-is <code>`; `--if-matches <regex>` on what it prints;
  `--if-changes` when it prints something new), and `--until "<command>"` ends the schedule once its command
  holds. Checks run before any model is asked. `--ends-after 7d`, `--ends-at <time>` and `--times <n>` end a
  schedule by itself, and `--tz <zone>` reads a cron expression or `at` time in another time zone. The
  `schedule` tool takes the same as `if`, `until`, `ends` and `tz`; the commands of its checks are asked
  about like `shell` commands.
- `azazel schedule pause <id>` and `resume <id>` (and the `schedule` tool's `pause` and `resume`) stop a
  schedule and start it again. `azazel schedule list` shows each schedule's state (active, paused, ended)
  and what its checks said the last time.
- A diff viewer: `/diff` lists the changed files on the left (what happened to each, lines added and removed)
  beside the selected file's diff with its code coloured, in one column or old beside new (`s`, and
  `tui.diff_view = "auto" | "split" | "unified"`; auto is split from 140 columns). `n`/`p` step through the
  files, `[`/`]` through the hunks, `w` wraps long lines, `/` searches every file, and `m` marks a file
  reviewed, which the session keeps until the file's diff changes. `/diff uncommitted` names the default, and
  `/diff <commit, branch, tag or range>` compares with any revision.
- Ten more themes: `dracula`, `nord`, `rose-pine`, `kanagawa`, `one` (`one-dark`, `one-light`),
  `solarized`, `everforest`, `github`, `ayu`, `monokai`, and light palettes for `catppuccin` (Latte),
  `tokyo-night` (Day) and `gruvbox`. A theme with a dark and a light palette follows the terminal's background
  like `auto`; `<name>-dark` and `<name>-light` pin one. `/theme` can be filtered by typing.

### Changed

- GitHub Copilot asks Claude models on its Anthropic Messages API and GPT-5 and later, Grok and MAI Code
  models on its Responses API, where Copilot serves them.
- `tokyo-night` now follows the terminal's background (Night on a dark one, Day on a light one); name
  `tokyo-night-dark` to keep Night everywhere. `catppuccin-mocha` and `gruvbox-dark` are as before.

- In an agent definition `mode` now says what the definition is (`subagent`, `primary` or `all`); keeping an
  agent in plan mode is `permission-mode: plan`. A definition that still says `mode: plan` is listed by
  `/agents` with that message. `azazel migrate` writes `permission-mode`.
- Agents started by an agent kept in plan mode are kept in plan mode too.
- `xai` talks to xAI's Responses API, which xAI names its primary API; Chat Completions is its legacy one.
- `opencode-zen` and `opencode-go` use OpenCode's current addresses (`https://opencode.ai/inference/openai/v1`
  and `https://opencode.ai/inference/go/openai/v1`), and `minimax-code-cn` MiniMax's new mainland-China
  host, `https://api.minimax.cn/anthropic`.
- `[tools] format_on_write` is on by default: a file is formatted only by a formatter its project uses,
  and a missing or failing formatter is a note in the result, never a failed write. An empty
  `[tools.format]` command turns formatting off for that extension.
- `/open` alone opens the session picker; the last link of the last reply is now `/open link` (`/open <n>`,
  `/open <path>` and `/open diagram` are unchanged).
- Releases also have a Linux ARM64 archive (`azazel-linux-aarch64.tar.gz`); the install script picks it on
  ARM64 machines.
- `azazel update` no longer needs a GitHub token: the repository is public. A token in `GITHUB_TOKEN` or
  `GH_TOKEN` is still used when set, which lifts GitHub's limit on anonymous requests.

### Fixed

- `Ctrl+V` attaches a screenshot in Windows Terminal: with an image and no text on the clipboard the terminal
  pastes nothing and lets only the key's release through, which azazel now takes for the key. An empty
  paste from any terminal reads the clipboard for an image too. `Alt+V` works as before.
- `Ctrl+C` twice exits at once in a long session: the end of a session no longer waits for memory
  extraction, which asked a model about the whole conversation (38 s on a 5 MB imported session, even when
  nothing was prompted). A session with something prompted in it is extracted by the next session of the
  project in the background; one resumed and left asks nothing. A further `Ctrl+C` while the session closes
  ends azazel at once.
- Conversations brought over by `azazel migrate` call azazel's tools: their tool calls are renamed (`bash`
  is `shell`, Claude Code's `Read` is `read`, Codex's `apply_patch` is `patch`, ...), so a resumed session
  no longer calls `bash` and gets `unknown tool`. `azazel migrate --fix-chats` renames them in conversations
  imported earlier, keeping a copy of each file it changes. Skills, agents and commands with the name of
  one built into azazel are left out and reported as `skipped`.
- `opencode-go` and `opencode-zen` send the `x-opencode-session` header OpenCode's gateways now require; they
  refused every request with `400 MissingSessionID` before.
- In Windows Terminal the input, its rules and the status line follow the window again when it is resized,
  maximised or zoomed (`ctrl+-`, `ctrl+=`): they span the new width on the last rows instead of keeping the
  width and the row they had, and no rule or status line drawn at the old width is left above them. A
  window narrowed while a popup or the viewer is open no longer has the end of the transcript written over
  when it closes.
- A path an agent names through a symbolic link or a Windows short name (`/var/…` on macOS, which is
  `/private/var/…`; `C:\Users\RUNNER~1\…`) is checked as the file it is: a secret file, a protected file or
  a path outside the project is asked about as it is when named the usual way, and `grep` leaves secret
  files out of a directory named that way too.
- Two agents started at the same moment (from `parallel` in a script, or two `task` calls) no longer take
  the same name, which failed one of them with `cannot write …: File exists`.
- `azazel rpc` writes its frames in the order things happened: a notice given during a run (such as a
  cache miss) comes before the run's `idle`, and what a sub-agent did comes before the run of the lead its
  report starts.

## [0.6.0] - 2026-11-14

### Added

- When a subscription runs out in the middle of a run and no other account or model of the chain can take
  the request, azazel asks instead of failing: "Use the reset" (when the account holds a banked reset that
  gives back what is full), "Wait until reset" (the run waits with a countdown and goes on at the reset
  time; `esc` stops it) or "Pick another model" (the agent goes on with the model you pick). An RPC or ACP
  client gets the same choice as a question. With nobody to ask the run fails as before, unless
  `[usage] auto_reset = true` lets a banked reset be spent.
- Banked resets: `/usage` and `azazel usage` show the resets each login holds, with how many, when the
  first lapses and whether one can be spent now: the reset credits of a ChatGPT plan, and the session
  reset and the weekly resets of a Claude subscription. `/reset-usage [provider]` spends one after showing
  what it gives back. A redemption is written to `~/.azazel/resets/` before it is sent, is sent once and
  never again by itself, and an answer that does not come is reported as "not known", not as "not spent";
  the next usage report settles it. See `docs/models-and-logins.md`.
- `azazel migrate [--from pi|omp|jcode|claude|codex|all] [--only <kinds>] [--dry-run] [--overwrite]
  [--project <dir>]` and `/migrate` bring over what another harness holds on this machine: providers,
  models, roles and fallbacks (to `models.yml` and `[roles]`), API keys (to `auth.json`), skills, custom
  commands (placeholders converted), agent definitions (frontmatter mapped), MCP servers of the user and the
  project, rule and context files azazel does not read where they are, settings that have an equivalent,
  the conversations of every project (as sessions named `imported from <source>: <title>`, with thinking,
  images, tool calls and results, the model of each reply, compactions and sub-agents' transcripts) and
  memories. The source is only read; nothing that is there is replaced without `--overwrite`; sign-ins are
  never copied but listed with the `azazel login <provider>` to run, and a key of a provider the source
  signs in to is left out, so that nothing is billed to a key by surprise; a second run skips what is
  already there. A report lists everything imported, skipped and lost. `/migrate` shows the harnesses found with
  their counts, lets you untick sources and kinds, and shows the plan of a dry run before it writes. See
  `docs/migrating.md`.
- `/settings` is one screen of ten pages behind a row of tabs (Accounts, Models, Appearance, Status line,
  Input, Permissions, Tools, Sessions, Usage, Advanced) and reaches every configuration key. `Tab` and the
  arrows change pages, `/` searches all of them, `r` puts a setting back on its default, and `p` saves to the
  project's config instead of the home config in a trusted project.
- Each settings row shows the value in effect, a mark when it is not the default, and the layer it comes from
  (`home`, `project`, `local`, `env`, `flag`); the tabs count what is changed on each page, and the selected
  setting is described under the list with its key and default.
- Settings are edited in place: switches flip, choices open a list that shows each value in the running UI
  while it is being chosen (theme, symbols, indicator, tool call style), numbers and texts are typed, and
  lists and tables (favourite models, permission rules, formatters, checkers, language servers, account order,
  agent overrides) have an editor that adds, changes, removes and reorders entries.
- Images in the draft: `Ctrl+V` and `Alt+V` take what is on the clipboard. An image is attached and shows as
  a chip, `[Image #1]`, where the cursor was; copied files and text that is nothing but paths of image files
  attach those images (other files become `@path` mentions); other text is pasted. The chip is one character
  to the cursor and the delete keys, the numbers always run from 1 without gaps, undo brings a deleted image
  back, and the prompt is sent with the labels in the text and the images in that order. Where the system
  clipboard cannot be read directly, PowerShell (Windows, WSL), `osascript` (macOS) or `wl-paste`/`xclip`
  (Linux) is asked. BMP images are converted to PNG. `Ctrl+Shift+V` and `Alt+Shift+V` (`paste_text`) paste
  the clipboard's text as text.
- Pasted paths: one path a line, quoted paths and Windows paths (`C:\...`, read as `/mnt/c/...` under WSL)
  are recognised as dropped files.
- `/terminal-setup`: says whether `Shift+Enter` adds a line in the terminal azazel runs in, and where it does
  not, adds the key binding that makes it to VS Code's `keybindings.json`, Windows Terminal's `settings.json`
  (from WSL) or `alacritty.toml`, after asking and with a copy of the file kept beside it; for kitty, WezTerm,
  Ghostty and iTerm2 it shows what to put in.
- `/keys` reports key conflicts under the bindings: keys the key bindings file gives to two actions, keys the
  terminal keeps for itself (`alt+enter` in Windows Terminal, `ctrl+j` in VS Code, the tmux prefix), and keys
  a terminal without enhanced key reporting cannot tell apart.
- `cargo xtask docs-check` compares the docs with the code and fails with one line per difference, naming
  the page and the name: configuration tables and keys with their defaults, trust-gated settings, hook
  events, keymap actions and their default keys, flags, subcommands and their actions, RPC commands and
  frames, the Luau API, slash commands and tools, in both directions. It also checks every `azazel …`
  command line the docs show, that every page is linked from `docs/README.md`, that relative links lead to
  a file and a heading that exist, and that `docs/rpc.schema.json` is current. CI runs it after the tests.
- `AGENTS.md` at the root of the repository, the guide for people and coding agents who change azazel: the
  layout of the workspace, the commands that must pass, how to try a change with a scratch home and the
  scripted provider, the rules for tests and docs, the checklist for adding a feature and the steps of a
  release. `CLAUDE.md` points to it.
- `/restart` starts azazel again in the same terminal on the session that is open, with the options it was
  started with and the model, thinking level and permission mode it is on now: a running session gets onto a
  new version after `azazel update` without losing the conversation. Background sessions and sessions over SSH
  are attached to again.
- `/fix` repairs a conversation the provider refuses: tool calls left without a result are answered as
  interrupted, tool results that answer no call and empty or invalid blocks and messages are dropped, and
  what changed is listed. The repaired conversation is a new branch; the old one stays in the session.
- `[tui] queue_mode = "all"` sends every message queued with `Alt+Enter` as one prompt when the agent
  finishes, instead of one per run (`"one"`, the default). It is on the Input page of `/settings` and applies
  at once.
- Branch summaries: going back with `/tree` has the `smol` role write up in a few lines what happened on the
  branch you left, and adds that to the conversation where it goes on, so the agent knows what was tried
  there. `[session] branch_summary = false` turns it off.
- A muted line says when the lead's prompt cache ran out while the session was idle, with what the next
  request costs because of it (`about $1.58 instead of $0.13` where the model is paid for by the token).
- `[tui] theme = "auto"` (also `/theme auto` and `--theme auto`) follows the terminal's background: `light`
  on a light one, `dark` on a dark one or when the terminal does not say. The terminal is asked once, at the
  start (OSC 11).
- `/copy last <n>` copies the last `n` messages of the conversation, yours and the agent's, as Markdown.
- `/debug` shows where azazel keeps its files, the state of the UI and the session, the terminal's variables
  and the last 200 lines of the log, full screen.
- `docs/configuration.md` documents `[limits]` (`max_cost_usd`, `warn_cost_usd`, `max_turns`), the role of
  each built-in agent with its default, and `--continue-run`; every subcommand is in a table with its
  actions.
- The status line is made of segments you choose: `mode`, `model`, `thinking`, `tier`, `path`, `branch`,
  `context`, `bar`, `rate`, `cost`, `usage`, `agents`, `goal`, `todo`, `queue`, `session`, `time`,
  `git_dirty`, `account` and `cache`. `[statusline]` takes a `preset` (`default`, `minimal`, `powerline`,
  `full`), your own `left` and `right` lists, a `separator` (`dot`, `bar`, `space`, `powerline`) and options
  per segment under `[statusline.segments.<name>]` (`priority`, `icon`, `max`, `style`, the clock's `format`
  and `seconds`, the bar's `cells` and `min_width`). `powerline` draws every segment as a block of colour,
  ended by an arrow with Nerd Font symbols. On a narrow terminal the segment with the lowest priority leaves
  first, on either side.
- `/statusline` sets the status line up in a popup: a preset, a separator, and each segment switched on or
  off, moved to the other side and reordered, with the resulting line shown above the list and on the status
  line itself; `Enter` saves it to `~/.azazel/config.toml`. `/statusline <preset>` takes a preset at once. The
  Status line page of `/settings` applies its changes to the running UI.
- `statusline.command` (home config or a trusted project): a program that is given the session as JSON on its
  standard input (the model, the directory, the session, the context window and the cost, under the names
  Claude Code uses, plus the mode, the thinking level and the branch) and whose first line of output, colours
  kept, replaces the left side of the status line. It runs when the session changed, at most once a second,
  and is ended after two seconds; when it fails the segments come back.
- `Ctrl+P` puts the lead on the next favourite model or role and `Ctrl+Shift+P` or `Alt+Shift+P` on the
  previous one, and the cycle shows above the input for two seconds with the current entry marked. Favourites
  may be roles (`@smol`): a step onto a role makes that role's chain the lead's. With no favourites the keys
  step through the roles that were given models. `Alt+M` and `Alt+Shift+M` still work.
- `Alt+P` opens the model picker (`Ctrl+L` and `/model` still do). It lists the roles first, then the
  favourites, then the models chosen lately, then every other model, and opens on the row of what the lead is
  on.
- `--models a,b,c` names what the cycling keys step through for one run.
- `/usage` is a box in the middle of the window: per provider and account every usage window with a bar, the
  share used, the reset time and what it counts, the plan, extra usage and what it cost, banked resets, the
  account in use, and until when an account is left alone. `r` asks the providers again. `azazel usage`
  prints the same box in a terminal.
- Usage windows of single model families: Anthropic's `limits` rows (`weekly_scoped`, such as the weekly
  allowance of the Fable models) and its `7d_oi` headers, and ChatGPT's `additional_rate_limits`, are read
  and shown (`7d Fable`). Every other window the usage endpoints return is shown too.
- A request no longer starts on an account that is known to be out of allowance for its model when another
  stored account has room: the usage of every stored subscription login is fetched in the background while a
  session is open (`[usage] poll_secs`), and accounts that ran out stay marked across runs in
  `~/.azazel/cache/limits.json` until their reset, a successful request or a usage report with room.
- `[accounts] order` sets the order in which work moves through the accounts of a provider.
- `[usage] redact_email` (on by default) shows e-mail addresses as `j***@example.com` in `/usage`,
  `azazel usage` and `/account`.

### Changed

- An account that ran out of the allowance of one model family (Fable) is left alone for those models only; it
  keeps answering for the others. The line about moving to another account names that window
  (`7-day Fable limit`), and the status line shows the fullest window that counts the lead's model.
- `azazel usage --json` has `in_use`, `spend`, `resets`, `blocks` and, per window, `label` and `scope`; its
  `email` is hidden like everywhere else unless `usage.redact_email = false`. The plain output is laid out
  like the box.
- `get_usage` (RPC): windows carry `scope`, accounts carry `blocks`.
- A full usage window of an account with extra usage on and money left is no longer shown as refusing
  requests.
- The binary is smaller with every feature kept (the Windows build by 8.8 MB, 16%). What changed
  underneath: one TLS library instead of two (rustls on `ring` for every HTTPS connection, Bedrock
  included; aws-lc is gone), dependencies built for size except where the time goes (drawing, Markdown and
  highlighting, regular expressions, JSON, the async runtime, the allocator), the model catalogue, the
  built-in skills and the changelog stored compressed and unpacked when first needed, and SQLite built
  without the modules nothing uses. Start-up is unchanged.
- HTTPS no longer offers the post-quantum hybrid key exchange (X25519MLKEM768), which only aws-lc
  provided. TLS 1.2 and 1.3, the system's certificate store and proxy settings work as before.
- `/settings`: signing in, adding an API key and signing out are on the Accounts page, the default model and
  the model of every role on the Models page. A value set back to its default is taken out of `config.toml`
  instead of being written. Where there is no screen (a session in another process, RPC clients) the same pages
  are a chain of menus.
- Choosing a theme in `/settings` no longer writes a `theme:` line into the transcript for each theme tried.
- `Ctrl+Enter` adds a line, like `Shift+Enter` and `Ctrl+J` (`newline`).
- A change of the window's size (dragging, or zooming the font) is taken in once the size has been still for
  60 ms and drawn once. The live region grows with a taller window, so the input stays on the last rows; on
  Windows it is placed from where the console has its cursor, which is exact. The image row above the input
  (`[N image(s) attached to the next prompt]`) is gone: the chips in the draft say it.

- The built-in skill `azazel-extensions` describes the current version: the hook events `file_changed`,
  `config_change`, `worktree_create`, `worktree_remove` and `setup`, the hook options `once` and `wake`,
  `output-schema` in agent definitions, `allowed-tools` in skills, npm packages, and the whole Luau API
  (`azazel.wrap`, `azazel.prompt`, `azazel.router`, `azazel.classify`, `azazel.session`, `azazel.tools.call`,
  `replaces`).
- `docs/tools.md` lists the `report` tool and `tools.redact_output`; `docs/extensions.md` lists
  `azazel.fs.data_dir` and `before_agent_start` in their tables.

### Fixed

- Typing a whole command such as `/mode` and pressing Enter runs it, instead of completing to a longer
  command that starts with it (`/model`).
- After the window got taller (or the font smaller) the input and the status line no longer stay above the
  bottom of the window.
- On Windows the size taken after a resize was one column and one row too large, so lines were cut one column
  late and wrapped.
- After the window got narrower in a terminal that re-wraps its content, part of the old input box (a rule,
  a blank row) no longer stays behind in the transcript.
- The transcript viewer lays its text out once after a drag instead of at every size on the way.
- An answer of the terminal to what azazel asks it at the start (the size of a cell, what it can draw) that
  was still arriving when the 80 ms were over no longer ends up in the input as typed text
  (`6;7;21;22;23;24;28;32;42c`): an answer that has begun is read to its end.
- On Windows `azazel update` no longer fails with `cannot move ... aside` when the binary an earlier update
  retired is still in use by an azazel that keeps running (as after `/restart`): the binary is retired under
  another name.
- After requests moved to another account, the status line shows that account's usage window at once, not
  the window of the account that ran out.
- What Luau extensions add to the terminal UI is shown and runs; until now it was stored and never used.
  `azazel.status` texts are the new status-line segment `extensions` (in the presets `default`, `powerline`
  and `full`; `/statusline`, `statusline.left` and `statusline.right` place it like any segment),
  `azazel.widget` lines stand above the input, and a key bound with `azazel.shortcut` runs its handler when
  azazel has no action for the key. `/keys` lists these keys with their scripts. See "In the terminal UI"
  in `docs/extensions.md`.

## [0.5.0] - 2026-11-13

### Added

- `run_code` scripts orchestrate: `agents.run(agent, prompt, { model, isolation, schema })` starts an agent
  as `task` does and returns its report, or with a `schema` the value it reported; `parallel{ f, g, ... }`
  runs functions at the same time (at most `team.max_parallel`) and returns their results in the same
  places, so tool calls and agents run side by side; `store(key, value)` and `load(key)` keep JSON values in
  the session, where they survive a resume and follow the session's tree; `tools.search(query)` and
  `tools.describe(name)` find and describe tools the description does not list, MCP tools that are held
  back included.
- `classify(question, choices, { model })` in scripts, and `azazel.classify` in extensions: a small model
  picks one of the choices and says how sure it is (`{ choice, index, confidence, reason, model }`). It is
  asked on the new `judge` role, which falls back to `smol`; its cost is in `/cost` under `classify`.
- Virtual models: an extension's `azazel.router(name, function(request) ... end)` registers `virtual/<name>`,
  which `/model`, `--model`, roles and `set_model` take like any model. The function picks the model (or
  chain, with an optional thinking level) of each request from why it is made (`user`, `continuation`,
  `retry`, `direct`), the model that answered last, and the conversation. The session records the choice
  and, per request, the model it went to with the virtual model behind it (`request_started` has `via`);
  the status line shows `virtual/auto -> provider/model`. Rust extensions use `Registrar::virtual_model`.
  `examples/extensions/auto_model.luau` is a small router. A virtual model is refused while `--provider`
  keeps a run to one provider's models.
- RPC: `State` has `via` and `virtual_models`.
- Schedules: `azazel schedule add "0 9 * * 1-5" "<prompt>"`, `add every 10m "<prompt>"` and
  `add at +2h "<prompt>"` run a prompt at a time, in a background session of its own or, with `--session`,
  in one session every time; `schedule list`, `rm` and `run` manage them. They are kept per project and
  handed to the system's scheduler (Task Scheduler, cron, launchd), so nothing of azazel has to be running.
  A run that was missed is not caught up, and a run is skipped while the one before it is still at work.
  `[schedule] register = false` keeps them without the system's scheduler, for `azazel schedule run --due`.
- Triggers: `azazel schedule add --on ci-failure "<prompt>"` runs the prompt when a CI run fails (read
  with `gh run list` every `schedule.poll_secs` seconds), `--on file:<glob>` when a matching file changes.
  A session that is open in the project (the UI or a background session) watches for them and gets the
  prompt as a message; with several open, one of them owns each trigger.
- `/loop`: `/loop 5 <prompt>` sends a prompt five times, `/loop 10m <prompt>` every ten minutes, and
  `/loop until "<condition>" <prompt>` until the `judge` role, shown the end of the conversation, says the
  condition holds. `Esc`, a round that fails and a check that fails stop it; `schedule.loop_max` (50) is
  the most rounds an interval or a condition takes.
- The `schedule` tool: an agent adds, lists and removes schedules and triggers; adding and removing ask
  for permission like a command.
- `azazel doctor` says which scheduler starts the schedules and whether `gh` is there for a CI trigger.
- Interactive programs: `shell` with `interactive: true` runs a command in a real terminal (a pseudo-terminal;
  ConPTY on Windows) for programs that ask questions, wait for keys or draw a screen: editors, REPLs,
  installers, `git rebase -i`, logins. The call returns the first screen and a terminal id, and the new `pty`
  tool reads the screen (`read`, which can wait for a change, for a text or for the end), types text and keys
  (`send` with `text`, `keys` such as `ctrl+c` or `down`, and `submit`), and ends the program (`stop`). With
  `wake_on_exit` the lead is told when the program ends, with its last screen and the saved log
  (an `artifact://` address).
- The terminal of such a program opens as a popup and follows it live. `Enter` gives you the keyboard, after
  which every key goes to the program and the agent's input waits; `Ctrl+G` hands it back, `Esc` hides the
  box, `Ctrl+X` stops the program. `F3` (`terminal`) and `/terminals` bring a hidden terminal back.
- Typing into a terminal is decided by the rules for `shell`: it is allowed where the program is, and the text
  is held to `deny` rules, the push guard and the destructive-command and secret-file checks like a command.
- Trace export: `[telemetry] exporter = "otlp"` or `"langsmith"` sends each prompt as a trace of its own
  (prompt, model request, tool call; a sub-agent under the call that started it) with models, tokens, cost,
  errors and durations, to an OpenTelemetry collector over HTTP or to LangSmith's runs API. Every span names
  its session (`session.id`; LangSmith threads), and a prompt arrives when it ends. Off by default.
  Prompt and reply text, tool input and output go only with `content = true`, secrets hidden. Spans are sent in
  batches beside the session: no turn waits for the backend, and its first failure is logged once.
- `/share` uploads the conversation, secrets hidden, as a secret gist through `gh` and prints the link. It says
  what is uploaded and asks first.
- `/bug [what went wrong]` and `azazel bug` write a bug report to a zip under `~/.azazel/reports/`: version,
  system, `azazel doctor`, the settings in effect with secrets removed, the end of the log and, when asked for,
  the conversation with secrets hidden. They offer to open an issue with the summary through `gh`; the zip stays
  on the machine.
- `azazel doctor` says where traces go and whether `gh` is there for `/share` and `/bug`.
- Permission mode `bypass`: nothing is asked and no guard applies except your `deny` rules and the push guard.
  It is entered with `/mode bypass` (a warning box that starts on `No`), `--mode bypass` or `/settings`, never
  with `Shift+Tab`; the status line shows it in the colour of errors; a project's config may set it only once
  the project is trusted.
- Secret files (`.env`, `*.pem`, `*.key`, SSH keys, cloud and package credentials under the home directory,
  azazel's own login file, and `permissions.secret_paths`) are asked about before an agent reads or writes one,
  in every mode but `bypass`. A shell command that names one counts (`cat .env`, `curl -d @.env`). The prompt
  offers `Allow once` and `Allow this session`, never `Always allow`; `grep` over a directory passes them by.
- A download piped into an interpreter (`curl … | sh`, `iwr … | iex`, `bash <(curl …)`) is a destructive
  command: asked about in every mode but `bypass`.
- `tools.redact_output = true` takes secrets out of tool results before the model and the session file get
  them; the tool card says how many were redacted.
- RPC: `approval_request` carries `secret`; ACP offers `Allow this file for this session` for a secret file.
- `session_recall`: an agent reads its own conversation back from the session file, including what a summary
  replaced and tool results that were elided. It searches by words (best match first) or by regular
  expression, returns entries in full by id (`expand`) or between two ids (`range`), and lists the files the
  conversation read and wrote with the entries that did it (`touched`). It only reads, and coordinator mode
  keeps it.
- `/context` is an inspector: the lead's last request by category (each part of the system prompt by name,
  AGENTS and context files, the skill index, memory, tool schemas with each MCP server on its own, messages,
  tool calls, tool results, images), each with its tokens, its share and a bar. `enter` opens a category's
  exact text in the full-screen viewer. The numbers use the counter compaction uses and are scaled to the
  input tokens the provider counted.
- `azazel context [PATH|ID] [--json]` prints the same breakdown for a saved session from the `context.json`
  the session keeps of its last request; over RPC, `run_command context` takes `json` and
  `text <request> <category>`.
- Stall watchdog: a provider that sends nothing for `retry.first_event_secs` (20) after a request, or for
  `retry.stall_secs` (120) in the middle of a reply, is given up and the same model asked again after a
  pause. The half of a reply that had arrived is dropped and never reaches the model. A model that stalls
  `retry.max_stalls` (3) times within a request is left for the next one in the chain. The transcript and
  print mode say `no answer from <model> for 20 s; retrying`; the RPC `retry` event carries `stalled_secs`.
- Done-check (`guards.done_check`): when the lead stops after `write` or `edit` changed code and no build,
  test, linter, `[verify]` command or clean check on write ran since, it is told once per prompt to prove the
  change or say plainly that it is unverified.
- Stuck guard (`guards.stuck_after`): the result of a `shell` command that has failed three times in a row in
  a turn tells the agent to form a new hypothesis before trying it again.
- Runaway guard (`guards.runaway`): a reply that repeats a block of 200 characters or more three times in a
  row is stopped as it is written and asked for again, like a reply that matched a stream rule.
- Durable runs: the session file now records where each run stands (`run_started`, `request_started`,
  `tool_started`, `run_ended`), as notes beside the conversation that an older azazel skips. A session whose
  process was killed in the middle of a run says so when it is opened again, and `/continue`,
  `azazel -c --continue-run` and the RPC command `continue_run` go on with it: calls that only read are run
  again, other calls that had started are reported to the model as interrupted, and a request that was never
  answered is sent again.
- `azazel ps` lists a background session whose process died in the middle of a run as `interrupted`, and
  `azazel attach <id>` starts it again on the same session, with the options and mode it had, and goes on
  (`[session] resume_runs = false` makes it wait for `/continue`). `azazel kill <id>` forgets it.
- Several clients can be attached to one background session at once. Each is told where the session stands
  when it attaches (`snapshot` in the `attach` response: the reply being written, running tools, queued input,
  waiting requests) and then sent everything; any of them may prompt, steer or answer, what one types shows
  on the others (`user_input`), and a request one answers closes on the others (`request_closed`).
- Named prompts: `request_id` on the RPC `prompt`, `azazel bg --request-id <id>` and `_meta.requestId` on an
  ACP `session/prompt`. A prompt sent again under the same name starts nothing and answers with the state of
  the run the first one started, for as long as the session exists.
- `web_search` asks the lead's own model provider to search when it has a search tool: Anthropic's
  `web_search` server tool, the `web_search` tool of the Responses API (OpenAI, the ChatGPT login, xAI) and
  Gemini's Google Search grounding. It needs no search key and works on a subscription login. Each query is
  one request on the lead's model; the numbered results are read from the pages its answer cites. A search
  that fails, or cites nothing, is answered by the configured backend instead. `[web] search = "provider"`
  uses the provider alone, `provider_search = false` leaves it out, and `/cost` counts the requests under
  `web_search`.

- `/cost` reports the prompt cache: the share of the session's input that was read from it, the same per
  model, and the last requests that missed it with the cause (the model, the tool list, a named part of the
  system prompt, the thinking level, a rewritten message, or the five minutes a provider keeps an unused
  cache). `cache.report_misses = true` also says so in the transcript when it happens.
- `cache.warming = "idle"` keeps Anthropic's prompt cache alive while a session waits for you: shortly before
  it would expire the lead's last request is sent again for one token, for up to `cache.warm_minutes` after the
  lead's last request and only when at least 4096 tokens are cached. `/cost` shows the warming requests and
  when the next one is due. Off by default.
- The `AGENTS.md` (or `CLAUDE.md`) of a directory other than the one you started in reaches an agent with its
  first tool call that names a path there, together with those of the directories above it, once per agent
  and session and within the 64 KB of the context files (`context.nested`).
- `@path` in `AGENTS.md`, `CLAUDE.md` and rule files places that file in the text, relative to the including
  file or the project root, up to `context.include_depth` files deep. Cycles are refused, and only files of
  the project and of `~/.azazel` that hold no credentials can be included.
- `ask_user` asks several things at once: `questions` (up to 6, each with a short `header`) are answered in
  one form with a tab per question (`Tab`, `Shift+Tab`) and a `Send` tab that shows the answers first.
  A question can carry the `code` or the `diff` it is about and name the option the agent would take
  (`recommended`), which is marked and is where the selection starts.
- `ask_user` with `async: true` returns at once; the answers reach the agent that asked as a message, a steer
  while it works and a new prompt when it has stopped.
- The fleet view: `Down` in an empty input puts the keyboard in the roster. `Enter` opens the selected
  agent's work in a popup (its task, its replies as they are written, its tool cards), typing there steers
  it, `Ctrl+X` stops it; `x` in the roster stops the selected agent. `o` in the agent hub opens the same
  popup for any agent, finished ones included.
- `@<agent id> text` at the prompt sends the text to that agent and `@<definition> text` starts an agent from
  that definition; `@` at the start of a prompt completes both before the files.
- RPC: the `form` request, `recommended`, `code` and `diff` on `ask`, the `agent_mention` command, and
  `user_input` frames with `agent` for what a sub-agent is handed. `azazel attach --plain` answers a form
  with `/answer a; b; c`.
- GitHub addresses in `web_fetch`, `web_grep` and `read`: a repository is cloned one commit deep under the
  artifacts directory and comes back as its file tree, its README and the path of the clone; a directory, a
  file (with `#L10-L20`, those lines), a pull request (`/files` or `.diff` for the changes), an issue and an
  Actions run (its jobs and the logs of the failed steps) come from GitHub's API. Everything goes through `gh`
  when it is signed in, so private repositories work; otherwise GitHub is asked without a login.
- YouTube videos in `web_fetch` and `read`: the captions as a transcript with the time of each part.
- `read` converts Word, PowerPoint, Excel and mail files (`.docx`, `.pptx`, `.xlsx`, `.msg`, `.eml`) to
  Markdown in a directory under the artifacts directory and returns an outline by line; pictures, every sheet
  as CSV and attachments are files beside it. `offset` and `limit` then read lines of the Markdown. New cargo
  feature `office`, part of the default build.
- `azazel secrets add <name> --host <host> --header "Name: value"` (or `--query "name=value"`, or `--basic
  "user:password"`; `-` asks for the value at the terminal) stores a credential for the requests agents make
  to one host, in `~/.azazel/secrets.json` (a file of its own beside `auth.json`, and a secret file for the
  permission rules). `azazel secrets list` shows names, hosts and kinds, never a secret; `azazel secrets rm
  <name>` forgets one; `azazel doctor` names them.
- `http` tool: one request to a web API (`method`, `url`, `headers`, `body` or `json`), returning the status,
  the response headers and the body. The credential stored for the host is added to the request and taken out
  of everything that comes back, so the agent uses a service without holding its key. It is sent over https
  (or to this machine) only and never to another host; redirects are followed for a `GET` or `HEAD` on the
  same host only. Permission subjects are `domain:<host>` and, with a stored credential, `auth:<service>`:
  an `allow` has to cover both.
- `azazel secrets add-site <url-pattern> --username <name>` stores the login of a site, and the `browser`
  action `fill_login` types it into the fields `ref_user` and `ref_password` when the address of the page
  matches the pattern. The password goes into a password field or nowhere, and is taken out of whatever the
  browser tool returns afterwards.
- `browser` action `handoff`: the browser is shown in a window on the same profile with the same tabs, you
  are asked to finish there (`reason`) and press Enter, and the agent carries on with the page as you left
  it. For logins you type yourself, second factors and CAPTCHAs.
- Resources for one run: `-e/--extension <path>` loads a Luau script, or a directory laid out like a package
  (skills, agent definitions, commands, scripts, MCP servers) with its code enabled; `--skill <path>` adds a
  skill or a directory of skills; `--mcp-config <file>` adds the servers of an `mcp.json`; `--theme <name|file>`
  sets the theme. Nothing is installed or remembered. They are trusted like your own files, win over what is
  found elsewhere under the same name, and still load with the `--no-*` switches and `--bare`.
- `--provider <id>` takes a run's models from one provider: names given to `--model` and `/model` are looked
  up among its models, the picker lists only them, and without `--model` the lead keeps the models of its
  chain that are that provider's.
- `azazel pkg add npm:<name>[@<version or tag>]` installs a package from the npm registry without npm or Node:
  the tarball is checked against the SHA-512 the registry lists and unpacked like a clone; no install script
  runs and no dependency is fetched. `azazel pkg update` moves it to what `latest` or its tag names now.
  `NPM_CONFIG_REGISTRY` names another registry.
- Extensions can replace and wrap tools. Luau: `azazel.tool{ ..., replaces = true }` puts a tool in the place
  of the built-in (or MCP, or other extension's) tool of that name, and `azazel.wrap(name, { before, after })`
  runs functions around every call of a tool: `before` may change the arguments, refuse the call or answer
  it, `after` may change the result. Rust: `Registrar::replace_tool`, `replace_tool_source`, `wrap_tool` and
  the `ToolWrap` trait. A disabled script replaces and wraps nothing. `/tools` and `azazel doctor` say which
  tools are replaced or wrapped, and by which script.

### Changed

- `[web] search = "auto"` now tries the lead's provider first, then `brave`, `tavily`, `exa`, `searxng` and
  `duckduckgo` as before. `azazel doctor` names who answers: `web search: provider (<model>), then <backend>`.
- The details of a `web_search` result name the backend of each query, and `provider_error` when the
  provider's search was passed over.
- The permission mode `ask` is now called `manual`, everywhere a mode is named: `permissions.mode`, `--mode`,
  `/mode`, RPC `set_mode` and `get_state`, ACP session modes, the `permission_mode` of hooks, `ctx.mode` in
  Luau. The old name is refused with a message that names the new one. The `ask` list of rules is unchanged.
- One mode governs the whole session. A change of mode applies at once to the lead and to every sub-agent,
  running ones included; an agent definition can only narrow it (`mode: plan`).
- `auto` mode keeps every safety guard: it asks about protected paths, secret files and destructive commands.
- Plan mode refuses a write or a command before a protected path or an `ask` rule can turn it into a question.
- Approving a plan leaves plan mode only when the session is in it: a plan from an agent whose definition keeps
  it in plan mode no longer changes the session's mode.
- An elided tool result now names the entry that holds it,
  `[result elided: <n> bytes; session_recall expand=<id>]`, and a compaction summary ends with a note naming
  the newest entry it covers. The summariser sees entry ids and puts them after facts whose detail it leaves
  out. An agent without `session_recall` gets the notes as before.
- `/context` without a request to show says so instead of estimating how full the window is; the status line
  still shows that.
- A provider's model list that does not answer no longer holds the first request up for minutes: it is given
  up after `retry.first_event_secs`.
- `azazel attach` no longer refuses a second client, and `attach --take` disconnects every client.
- Responses of a background session go to the connection that sent the command, under the id that client
  chose, so two clients need not agree on ids.
- A prompt sent after a reply whose tool calls never got a result (a killed process, a conversation taken up
  in the middle of a run) now answers those calls first, so the provider no longer rejects the request.
- What changes while a session runs is no longer part of the system prompt: the date and git branch, plan
  mode, the goal, the memories kept in the prompt and the task list reminder are sent after the conversation
  as a `<system-note>`, outside what a provider caches. A mode switch, a new goal or a saved memory used to
  make the next request pay for the whole conversation again; now the cached prefix is read as before.
- The task list reminder is part of that note instead of a message of its own.
- A select question that allows your own answer takes it in the same box, under the options, instead of in
  a second one; `Esc` there returns to the options.

## [0.4.0] - 2026-11-13

### Added

- Built-in themes `catppuccin-mocha`, `tokyo-night`, `gruvbox-dark` and `dark-daltonized`, and two new theme
  colours, `surface` and `backdrop`.
- `tui.glyphs` (and `AZAZEL_GLYPHS`) chooses the symbols the UI draws with: `unicode` (default), `nerd` for
  Nerd Font icons, or `ascii`.
- New configuration keys: `tui.popups`, `tui.indicator`, `tui.indicator_text`, `tui.session_accent`,
  `tui.tool_style`, `tui.redact`, `tools.check_on_write`, `[tools.check]`, `tools.check_report`,
  `tools.read_guard`, `tools.scan.secrets`, `lsp.idle_secs`, `lsp.write_severity`,
  `lsp.servers.<name>.warm_files`, `checkpoints.timeout_ms`, `checkpoints.exclude` and
  `mcp.idle_timeout_secs`.
- Checks on write: after `write` and `edit` the linter for the file's kind runs on it when it is installed
  (clippy, ruff, eslint or oxlint, shellcheck, go vet, actionlint, hadolint, or your own from `[tools.check]`).
  Errors join the tool result; when the lead stops it is told once what was found on the lines the turn
  changed (`tools.check_report`), with the files that could not be checked. A write waits 5 seconds for its
  checker; a slower one finishes in the background (60 seconds at most) and its findings come with that report.
- clippy, eslint and go vet run the project's own code to check a file (build scripts, macros, the eslint
  config), so they run only in a trusted project. A project with a `Cargo.toml`, an eslint config or a `go.mod`
  at its root now has something to trust when one of them is installed, and the UI asks once.
- Secret scan: with `gitleaks` installed and a trusted project, the project is scanned once per session in the
  background and the places found join that report, never the secrets.
- `azazel doctor` lists the installed checkers and says whether secrets are scanned for.
- `web_fetch` returns a long page in parts: `offset` (first line) and `limit` (characters, default 30000),
  with a last line that names the lines shown and the offset to continue from. `read` of a URL pages the
  same way with its own `offset` and `limit`.
- `web_grep` searches a fetched page by regular expression or plain text and returns the matching lines
  with their numbers, from the same cache as `web_fetch`. It is governed by the `web_fetch` permission
  rules, and the `scout`, `planner` and `researcher` agents and coordinator mode have it.
- `web_search` takes up to five `queries` in one call, searched three at a time, each with its own
  section; a query that fails says so without losing the others.
- `web_fetch` returns the text of a PDF, under a first line naming the file it saved.
- `browser` `wait` can wait for `role:<role> "<name>"`, `url:contains:<s>`, `title:contains:<s>` and
  `gone:<selector>`, and `poll_ms` sets how often it looks.
- The status line shows how fast the lead writes (`↯ 78 tok/s`): an estimate while a reply streams, the
  provider's own token count once it ends. It stays, muted, until the next prompt.
- A working indicator that moves: a band of light passes over `thinking` / `running <tool>` above the input.
  `tui.indicator` chooses `shimmer`, `kitt` or `static`, `tui.indicator_text` sets phrases to show in turn, and
  `tui.session_accent` tints the band with a colour of the session's own.
- On terminals at least 100 columns wide the status line draws the context window as a bar
  (`◫ 42% [━━━╸────]`).
- `/settings`, Appearance: theme (a list of the built-in themes and the files in `~/.azazel/themes`), symbols,
  working indicator, session colour, tool call style, hiding secrets and popups. All of them change the running
  UI at once.
- Menus, pickers, questions, approvals, plan reviews and every step of `/settings` open as a box in the middle
  of the window over the dimmed transcript, which is back exactly as it was when the box closes
  (`tui.popups = false`, or a window under 44x12, keeps them in place of the input).
- `/glyphs` picks the symbol set from a list in which every row is drawn in its own symbols, and saves it.
- `Ctrl+O` in a box whose text does not fit (a long plan, a long command) opens all of it full screen.
- The card of a `read` shows the file as a listing: its line numbers in a column and the code coloured by
  its language. A directory is a tree, with sizes in a column.
- The cards of `grep` and `web_grep` put the lines found under the name of their file, behind their line
  numbers, with the text searched for picked out; `glob` puts files under their directory.
- `tui.glyphs = "nerd"` adds an icon before files and directories in tool cards.
- `tui.tool_style = "compact"` shows a finished tool call on one row and calls that follow one another as a
  tree under a row that counts them; an edit keeps its diff. `Ctrl+O` writes the last group as full cards.
- `tui.redact` (on by default) hides API keys, tokens, `Bearer` tokens, `…KEY=`/`…TOKEN=`/`…SECRET=`/
  `…PASSWORD=` values and PEM private keys in tool cards, the transcript viewer and Markdown and HTML
  exports (`[redacted:<kind>]`). The model and the session file keep the text.
- A tool card whose body was cut says how long the whole output is (`4.1k chars`).
- The task list survives: it is rebuilt from the session on `-c`, `--session`, `--fork`, `/resume`, `/tree`,
  `/rewind` and `/fork`, and while it has open items the agent is reminded of it with every request.
- `ask_user` takes a `type` (`select`, `multiselect`, `text`, `confirm`), a `context` shown above the
  question, and `allow_freeform`, which adds an `Other…` row to type an answer.
- `Allow this session` in the permission prompt allows a rule until azazel exits without saving it (RPC:
  decision `session`; ACP: option `allow_session`; plain attach: `/session`).
- MCP servers have a `lifecycle` (`eager`, `lazy`, `lazy-keep-alive`). A `lazy` server is started by the
  first call into it and stopped after `mcp.idle_timeout_secs` without one; its tools, prompts and
  instructions are offered meanwhile from `~/.azazel/cache/mcp/`.
- `includeTools` and `excludeTools` in an MCP server's entry choose which of its tools agents get.
- Checkpoints: a fork continues the history of its parent, the shadow repository is packed at the end of a
  session, and `checkpoints.exclude` is applied.
- The read guard knows lines. `edit` must be of lines the agent has read: a `read` with `offset` and `limit`
  counts for the lines it returned, several reads add up, and an edit elsewhere is refused with
  `edit targets lines 40-52 of src/a.rs, which you have not read; read them first`. What an agent read stays
  read through its own edits and, line by line, through changes made by others.
  `tools.read_guard = "file"` brings the old rule back and `"off"` removes the guard.
- `/allow-edit <path>` lets the next edit of one file through, whatever the agent has read of it.
- `lsp` has three new actions. `outline` lists every symbol of a file with its kind, lines and declaration;
  `read_symbol` returns the source of one symbol (`Type.method`, or `occurrence` among several of a name),
  which then counts as read, so an agent can edit a function of a large file without reading the file;
  `rename_file` moves a file and has the language server update the files that refer to it.
- `warm_files` of a language server are opened as soon as it starts, and `lsp.write_severity = "warning"`
  adds the server's warnings to what follows a write.
- `ast_grep`, when [ast-grep](https://ast-grep.github.io) is installed (`ast-grep` or `sg`): search code by
  its syntax tree with `$NAME` and `$$$NAME` metavariables, or rewrite what matches. A replacement is
  previewed as a diff and written with `apply: true` to the files named; each file is written like an edit
  (read guard, format, checks, language server), and all of them or none. `azazel doctor` says whether it is on.

### Changed

- `write` over an existing file takes having read all of it; a read of a part is no longer enough
  (`you have read only part of src/a.rs; read the rest before overwriting it, or change it with edit`). Notes
  and logs (`.md`, `.txt`, `.log`) still need only a read of any part.
- Language servers stop after `lsp.idle_secs` (240) without a touched file and start again on the next touch;
  `/lsp` shows `stopped, idle`.
- `web_fetch` no longer returns a page of any size in one piece: more than `limit` characters come in parts.
- Every symbol outside tool cards (the prompt, rules, spinner, status line, todo list, roster, queued
  messages, Markdown bullets, quotes and tables, the transcript viewer, side questions, pickers and popups)
  follows `tui.glyphs`. At `ascii` the UI draws with plain ASCII only, and the opening banner uses thin letters.
- The status line shows the cost only when the lead answers with an API key. On a subscription you signed in
  to, it shows the fullest usage window instead (`◔ 61% 5h`), from the first response on rather than only once
  the window is nearly full.
- A status line that does not fit drops whole segments from the end of its left side (goal, agents, cost,
  speed, context, directory, branch) before it shortens the model. A long working directory keeps its end.
- `accept-edits` is marked `⏵` in the status line; `⏵⏵` is `auto` alone.
- Tool cards follow `tui.glyphs` like the rest of the UI: at `ascii` their frame is `+`, `-` and a vertical
  bar and their state is `[+]`, `[!]` or `[-]`.
- Every list has a bar beside the selected row, details in a column of their own, a scrollbar when it is longer
  than its box and, where it filters as you type, a count of the rows that match.
- A plan under review is shown in the review box, and a note on an approval stands out in the warning colour;
  an approval for a call that would destroy work has a warning-coloured frame.
- The model pickers show each model's context window and price (`ctx 200k · $3/$15`), or `subscription` for a
  provider used through a login; the theme picker shows each theme's colours; `/settings` rows show their
  current value in a column of its own.
- MCP servers that run as a local command are `lazy` by default: they are no longer started with the
  session. `"lifecycle": "eager"` in an entry keeps the old behaviour.
- A question the user dismisses, or that nobody can answer, is no longer a failed tool call: `ask_user`
  returns `the user declined to answer`. Its options are checked (2 to 8, no duplicates).
- The last choice of the permission prompt is `Deny and say why`.
- A prompt that changed no file takes no snapshot of its own.
- RPC: an `ask` request carries `expects`, `context` and `allow_freeform`.

### Fixed

- The card of a followed sub-agent's tool call shows what the call was about (the file, the command) instead
  of its raw arguments.
- `write` refuses file names Windows reserves for devices (`aux.c`, `NUL`, `com1.txt`), on every system.
- The task list of the previous session no longer stays on screen after `/new` or `/resume`.
- A `git` that hangs can no longer hold up a prompt: a snapshot is stopped after `checkpoints.timeout_ms`
  and checkpoints turn off for the session.
- A rewind that fails part of the way puts the files back as they were.

## [0.3.0] - 2026-11-13

### Added

- New configuration tables: `[session]`, `[limits]`, `[notify]`, `[editor]`, `[voice]`, `[advisor]`,
  `[rules]`, `[presets]` and `[[stream_rules]]`, plus new keys in `[tui]`, `[team]`, `[permissions]`,
  `[tools]` and `[update]`. Settings that name a program to run are ignored in an untrusted project.
- Session lists come from an index kept beside the session files, so pickers open without reading every
  session again; sessions are listed most recently used first.
- The prompt can follow the flags without `-p`: `azazel fix the tests` opens the UI and starts on it, and
  `azazel -p fix the tests` no longer needs quotes.
- `@image.png` in a prompt attaches the image (up to 8 per prompt).
- Model names may be partial everywhere you type one (`--model fable`, `/model haiku:high`); `azazel models`
  lists the models you can use.
- Launch flags: `--session <path|id>`, `--fork`, `--name`, `--session-dir`, `--no-session`, `--add-dir`,
  `--set table.key=value`, `--tools`, `--no-tools`, `--disallowed-tools`, `--system-prompt`,
  `--append-system-prompt`, `--no-extensions`, `--no-skills`, `--no-hooks`, `--no-context-files`, `--no-mcp`,
  `--no-memory`, `--bare`, `--max-turns` and `--max-cost`.
- A cost cap: past `[limits] max_cost_usd` (or `--max-cost`) no agent makes another request, and a warning is
  shown once at `warn_cost_usd`.
- `azazel auth status`, `azazel completions <shell>`, and `/add-dir` and `/dirs` in the terminal UI.
- Sessions name themselves after the first reply (a short title from the `smol` role); `--name` sets one.
- `azazel sessions list|search|delete|prune|export` and `azazel export`; exports can be Markdown, HTML (one
  file, no scripts) or JSON lines, and `/export` picks the format from the file name.
- `[session] retention_days` deletes old unpinned sessions in the background.
- `/name` names the session, or has a name suggested; the name shows in the welcome line.
- `/session` shows what the open session holds: messages, branches, tokens and cost, model, checkpoints,
  agents.
- `/resume` keys: `Ctrl+R` rename, `Ctrl+D` delete, `Ctrl+P` pin, `Ctrl+N` named only, `Tab` preview. Pinned
  sessions are listed first.
- `/tree`: `Alt+L` labels an entry, `Ctrl+L` lists labelled entries, `Ctrl+U` lists your prompts.
- `/retry` (`F5`) sends your last prompt again; the first attempt stays as a branch.
- `/handoff [focus]` continues in a new session that starts from a brief of this one.
- `/search <text>` finds sessions by what was said in them and resumes the one you choose.
- `/consult [question]` asks a saved session a question without resuming it.
- Prompt history is kept per project across sessions: Up/Down and `Ctrl+R` reach earlier sessions' prompts.
- `azazel stats`: sessions, prompts, tokens and cost per day, model, project and tool.
- `azazel changelog` and `/changelog` (in the viewer); the first start after an update says how many changes
  it brought.
- Several accounts per provider: `azazel login <provider> --as <label>`, `azazel logout <provider> --account
  <label>`, and `[providers.<id>] account` to choose the default one.
- `/account` lists a provider's accounts with their usage windows and lets you use one for the session, make it
  the default, sign it out or add another.
- When an account runs out of its usage allowance, azazel moves to the provider's next account and asks the
  same model again, and says so.
- Service tiers: `/fast`, `/slow` and `--tier` ask OpenAI models for priority or flex processing and Claude
  models for fast mode; the status line shows the tier.
- Model presets: `/preset`, `/preset <name>`, `/preset save <name>` and `--preset <name>`.
- Rule files in `.azazel/rules/` and `~/.azazel/rules/` that apply always, when an agent touches matching files,
  or on request through `rule://<name>`; the rule files of Cursor, Windsurf, Copilot, Gemini, Cline and
  `.claude/rules/` are read too (`[rules] compat`).
- Stream rules: a `trigger` in a rule file or `[[stream_rules]]` in the config stops a reply as it is written and
  asks again with the rule.
- `/rules`, `azazel rules list` and `azazel rules test`.
- Hook options `once` and `wake`, and hook events `file_changed`, `config_change`, `worktree_create`,
  `worktree_remove` and `setup`; `/hooks` lists every hook, where it comes from and how it last ran.
- Commands that destroy work (`git reset --hard`, `rm -r` outside the project and others) are asked about in
  every mode; `[permissions] destructive` sets `ask`, `allow` or `deny`.
- API keys are read from `~/.azazel/.env` and, in a trusted project, from the project's `.env`.
- `azazel mcp import` copies servers from Claude Desktop, Claude Code, Cursor, VS Code and Windsurf;
  `azazel mcp approve` and `azazel mcp reject` decide about a project's servers.
- Edit the draft in your own editor with `Ctrl+G` (`[editor] command`, `$VISUAL`, `$EDITOR`).
- Vim keys in the input (`/vim`, `editor.mode = "vim"`).
- A kill ring: `Ctrl+Y` pastes what `Ctrl+K`, `Ctrl+U`, `Ctrl+W` and `Alt+D` cut; `Alt+Y` cycles.
- Long pastes fold into one token; dropped files become image attachments or `@` mentions;
  `@"path with spaces"` works.
- `!!command` runs a shell command without telling the agent.
- `Ctrl+S` stashes a draft; `Alt+Up` takes a queued message back.
- `Alt+T` steps the thinking level; `Alt+M` and `Alt+Shift+M` step through favourite models (`Ctrl+F` in the
  model picker).
- A full-screen transcript viewer (`F2`, `/transcript`) with search, jumps, copy and the mouse wheel.
- `/copy`, `/tools`, `/jobs`, `/todo`, `/trust`, `/forget-approvals`; `/permissions` can remove and add rules.
- `/settings` has sections for appearance, editor, permissions, notifications, limits, sessions, memory,
  updates, voice and team.
- `Ctrl+B` moves a running shell command to the background.
- `read` reads PDFs as text, page by page (`pages: "2-6"`, 20 pages per call), and says so when a PDF is
  scanned; it shows Jupyter notebooks cell by cell with their outputs.
- New `read` addresses: `session://`, `session://<id>`, `job://<id>`, `memory://`, `memory://<id>`,
  `memory://search/<query>`, and with the `gh` program installed `pr://`, `pr://<n>`, `pr://<n>/diff`,
  `issue://`, `issue://<n>`.
- `run_code` tool: the agent runs a Luau script that calls its other tools and gets back only what the script
  prints and returns; every call inside passes the permission rules. Luau extensions can call tools with
  `azazel.tools.call(name, args)`.
- Format on write: `[tools] format_on_write = true` runs the file's formatter after `write` and `edit`;
  `[tools.format]` sets commands per extension.
- Quick-add memory: a one-line input starting with `# ` is saved as a project preference.
- Voice input: `Ctrl+Space` or `/voice` records from the microphone, a second press transcribes and puts the
  words in the input, `Esc` cancels; the input rule shows the recording time and a level meter.
- Spoken replies: `/speak on|off|stop` reads the final reply of each run aloud; `Esc` or typing stops it.
- `/btw <question>` asks about the session on the side while the agent works. The answer appears in a panel
  where you can copy it, send it to the agent or ask a follow-up; nothing is added to the session.
- `/review [ref]` and `/security-review [ref]` start a reviewer on your uncommitted changes, or on the commits
  since a branch, tag or commit.
- `/task <agent> [name=<id>] <prompt>` starts any agent yourself; its report goes to the lead.
- `/diff` shows uncommitted changes file by file in the viewer; `/diff turn` and `/diff session` show what
  changed since your last prompt or since the session began.
- `/commit [hint]` drafts a commit message, lets you edit it and commits as you. It never amends or pushes.
- Typed results: give an agent a `schema` in a `task` call, or `output-schema` in its definition, and it hands
  back JSON that matches. The value is checked, a mismatch is sent back for correction, and `agent://<id>`
  returns the JSON.
- `azazel -p --json-schema <FILE|JSON>` prints only JSON that matches the schema and exits 1 when the run
  produced none.
- Coordinator mode (`--coordinator`, `/coordinator on|off`, `[team] coordinator`): the lead plans and delegates
  and has no tool that edits files or runs commands. A session remembers the mode.
- Advisor (`[advisor] model`, `when = "stop"`): a second model reviews the lead's work before it stops and can
  send it back for one more round. `/advise [question]` asks it on demand.
- `azazel doctor` reports the advisor and coordinator settings.
- `azazel acp`: use azazel as the agent of an editor that speaks the Agent Client Protocol. Prompts, tool calls
  with diffs, permission requests, the task list as the plan, modes, cancel, and loading a stored session.
- `azazel mcp serve`: serve azazel to another MCP client. `azazel_prompt` runs a task and returns the reply and
  a session id to continue with; `read`, `glob`, `grep`, `web_search` and `web_fetch` are served under their
  own names.
- RPC commands: `new_session`, `resume_session`, `fork_session`, `list_sessions`, `get_messages`, `get_tree`,
  `set_leaf`, `set_name`, `set_thinking`, `set_tier`, `compact`, `retry`, `rewind`, `shell`, `export`, `btw`,
  `list_models`, `get_usage`, `run_command`. The first line is `{"type":"hello","protocol":1,"version":…}`.
- Crates `azazel-protocol` (typed commands and frames) and `azazel-client` (a Rust client),
  `examples/client-demo`, a Python example, and `docs/rpc.schema.json`.
- Luau: `azazel.prompt(name, render)` adds a system prompt part; `azazel.session` reads and changes the open
  session.
- The terminal bell and a desktop notification when an agent needs you or a long run ends or fails while the
  terminal is not focused (`[notify]`).
- The terminal title shows the session and its state; the tab shows progress in Windows Terminal, Ghostty,
  WezTerm and iTerm2.
- The machine is kept awake while agents work (`[notify] keep_awake`).
- Clickable links in replies and on the file names of `read`, `write` and `edit` cards; `/open` opens the last
  link of the last reply, a numbered link or a file.
- Pictures returned by tools are shown inline in kitty, Ghostty, iTerm2, WezTerm and Sixel terminals
  (`[tui] images`).
- Mermaid diagrams drawn inline and `/open diagram`, in builds with the cargo feature `diagrams`.
- `/usage` and `azazel usage [--json]`: what Claude and ChatGPT subscriptions have left; the status line shows
  a window from 80 %.
- `/stats [days]`.
- `[update] auto = true` downloads a new release in the background and installs it when the UI exits.
- Inside tmux, notifications and progress are passed through and `/copy` goes through `tmux load-buffer -w`.
- `[voice]` settings: `stt`, `tts`, `voice`, `language`, `record_command`, `stt_command`, `play_command`,
  `auto_send`, `max_secs`. Speech uses the `audio/transcriptions` and `audio/speech` endpoints of any
  configured provider, or local programs; `azazel doctor` reports what is set up and what is missing.
- Background sessions: `azazel bg <prompt>` runs a prompt in a session that goes on after the terminal is
  closed and prints its id; `azazel ps` lists them, `azazel logs <id> [-f]` shows what one did, `azazel attach
  <id>` opens it in the full UI (`--plain` as lines you answer), `azazel attach --take <id>` brings it back
  into this terminal, and `azazel kill <id>` stops it. `/bg <prompt>` starts one from the UI on a copy of the
  open session. Approvals and questions raised while nobody is attached wait, with a desktop notification.
- `azazel --ssh <host> [--remote-dir DIR] [prompt]` works on another machine: azazel runs there and the UI
  (or with `-p` the reply) is shown here. `--detach` runs the prompt in a background session there,
  `--attach <id>` opens one, and `azazel --ssh <host> ps|logs|kill` manage them.
- A session a background session has open is locked: opening it elsewhere says where it runs, and `/resume`
  marks it.
- RPC: `attach` and `stop` for background sessions, `azazel rpc --attach <id>` to reach one from any
  program, `get_session`, `set_label`, `list_commands`, `list_files`, `set_leaf` with `before`, images with
  `steer`, and the session's reports (`cost`, `session`, `tools`, ...) through `run_command`. `get_state` also
  reports the session file, the git branch, coordinator mode, the goal, the task list, the roles and the
  request count.

### Changed

- `-r` is now `--session` and also takes a path to a session file; `--resume` still works.
- A used-up Anthropic or ChatGPT subscription window is reported as a usage limit with its reset time, not as
  an authentication failure.
- `/login` and `/logout` take an optional account label; `azazel auth status` lists each provider's accounts.
- MCP servers a project defines wait for your approval, once per version of their definition. Projects you
  already trust will ask once.
- `--no-context-files` also leaves out rule files.
- `Alt+Enter` messages are held by the UI and sent as real prompts (files attached, checkpoint, hooks).
- `/reload` also re-reads skills, commands, agent definitions, rule files, hooks, key bindings and the theme.
- `Ctrl+Y` pastes from the kill ring; redo is `Ctrl+Shift+Z`.
- `/cost` also lists what side questions, commit drafts and the advisor cost.
- `/tools` marks tools withheld in coordinator mode.
- A refusal for "extra usage" names the full window and when it resets.
- RPC `get_state` also reports `name` and `tier`; RPC `set_model` is recorded in the session; RPC errors for a
  wrong member name its kind, for example "`chain` must be a list".
- A reopened session comes back on the model and thinking level it last used (`[session] restore_model`);
  `--model` and `--thinking` win.
- Naming, pinning or labelling a session no longer counts as using it.
- `Shift+Enter` adds a line in text prompts such as the commit message and feedback inputs.
- `tui.show_thinking` and `tui.expand_tools` take effect at startup.
- A skill's `allowed-tools` now takes effect: it limits the sub-agent of a `context: fork` skill, and for other
  skills allows the listed calls without a prompt until the run ends.

- The terminal UI reaches its session through one interface, so it runs the same on a session in its own
  process, on a background session and over SSH.
- RPC `get_state` reports `busy` from the moment a prompt is accepted, not only once the lead has picked
  it up.
- The release binary gains `interprocess` and, on Windows, `winsafe` (feature `detach`, on by default).

### Fixed

- On Windows, a multi-line paste no longer sends the prompt at its first line break.
- `/retry` no longer sends an image that an `@mention` attached twice.
- In coordinator mode, a side question, hand-off or advisor review is sent with the tools the lead is offered,
  so it reuses the cached prompt.
- An MCP server that fails the moment it is started (a missing program) is reported as failed instead of
  staying `connecting`.
- The approval prompt for a destructive command starts on "Deny", so a stray Enter cannot approve it.

## [0.2.0] - 2026-11-12

### Added

- A restyled terminal UI: the input and status line sit at the bottom between rules, tool calls are framed
  cards, your messages have a background band and diffs have line numbers and coloured rows.
- About 80 built-in providers that speak a standard chat API, new wire formats (native Ollama, OpenRouter,
  Azure resources, Gemini CLI) and `~/.azazel/models.yml` for your own providers and models.
- A model role for the lead and for each built-in agent, set in `/settings` or under `[roles]`.

### Fixed

- Claude subscription requests were refused when a tool name started with `mcp_`; the MCP resource tool is
  now `list_mcp_resources`, and that refusal is no longer retried as a rate limit.
- A cold browser gets 30 seconds to start.

## [0.1.0] - 2026-11-11

### Added

- First release: a lead agent with a team of specialists, the model layer with fallbacks, permission modes
  and checkpoints, goals with a checker, hooks and Luau extensions, MCP, memory and search, web and
  browser tools, screen capture and playtesting, media generation and sprite sheets, language servers,
  subscription sign-in, packages, built-in skills, RPC mode, installers and `azazel update`.

[Unreleased]: https://github.com/sinnafuls/azazel-cli/compare/v0.11.0...HEAD
[0.11.0]: https://github.com/sinnafuls/azazel-cli/compare/v0.10.7...v0.11.0
[0.10.7]: https://github.com/sinnafuls/azazel-cli/compare/v0.10.6...v0.10.7
[0.10.6]: https://github.com/sinnafuls/azazel-cli/compare/v0.10.5...v0.10.6
[0.10.5]: https://github.com/sinnafuls/azazel-cli/compare/v0.10.4...v0.10.5
[0.10.4]: https://github.com/sinnafuls/azazel-cli/compare/v0.10.3...v0.10.4
[0.10.3]: https://github.com/sinnafuls/azazel-cli/compare/v0.10.2...v0.10.3
[0.10.2]: https://github.com/sinnafuls/azazel-cli/compare/v0.10.1...v0.10.2
[0.10.1]: https://github.com/sinnafuls/azazel-cli/compare/v0.10.0...v0.10.1
[0.10.0]: https://github.com/sinnafuls/azazel-cli/compare/v0.9.1...v0.10.0
[0.9.1]: https://github.com/sinnafuls/azazel-cli/compare/v0.9.0...v0.9.1
[0.9.0]: https://github.com/sinnafuls/azazel-cli/compare/v0.8.0...v0.9.0
[0.8.0]: https://github.com/sinnafuls/azazel-cli/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/sinnafuls/azazel-cli/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/sinnafuls/azazel-cli/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/sinnafuls/azazel-cli/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/sinnafuls/azazel-cli/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/sinnafuls/azazel-cli/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/sinnafuls/azazel-cli/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/sinnafuls/azazel-cli/releases/tag/v0.1.0
