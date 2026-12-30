# Migrating from another harness

`azazel migrate` moves your setup from pi, omp (oh-my-pi), jcode, Claude Code, Codex CLI, Hermes, OpenCode, Gemini CLI, Qwen Code, Kimi CLI, Mistral Vibe, DeepSeek TUI (CodeWhale), Continue, Crush, Goose, Cline, Roo Code, Kilo Code, Aider, OpenClaw, Antigravity CLI, GitHub Copilot CLI or Cloudroom into azazel: providers,
models and roles, API keys, skills, custom commands, agent definitions, MCP servers, rule files, settings,
conversations and memories.

The other program's files are only read. Nothing azazel already has is replaced unless you ask for it, and a
report says what became of every single thing. Start with `--dry-run`.

```sh
azazel migrate --dry-run             # what would be brought over; writes nothing
azazel migrate                       # everything, from every harness that is installed
azazel migrate --from omp --only models,keys,chats
azazel migrate --from claude --project ~/code/site
azazel migrate --overwrite           # replace what is already there
```

In the terminal UI, `/migrate` does the same in a popup. It lists the harnesses it found with what each holds
(`omp: 21 models and roles, 13 keys and sign-ins, 239 chats, ...`), lets you untick sources and kinds, and shows
the plan of a dry run (`ctrl+o` reads all of it). When you confirm, it brings the data over and opens the report
full screen. `/migrate` never replaces what is there; for that, run `azazel migrate --overwrite`.

| Flag | Meaning |
|---|---|
| `--from <SOURCE>` | `pi`, `omp`, `jcode`, `claude`, `codex`, `hermes`, `opencode`, `kilo` (or `kilo-code`), `gemini`, `qwen`, `kimi`, `vibe`, `deepseek` (or `codewhale`), `continue`, `crush`, `goose`, `cline`, `roo` (or `roo-code`), `editors`, `aider`, `openclaw`, `antigravity`, `copilot` (or `copilot-cli`), `cloudroom` or `all` (the default); several separated by commas |
| `--only <KINDS>` | Only these kinds, separated by commas: `models`, `keys`, `skills`, `commands`, `agents`, `mcp`, `rules`, `settings`, `chats`, `memory`. Default: all of them |
| `--dry-run` | Print the report of what would be done and write nothing. Configuration changes are checked against a copy of your files, so the report is what a real run would say. Conversations are listed, not read |
| `--overwrite` | Replace what is already there (a role, a setting, a provider, a key, a file, an MCP server) instead of leaving it. A stored sign-in is never replaced by a key, and an imported conversation is never imported twice |
| `--fix-chats` | Repair conversations imported by an earlier version; takes no other flag (see [Conversations](#conversations)) |
| `--project <DIR>` | A project whose own files (`.pi/`, `.omp/`, `.jcode/`, `.claude/`, `.codex/`, `.gemini/`, `.qwen/`, `.kimi/`, `.vibe/`, `.codewhale/`, `.kilo/`, `.kilocode/`, `.copilot/`, `.github/`, `.agents/`, `.agent/`, Aider's files) are read and whose `.azazel/` they go to; may be given several times. Default: the project you are in |
| `--all-projects` | The own files of every project the sources know of, instead of naming them; not with `--project` |

The exit code is 1 when something failed, and when a source named with `--from` is not installed.

## Several projects

Chats and memories of every project always come over, except [Aider's](#aider). A project's own files are written into its
`.azazel/` directory, so only the project you are in gets them unless you say otherwise. The report, a dry
run's too, ends by naming the other projects that have something, with what each has. Include them with
`--project <DIR>` once for each (then list the one you are in too, if you want it), or with `--all-projects`.

```sh
azazel migrate --all-projects --dry-run
azazel migrate --project ~/code/site --project ~/code/shop
```

The projects known are the directories conversations were held in and those Claude Code, Codex and Gemini CLI list and those of Qwen Code's chats,
each taken to its project root. One that no longer exists, your home directory, a drive root and anything
in the temporary directory are left out; the disk is not searched. Name such a directory with `--project` to
take it anyway. In `/migrate` a third list appears when other projects have something, with only the current
project ticked. A project's MCP servers wait for your approval as before, and bringing files into a project
does not trust it. When writing into one project fails, the report says so and the others are still done.

## Let the agent do it

```sh
azazel convert
```

This opens the terminal UI on a new session in azazel's own scratch directory (`~/.azazel/convert`), not in your
project, with the built-in [`convert` skill](skills-and-commands.md#built-in-skills) started (the built-in one, also when you
have a skill of the same name). The agent runs
`azazel migrate` for you: it shows what a dry run found, asks what to bring over, and only then copies it. It
then goes through what was left out (hooks, settings with no exact equivalent, commands in forms azazel does not
support) and looks for harnesses `azazel migrate` does not know, proposing each change before making it. It does
not read credential files, copy subscription sign-ins or change the other program's files. It uses your model;
with none set up, the settings open first and the convert starts once a model can be used. It needs a terminal.
In a session you already have open, `/skill:convert` does the same.

## The first-time question

On a new azazel home, the terminal UI asks once, when it has a usable model and finds another harness:
`Found Claude Code (...) and Codex CLI (...). Bring it over?` You can let the agent do it (as above, in this
session), open the `/migrate` popup, or choose not now. It is not asked again, whatever you answer. It is never
asked of a home that has conversations or an import behind it, when you give a prompt on the command line, or in
a session attached from elsewhere.

## Where each harness is looked for

| Source | Directory | Changed by |
|---|---|---|
| pi | `~/.pi/agent` | `PI_CODING_AGENT_DIR` (when the directory it names is not omp's), `PI_CODING_AGENT_SESSION_DIR` for the sessions |
| omp | `~/.omp/agent` | `PI_CODING_AGENT_DIR` (when the directory holds `config.yml` or `agent.db`), `PI_CONFIG_DIR` (the name of `.omp`), `OMP_PROFILE` or `PI_PROFILE` (`~/.omp/profiles/<name>/agent`) |
| jcode | `~/.jcode`, and its key files in the application config directory (`%APPDATA%\jcode`, `~/Library/Application Support/jcode`, `~/.config/jcode`) | `JCODE_HOME` (keys then in `$JCODE_HOME/config/jcode`) |
| Claude Code | `~/.claude` and `~/.claude.json` | `CLAUDE_CONFIG_DIR` (the state file is then `.claude.json` inside it) |
| Codex CLI | `~/.codex` | `CODEX_HOME` |
| Hermes | `%LOCALAPPDATA%\hermes` on Windows, `~/.hermes` on macOS and Linux | `HERMES_HOME`, `HERMES_DATA_DIR_SUFFIX`; a profile picked with `hermes profile use` (`profiles/<name>`) |
| OpenCode | `~/.config/opencode` and `~/.local/share/opencode`, on Windows too | `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `OPENCODE_CONFIG_DIR`, `OPENCODE_CONFIG`, `OPENCODE_DB` |
| Kilo Code | `~/.config/kilo` and `~/.local/share/kilo`, on Windows too, with `~/.kilo` and `~/.kilocode` | `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `KILO_CONFIG_DIR` (a directory read besides these), `KILO_CONFIG`, `KILO_DB` |
| Gemini CLI | `~/.gemini` | `GEMINI_CLI_HOME` (the directory `.gemini` is in) |
| Qwen Code | `~/.qwen` | `QWEN_HOME`; `QWEN_RUNTIME_DIR` or `advanced.runtimeOutputDir` for chats and memories |
| Kimi CLI | `~/.kimi`, and the skills in `~/.config/agents/skills` | `KIMI_SHARE_DIR` |
| Mistral Vibe | `~/.vibe` | `VIBE_HOME` |
| DeepSeek TUI (CodeWhale) | `~/.codewhale`, and the older `~/.deepseek` | `CODEWHALE_HOME` (then `~/.deepseek` is not read), `CODEWHALE_CONFIG_PATH` |
| Continue | `~/.continue` | `CONTINUE_GLOBAL_DIR` |
| Crush | `~/.config/crush`, its data in `~/.local/share/crush` (`%LOCALAPPDATA%\crush` on Windows) | `CRUSH_GLOBAL_CONFIG`, `CRUSH_GLOBAL_DATA`, `XDG_CONFIG_HOME`, `XDG_DATA_HOME` |
| Goose | `~/.config/goose`, its data in `~/.local/share/goose` (`%APPDATA%\Block\goose` on Windows) | `GOOSE_PATH_ROOT`, `XDG_CONFIG_HOME`, `XDG_DATA_HOME` |
| Cline | `~/.cline`, its data in `~/.cline/data`, `Documents/Cline`, and the storage of the extension in VS Code, VS Code Insiders, Cursor, VSCodium and Windsurf | `CLINE_DIR`, `CLINE_DATA_DIR`, `CLINE_DB_DATA_DIR`, `CLINE_SESSION_DATA_DIR`, `CLINE_PROVIDER_SETTINGS_PATH`, `CLINE_MCP_SETTINGS_PATH` |
| Roo Code | `~/.roo`, and the storage of the extension in VS Code, VS Code Insiders, Cursor, VSCodium and Windsurf | `roo-cline.customStoragePath` in the editor's settings |
| Cursor, VS Code, Windsurf and Claude Desktop (`editors`) | The files [`azazel mcp import`](mcp.md#importing-from-other-clients) reads | |
| Aider | `~/.aider`, `.aider.conf.yml` in the home directory and in a project, a project's `.aider.chat.history.md` | `chat-history-file` in `.aider.conf.yml` (the history) |
| OpenClaw | `~/.openclaw`, else `~/.clawdbot`; its workspace, `workspace` below it | `OPENCLAW_STATE_DIR`, `OPENCLAW_CONFIG_PATH` (the config file), `OPENCLAW_WORKSPACE_DIR`, `agents.defaults.workspace` |
| Antigravity CLI | `~/.gemini/antigravity-cli` and `~/.gemini/config`; `~/.gemini` alone is Gemini CLI's | |
| GitHub Copilot CLI | `~/.copilot`, a project's `.copilot/` and `.github/` | `COPILOT_HOME` |
| Cloudroom | `~/.cloudroom/skills`, and `skills/` of its data directory `~/.gui-cloudroom` | `ROOM_DATA_DIR` or `BB_DATA_DIR` (the data directory) |

A harness that is not installed is left out without a word; when none is found the command says where it
looked.

## What is brought over

Hermes, OpenCode, Continue, Crush, Goose, Cline, Roo Code, Kilo Code, Aider, OpenClaw, Antigravity CLI, GitHub Copilot CLI and Cloudroom are described [below](#hermes); the table covers the others.

| Kind | From | To |
|---|---|---|
| `models` | pi `models.json` and `settings.json` (`defaultProvider`, `defaultModel`, `defaultThinkingLevel`); omp `models.yml` and `config.yml` (`modelRoles`, `retry.fallbackChains`); jcode `config.toml` (`[provider]`, `[providers.<name>]`); Claude Code `settings.json` (`model`); Codex `config.toml` (`model`, `model_provider`, `model_reasoning_effort`, `[model_providers.<id>]`); Gemini CLI `settings.json` (`model.name`, with `security.auth.selectedType`); Qwen Code `settings.json` (`model`, `modelProviders`, `providerProtocol`) | Providers with their models in `~/.azazel/models.yml`; roles in `[roles]` of `~/.azazel/config.toml` |
| `keys` | pi `auth.json`; omp `agent.db`, `.env` and the keys written into `models.yml`; jcode's `*.env` key files and `api_key` in `config.toml`; Claude Code `primaryApiKey` in `.claude.json`; Codex `OPENAI_API_KEY` in `auth.json`; Gemini CLI `~/.gemini/.env`, else `GEMINI_API_KEY` and `GOOGLE_API_KEY` of `~/.env`; Qwen Code `apiKey` and `envKey` of a provider, `security.auth.apiKey`, `env` of `settings.json` and `~/.qwen/.env` | `~/.azazel/auth.json` |
| `skills` | `skills/<name>/` of pi, omp, jcode and Codex, and of the project's `.pi`, `.omp`, `.jcode`, `.codex`; Gemini CLI `skills/<name>/` of `~/.gemini` and `.gemini`; Qwen Code the same of `.qwen` | `~/.azazel/skills/`, `<project>/.azazel/skills/`, each directory whole |
| `commands` | pi `prompts/*.md`; omp `commands/**/*.md`; Claude Code `~/.claude/commands/**/*.md`; Codex `prompts/*.md`; Gemini CLI `commands/**/*.toml` (user and `.gemini`); Qwen Code `commands/**/*.toml` and `*.md` (user and `.qwen`); and the project's `.pi/prompts`, `.omp/commands` | `~/.azazel/commands/`, `<project>/.azazel/commands/`, under the same names |
| `agents` | omp `agents/*.md` (user and `.omp/agents`); Claude Code `~/.claude/agents/*.md`; Gemini CLI `agents/*.md` (user and `.gemini`); Qwen Code `agents/*.md` (user and `.qwen`) | `~/.azazel/agents/`, `<project>/.azazel/agents/` |
| `mcp` | pi, omp and jcode `mcp.json` (user and project); Claude Code `mcpServers` and this project's servers in `.claude.json`; Codex `[mcp_servers.<name>]`; Gemini CLI `mcpServers` of `settings.json` (user and project); Qwen Code the same | `~/.azazel/mcp.json`, `<project>/.azazel/mcp.json` |
| `rules` | The files below | `~/.azazel/rules/`, `<project>/.azazel/rules/` |
| `settings` | The settings below | `~/.azazel/config.toml` |
| `chats` | pi and omp session files; jcode session snapshots with their journals; Claude Code transcripts; Codex rollouts; Gemini CLI `tmp/<project>/chats/`; Qwen Code `projects/<project>/chats/`. Of every project, not only this one | Sessions of the project each was held in (`~/.azazel/projects/<project>/sessions/`) |
| `memory` | omp's mnemopi banks; jcode `memory/global.json` and `memory/projects/*.json`; Claude Code `projects/<project>/memory/*.md`; Gemini CLI `tmp/<project>/memory/*.md`; Qwen Code `memories/` and `projects/<project>/memory/` | The [memory](memory.md) of the project each belongs to, or the memory of every project |

### Kimi CLI

| Kind | From | Not carried over |
|---|---|---|
| `models`, `keys` | `config.toml` (else `config.json`): `[providers.<name>]`, `[models.<name>]`, `default_model` | A provider of a type azazel does not speak (`vertexai`), `env`, `reasoning_key`; sign-ins (`credentials/*.json`) are listed by name |
| `settings` | `default_yolo`, which becomes `permissions.mode = "auto"` | The other settings, hooks among them |
| `mcp` | `mcp.json` | Sign-ins of servers |
| `skills` | `skills/<name>/` of `~/.kimi`, `~/.config/agents` and the project's `.kimi` | A skill written as a single `.md` file |
| `rules` | The project's `.kimi/AGENTS.md`, to `rules/kimi-agents.md` (`AGENTS.md` is read in place) | |
| `chats` | `sessions/<hash>/<id>/context.jsonl` with the files compaction rotated out of it, `wire.jsonl` for times, `subagents/`; the older `sessions/<hash>/<id>.jsonl` | Token counts, the model of a reply, turns that were undone, sessions of another machine (their directory is not one of this computer) |

Kimi's `Shell`, `ReadFile`, `WriteFile`, `StrReplaceFile`, `Glob`, `Grep`, `FetchURL`, `SearchWeb`, `Agent` and
`SetTodoList` are renamed to `shell`, `read`, `write`, `edit`, `glob`, `grep`, `web_fetch`, `web_search`, `task`
and `todo`.

### Mistral Vibe

| Kind | From | Not carried over |
|---|---|---|
| `models`, `keys` | `config.toml`: `[[providers]]`, `[[models]]`, `active_model`; `.env` | Keys in the system keyring, variables no provider names, `credential_command`; sign-ins (`oidc_tokens.json`, `mcp_oauth_tokens.json`) are only listed |
| `settings` | Automatic approval, which becomes `permissions.mode = "auto"` | The other settings, `hooks.toml` |
| `mcp` | `[[mcp_servers]]` of `config.toml` and of the project's `.vibe/config.toml` | Sign-ins of servers |
| `skills` | `skills/` of `~/.vibe` and of the project's `.vibe` | |
| `agents` | `agents/<name>.toml` with `prompts/<system_prompt_id>.md`; what tools they may use | Their other settings; prompts no agent uses; an agent whose tool limits cannot be kept is left out |
| `rules` | `~/.vibe/AGENTS.md`, to `rules/vibe-agents.md` | |
| `chats` | `logs/session/unified/<id>/` (the current layout) and `logs/session/session_*/` (the older one), with their sub-agents | Token counts and the model of a reply; all compaction summaries but the newest; sub-agents whose session Vibe has deleted |

Vibe's `bash`, `read_file`, `write_file` and `ask_user_question` are renamed to `shell`, `read`, `write` and
`ask_user`; its other tools have azazel's names.

### DeepSeek TUI (CodeWhale)

| Kind | From | Not carried over |
|---|---|---|
| `models`, `keys` | `config.toml`: `provider`, `model`, `default_text_model`, `[providers.<name>]`, `[[custom_models]]`; `secrets/secrets.json` | Keys in the system keyring; a custom provider without a `base_url` or with a `wire` azazel does not speak; sign-ins are only listed |
| `settings` | `approval_policy`: `auto`, `bypass` and `full-access` become `permissions.mode = "auto"`; `never` runs nothing that needs approval and is left out | `sandbox_mode`, hooks and the other settings; a project's `.codewhale/config.toml` |
| `mcp` | `mcp.json` (`servers` or `mcpServers`), of the user and of the project | Sign-ins of servers, `always_allow_tools` |
| `skills`, `commands` | `skills/` and `commands/` of `~/.codewhale` and of the project's `.codewhale` | |
| `agents` | `agents/*.md` and `agents/*.toml`, with their instructions; a profile that only reads or has no shell stays so | A profile's persona; one with a posture azazel does not know is left out |
| `rules` | `AGENTS.md` and `instructions.md` of the home directory, the project's `.codewhale/instructions.md` | |
| `memory` | `memory.md`, a memory for each bullet | |
| `chats` | `sessions/<id>.json` of both directories, each id once | The journal of other branches, times of single messages, token counts, unfinished checkpoints |

`exec_shell`, `read_file`, `write_file`, `edit_file`, `apply_patch`, `file_search`, `grep_files`, `fetch_url`, `agent`
and the todo tools are renamed to azazel's `shell`, `read`, `write`, `edit`, `patch`, `glob`, `grep`,
`web_fetch`, `task` and `todo`.

### Models and roles

- A provider the source defines goes to `models.yml` with its address, wire format, headers and models
  (name, context window, output limit, vision, reasoning, thinking levels, prices). Its key is not written
  there: it is a key (below). A key that is the name of an environment variable becomes `api_key_env`, and
  one that is a command (`!pass show x` in pi and omp) becomes `api_key_command`.
- An azazel provider speaks one wire format. When the models of one pi or omp provider speak two (some
  `openai-completions`, some `openai-responses`), the ones that differ become a provider of their own,
  `<id>-responses`, `<id>-chat`, `<id>-anthropic` or `<id>-google`, with the same address and key, and the
  roles that name those models follow them.
- Names are translated: `lm-studio` is `lmstudio`, `llama.cpp` is `llamacpp`, jcode's `claude` is
  `anthropic`, `gemini` is `google`, `copilot` is `github-copilot`. `openai-completions` is `openai-chat`,
  `google-generative-ai` is `google-generative`. A provider whose wire format azazel does not speak is left
  out and named in the report.
- A role is its model with its thinking level (`provider/model:high`), followed by its fallbacks (omp
  `retry.fallbackChains.<role>`). A model of a provider azazel does not know is left out of the chain and
  named; a role with nothing left is not written. omp's `advisor` role also becomes `[advisor] model`, and
  its `cycleOrder` becomes `tui.favourites` (`@default`, `@slow`, ...). pi's `enabledModels` become
  `tui.favourites`.
- Codex's model is taken from the ChatGPT subscription (`openai-codex/<model>`) when Codex is signed in with
  ChatGPT, and from the API (`openai/<model>`) when it has an API key. jcode's `openai` is read the same way.
- A model alias of Claude Code (`opus`, `sonnet`) names no model azazel could ask for and is reported.

### Keys and sign-ins

API keys are copied into `auth.json`. The first key of a provider becomes its default account; a further key
of the same provider from the same source becomes an account beside it (`openrouter#omp-2`; see
[several accounts](models-and-logins.md#several-accounts)). A key that is already stored is skipped, and a
key of a provider azazel does not have is left out.

A key is also left out when the source signs in to the same provider: the source used the subscription, and
a stored key would become the account azazel asks with and be billed for what the subscription covered. The
report names the key and the command that stores it anyway (`azazel login <provider> --key`).

**Sign-ins are never copied.** A copied refresh token ends the login of the program it was taken from the
first time either side refreshes it. Every sign-in found (a Claude or ChatGPT subscription, Copilot, ...) is
listed with the command to run, its e-mail address cut to its first letter:

```text
sign in       anthropic (d***@example.com): sign-ins are not copied; run `azazel login anthropic`
```

No key is ever printed, in the report or anywhere else. Credentials omp marked as removed or failed are not
read. Claude Code's subscription is recognised by its `.credentials.json`; on macOS it keeps that login in the
system's keychain, where it is not looked for. An account named in `.claude.json` beside an API key is the
Console account the key came from, not a sign-in.

### Skills, commands and agents

- A skill is copied as it is, with the files beside its `SKILL.md`. One azazel would refuse to load (a name
  that is not lower-case words joined by hyphens, no description) is copied and named with the reason.
- A command keeps `description`, `argument-hint` and `model` of its frontmatter; other keys
  (`allowed-tools`, `side`, ...) are dropped and named. In its body `$@` becomes `$ARGUMENTS`, Claude Code's
  `$ARGUMENTS[0]` becomes `$1`, and Codex's `$$` becomes `$`. Forms azazel has nothing for stay as written
  and are named: argument slices (`${@:2}`, `$@[2:1]`) and Codex's named arguments (`$FILES`).
- An agent definition keeps `name`, `description`, `tools`, `disallowed-tools`, `model`, `thinking`,
  `permission-mode` (`plan`), `max-turns`, `skills`, `spawns`, `isolation` and an `output-schema` written as a
  mapping. Claude Code's tool names and model aliases are translated (`Bash` is `shell`, `opus` is `@slow`),
  omp's `bash` is `shell`, `thinkingLevel` and `effort` become `thinking`. Every other key (`color`,
  `hooks`, `mcpServers`, `blocking`, ...) is dropped and named. A definition azazel could not load after
  that is left out with the reason.
- A skill, agent or command with the name of one built into azazel (a built-in skill such as
  `code-review`, an agent such as `scout` or `reviewer`, a slash command such as `/model`) is left out and
  reported as `skipped`, `built-in, azazel has its own`. A skill or agent is known by the `name` its
  frontmatter gives, else by its file.
- What azazel reads where it is stays there and is reported as `in place`: `~/.claude/skills`,
  `~/.agents/skills`, a project's `.agents/skills`, and a project's `.claude/skills`, `.claude/commands`, `.claude/agents`,
  `.claude/rules` and `.mcp.json` (see [skills and commands](skills-and-commands.md), [team](team.md),
  [rules](rules.md) and [MCP](mcp.md)).

### MCP servers

Entries are converted as [`azazel mcp import`](mcp.md#importing-from-other-clients) converts them:
`${env:NAME}` becomes `${NAME}`, a disabled server stays disabled. Timeouts are carried over in seconds
(omp writes milliseconds). Codex's `bearer_token_env_var` becomes an `Authorization: Bearer ${NAME}` header,
`env_http_headers` become headers filled from the variables, `env_vars` are passed on, and `enabled_tools`
and `disabled_tools` become `includeTools` and `excludeTools`. OAuth settings of a server are not carried
over: sign in with `azazel mcp login <name>`. A project's servers go to `<project>/.azazel/mcp.json`, where
they wait for your approval like any project server.

### Rule and context files

| File | Becomes |
|---|---|
| `~/.claude/CLAUDE.md` | `~/.azazel/rules/claude.md`, a rule that always applies |
| `~/.claude/rules/**/*.md` | `~/.azazel/rules/claude/` (their `paths:` is read as it is) |
| `<project>/CLAUDE.md` beside an `AGENTS.md` (which is the one azazel reads), `<project>/.claude/CLAUDE.md`, `<project>/CLAUDE.local.md` | `<project>/.azazel/rules/claude.md`, `claude-project.md`, `claude-local.md` |
| omp `RULES.md` and `AGENTS.md` of the user and of `<project>/.omp` | `rules/omp-rules.md`, `rules/omp-agents.md` |
| omp `rules/*.md` and `*.mdc` | `rules/omp/`; `condition` (or `ttsr_trigger`) becomes `trigger`; `description`, `globs`, `paths`, `alwaysApply`, `always` and `agents` are kept as they are; other keys are dropped and named |
| pi `~/.pi/agent/AGENTS.md` | `~/.azazel/rules/pi-agents.md` |
| jcode `~/AGENTS.md`, `~/.jcode/prompt-overlay.md`, `<project>/.jcode/prompt-overlay.md` | `rules/jcode-agents.md`, `rules/jcode-prompt-overlay.md` |
| Codex `~/.codex/AGENTS.md` | `~/.azazel/rules/codex-agents.md` |
| Gemini CLI `~/.gemini/GEMINI.md`, or the files `context.fileName` names | `~/.azazel/rules/gemini-gemini.md` (a project's `GEMINI.md` and `AGENTS.md` are read where they are) |
| Qwen Code `~/.qwen/QWEN.md` and `AGENTS.md`, and `.qwen/rules/` | `~/.azazel/rules/qwen-*.md`, `rules/qwen/`; a project's `QWEN.md` becomes `.azazel/rules/qwen-qwen.md` (its `AGENTS.md` is read where it is) |

A context file gets a frontmatter that makes it a rule that always applies. Files it includes with a line
that is only `@path` are written into it, because the copy no longer sits beside them; includes that cannot
be followed are counted in the report. A project's `AGENTS.md`, and its `CLAUDE.md` when there is no
`AGENTS.md`, are read where they are and stay there.

### Settings

| Source | Setting | Becomes |
|---|---|---|
| pi, omp | `compaction.enabled`, `reserveTokens`, `keepRecentTokens` | `[compaction] enabled`, `reserve_tokens`, `keep_recent_tokens` |
| pi, omp | `steeringMode` (`one-at-a-time`, `all`) | `tui.queue_mode` (`one`, `all`) |
| pi, omp | `hideThinkingBlock: false` | `tui.show_thinking = true` |
| pi, omp | `shellPath` | `tools.shell` |
| pi | `theme`, `retry.maxRetries` | `tui.theme` (when azazel has a theme of that name), `retry.max_attempts` |
| omp | `symbolPreset` | `tui.glyphs` |
| omp | `theme.dark` | `tui.theme`, when azazel has a theme of that name |
| omp | `statusLine.preset` (`default`, `minimal`, `full`), `statusLine.separator`, `statusLine.sessionAccent` | `statusline.preset`, `statusline.separator` (`powerline`, `bar`, `space`), `tui.session_accent` |
| omp | `tools.approvalMode` | `permissions.mode`: `yolo` is `auto`; `always-ask`, `always-ask-cached` and `write` are `manual`; other values are reported and not written |
| omp | `task.maxConcurrency` | `team.max_parallel` |
| jcode | `[display] theme`, `[features] memory` | `tui.theme`, `memory.enabled` |
| Claude Code | `permissions.allow`, `ask`, `deny` | `[permissions] allow`, `ask`, `deny`, added to the rules that are there |
| Claude Code | `permissions.defaultMode`, `additionalDirectories` | `permissions.mode`, `permissions.additional_dirs` |
| Claude Code | `cleanupPeriodDays`, `statusLine.command`, `apiKeyHelper` | `session.retention_days`, `statusline.command`, `[providers.anthropic] api_key_command` |
| Claude Code | `theme` in `.claude.json` | `tui.theme`, when azazel has a theme of that name |
| Gemini CLI | `general.defaultApprovalMode`, `ui.theme` | `permissions.mode` (`default` is `manual`, `auto_edit` is `accept-edits`, `plan` is `plan`), `tui.theme` when azazel has a theme of that name |
| Qwen Code | `tools.approvalMode`, `ui.theme` | `permissions.mode` (`default` is `manual`, `auto-edit` is `accept-edits`, `plan` is `plan`, `auto` and `yolo` are `auto`), `tui.theme` when azazel has a theme of that name |
| Codex | `approval_policy` with `sandbox_mode` | `permissions.mode`: a read-only sandbox is `plan`, `never` is `auto`, the others are `manual` |

- Claude Code's permission rules are rewritten: `Bash(npm test:*)` is `shell(npm test:*)`, `Read(./.env)`
  is `read(.env)`, `Edit(src/**)` is `edit(src/**)` and `write(src/**)` (a rule for editing covers writing
  a file there), `WebFetch(domain:x)` is `web_fetch(domain:x)`, and `mcp__server` is `mcp__server__*`. A
  rule for a tool azazel does not have is named and left out.
- Modes that ask nothing (`yolo`, `bypassPermissions`, Codex's `never` with `danger-full-access`) become
  `auto`, never `bypass`: `auto` still asks before a
  [destructive command](permissions.md#destructive-commands). The report says so, and how to lift that.
- Every value is written through azazel's own configuration check: one azazel would refuse is reported as
  failed and the file stays as it was. A value that is azazel's default anyway is not written.
- Settings without an equivalent are named in the report: hooks (their commands read the other harness's
  tool names and inputs), key bindings, extensions, omp's disabled providers, Codex's profiles and sandbox
  details, and whatever else the source's file holds that azazel has no key for. A project's own
  `.claude/settings.json` and `.codex/config.toml` are not converted.

### Conversations

Every conversation of every project becomes a session of the project it was held in, so `/resume` and
`azazel sessions list` in that project show it. It is named `imported from <source>: <title>`, keeps the
times of the original (it sorts by when it was last used there), and the original stays where it is.

- The branch the conversation was left on is imported, message by message: your prompts with their images,
  replies with their thinking, tool calls and results, the model and token counts of each reply.
  Compactions are kept as compactions, so a resumed session starts from the summary as the original did.
  Messages on branches that were left are counted in the report and not imported.
- Thinking is kept as text. The signature that lets a provider take its own thinking back is kept for
  Anthropic's and dropped for the others.
- Tool calls are renamed to the azazel tool that does the same, so that a resumed session calls azazel's
  tools: pi's and omp's `bash` is `shell`, `ls` is `read`, `find` is `glob`; Claude Code's `Bash` is `shell`,
  `Read`, `Write`, `Edit`, `MultiEdit`, `Glob` and `Grep` are `read`, `write`, `edit`, `edit`, `glob` and
  `grep`, `WebFetch` and `WebSearch` are `web_fetch` and `web_search`, `Task` is `task`, `TodoWrite` is
  `todo`; Codex's `exec_command` and `local_shell` are `shell`, `apply_patch` is `patch`, `update_plan` is
  `todo`; jcode's `bash` is `shell`, `webfetch` is `web_fetch`; Gemini CLI's `run_shell_command` is `shell`,
  `read_file` is `read`, `replace` is `edit`, `grep_search` is `grep`, `write_todos` is `todo`,
  `google_web_search` is `web_search`; Qwen Code's `edit`, `todo_write` and `agent` are `edit`, `todo` and `task`. A name azazel has nothing for (an MCP
  tool, a tool of the harness's own) is kept. Inputs stay as they were, and each call keeps its id and its
  result. A call without a recorded result gets one that says so; a result without a call is left out;
  both are counted in the report.
- Conversations imported before tool calls were renamed are fixed with `azazel migrate --fix-chats`: it
  renames the calls in every imported session (and its sub-agents' transcripts) of every project, keeps
  each file it changes beside it as `<file>.jsonl.bak`, and leaves azazel's own sessions alone. Running it
  again changes nothing.
- Sub-agents' conversations (omp's `<session>/<Agent>.jsonl`, Claude Code's `subagents/agent-*.jsonl`)
  become the session's agent transcripts; a sub-agent's own sub-agent is named after both (`Scout.Helper`).
- A command you ran with `!` in pi or omp becomes the note azazel writes for its own `!` commands. What a
  harness wrote into the conversation for itself (reminders, context it injected, the record of a slash
  command) is kept beside the conversation or left out, never shown as something you said.
- Images omp moved out of its session files are read back from its blob store.
- A session records where it came from. Running the migration again skips every conversation that is
  already there, so a later run brings only what is new.
- A conversation whose directory the source does not record is left out and named, and so is a pi or omp
  session file that does not begin with a session header.
- Sessions keep the times of the conversations they were, so `session.retention_days` applies to them as
  to any session: when it is set, the report says how many of the imported conversations are older than
  that and would be deleted when azazel next starts.
- The first listing of a project's sessions reads every one of them; the migration does that once at the
  end, so `/resume` opens at once afterwards.

### Memory

- omp: what was retained on purpose in the mnemopi banks, each for the project it was learned in. The
  transcript episodes the banks also hold are not memories in azazel's sense and are counted in the report;
  the conversations they were cut from are imported as chats. Other memory backends of omp are not read.
- jcode: the entries of `memory/global.json` and `memory/projects/*.json` that are in force. jcode names a
  project's file by a hash of its path; when that matches no directory known from its sessions, the
  memories become memories of every project and the report says so.
- Claude Code: each file of a project's `memory/` directory is one memory (`type: user` a preference,
  `feedback` a convention, the others facts); a lone `MEMORY.md` is read item by item.
- Codex does not document the format of its memory files; they are not read.

Imported memories carry the tags `imported` and the source's name. One whose text is already remembered is
skipped.

## Hermes

| Kind | From | To, and what is left |
|---|---|---|
| `models` | `config.yaml`: `providers`, `custom_providers`, `model`, `fallback_providers`, `agent.reasoning_effort` | Providers and the `default` role with its fallbacks. Each address written under `model` or a fallback becomes a provider `hermes-custom`, `hermes-custom-2`, … Models picked for `delegation` and `auxiliary` jobs are named |
| `keys` | `.env`, `auth.json` (`credential_pool`), `api_key` in `config.yaml` | Keys of providers azazel knows or the config defines; other variables are counted |
| sign-ins | `auth.json`, `.anthropic_oauth.json` | Listed, never copied |
| `skills` | `skills/`, `skills.external_dirs`, the project's `.hermes/skills` | Skills that ship with Hermes (`.bundled_manifest`) are left out, edited ones among them |
| `rules` | `SOUL.md` (unless it is Hermes's own default), the project's `.hermes.md` or `HERMES.md` | `rules/hermes-soul.md`, `rules/hermes-project.md`; `AGENTS.md`, `CLAUDE.md` and `.cursorrules` are read where they are |
| `mcp` | `mcp_servers` | `tools.include` and `exclude` become `includeTools` and `excludeTools`; `auth`, sampling and TLS settings are named |
| `settings` | `approvals.mode`, `delegation.max_concurrent_children` | `manual` and `smart` are `manual`, `off` is `auto`; deny rules, the command allowlist, hooks, personalities, plugins and scheduled jobs are named |
| `commands`, `agents` | none: `quick_commands` run without the model and are named | |
| `chats` | `state.db` | Sessions that compaction split are one conversation, `delegate_task` children its sub-agents; a reply has its output tokens only. JSON files under `sessions/` of old versions are counted and not read |
| `memory` | `memories/MEMORY.md` (facts), `memories/USER.md` (preferences) | The memory of every project |

Hermes's `terminal` is `shell`, `process` is `job`, `read_file` and `write_file` are `read` and `write`,
`search_files` is `grep`, `patch` is `edit`, `delegate_task` is `task`, `clarify` is `ask_user`.

## OpenCode

| Kind | From | To, and what is left |
|---|---|---|
| `models` | `opencode.json` and `.jsonc`: `provider`/`providers`, `model`, `small_model` | Providers, the `default` and `smol` roles |
| `keys` | `auth.json`, the database's `credential` table, `options.apiKey` (also `{file:…}`) | `{env:NAME}` becomes the provider's `api_key_env` |
| sign-ins | `auth.json`, `credential` | Listed, never copied |
| `skills` | `skill/`, `skills/`, listed paths, the project's `.opencode/` | Addresses are named |
| `commands` | `command/`, `commands/`, `command` in the configuration | A command no longer picks an agent; ``!`shell` `` is left as written |
| `agents` | `agent/`, `agents/`, `mode/`, `modes/`, `agent` in the configuration | An agent gets no more tools than it had (`tools` or `disallowed-tools`); one whose limits azazel cannot express is left out and named, as are changes to built-in agents |
| `rules` | the global `AGENTS.md`, files in `instructions` | Patterns and addresses are named; a project's `AGENTS.md` or `CLAUDE.md` is read where it is |
| `mcp` | `mcp`, `mcp.servers` | `{env:NAME}` becomes `${NAME}`; `oauth` is named |
| `settings` | `permission` for everything (`allow`, `ask`) | `ask` for everything is `manual`; `allow` is `auto` only when no rule asks or denies; other rules, themes, keybinds, plugins, formatters and language servers are named |
| `chats` | `opencode.db` and `opencode-<channel>.db`; without a database the JSON files under `storage/` and `project/` | With sub-agents, without what a revert took back |
| `memory` | none | OpenCode keeps none |

Its `bash` is `shell`, `apply_patch` is `patch`, `list` is `read`, `todowrite` is `todo`, `subagent` is
`task`, `question` is `ask_user`, `webfetch` and `websearch` are `web_fetch` and `web_search`. A project's
own models and permissions are named and not carried over.

### Gemini CLI

- Settings files may have comments. A server's `timeout` is in milliseconds there; one that `mcp.excluded` names, or that a
  non-empty `mcp.allowed` does not, comes over disabled (in Qwen Code an empty `mcp.allowed` disables all); `trust`, its OAuth
  settings and hooks are named and not carried over, and so are extensions and policy files.
- A command's `{{args}}` becomes `$ARGUMENTS`; a command without it gets `$ARGUMENTS` after its prompt.
  `!{...}` and `@{...}` stay as written and are named: azazel runs and includes nothing for them.
- A chat is replayed as Gemini CLI would load it: rewound messages are left out. What a compaction took out
  of the model's context is imported before its summary. Token counts of a compaction are not recorded.
- Gemini CLI keeps a project's chats and memories under `~/.gemini/tmp/`. The directories of older versions
  are named by a hash of the project's path, which is recovered from the paths Gemini CLI lists and the
  project you run the migration in; the chats and memories of those that cannot be placed are left
  out and counted.
- A key kept in the system's keychain or in the encrypted `gemini-credentials.json` is not read. A Google
  sign-in is listed; its files are not opened for their tokens.

### Qwen Code

- A provider of `modelProviders` with an address of its own becomes a provider of azazel's; when its id is a
  built-in one, it is named `qwen-<id>`. An OpenAI-compatible endpoint set up only through
  `security.auth` or the `OPENAI_*` variables becomes `qwen-openai`.
- A chat is read along the branch it ended on; rewound messages are left out and counted. Its titles,
  compactions and sub-agent transcripts come along.
- The memories of a project are matched to it by the directories of its chats and the project you run the
  migration in; others are left out and counted. Team memory is not read.
- The Qwen sign-in is listed; its file is not opened.
- A provider's `customHeaders` may hold a key, so they are not copied; each is named in the report.

## Kilo Code

Kilo Code is built on OpenCode, so what [OpenCode](#opencode) brings over, and what it leaves, holds here too.
Its own files are these:

| Kind | From | To, and what is left |
|---|---|---|
| `models`, `keys`, `mcp`, `settings` | `kilo.json` and `.jsonc`, `opencode.json` and `.jsonc` of `~/.config/kilo` (`config.json` there too), `~/.kilo`, `~/.kilocode` and the project; `auth.json` | Sign-ins, the Kilo Gateway one among them, are listed (a `kilocodeToken` in the configuration is named); `mcp-auth.json` is named |
| `mcp` | `.kilo/mcp.json` and `.kilocode/mcp.json` of the project | A server the configuration also names comes from the configuration; `alwaysAllow` is named |
| `agents` | `agent/`, `agents/`, `mode/`, `modes/` of those directories, and the custom modes of `.kilocodemodes` and `~/.kilocode/cli/global/settings/custom_modes.yaml` | A mode gets only what its groups give in full: one limited to some files is taken away. `browser` and `mcp` groups and changes to built-in modes are named |
| `commands` | `command/`, `commands/`, `workflows/` | |
| `skills` | `skill/`, `skills/` of those directories | |
| `rules` | `rules/*.md` of `.kilo` and `.kilocode`, `.kilocoderules`, the global `AGENTS.md`, files in `instructions` | `rules/kilo/`, `rules/kilocoderules.md`, `rules/kilo-agents.md`. Rules of one mode (`rules-<mode>/`, `.kilocoderules-<mode>`) are named |
| `settings` | `permission` for everything, as for OpenCode | `.kilocodeignore` is named; with one in `~/.kilocode`, `permissions.mode` is not set to `auto` |
| `chats` | `kilo.db` (and the databases of development channels); without one the JSON files under `storage/` and `project/` | As for OpenCode |

`.opencode/` directories are not read: Kilo Code no longer reads them (`--from opencode` does). The tasks and
settings the older VS Code extension keeps in the editor's `globalStorage` (`kilocode.kilo-code`) are not
read; the report names the directory. With OpenCode installed too, what both read (a project's
`opencode.json`) comes over once, and the second is reported as `skipped`.

## Continue

| Kind | From | To, and what is left |
|---|---|---|
| `models` | `config.yaml` (or, without it, `config.json`) and the blocks under `models/` | Providers and the `default` role (the first model that chats). `apiBase` of an OpenAI-format model becomes the provider `continue-openai`. Other roles and `requestOptions` are named; blocks from the hub (`uses:`) are not downloaded |
| `keys` | `apiKey`, `.env` | A `${{ secrets.NAME }}` that `.env` does not hold becomes `api_key_env`; other variables are counted |
| sign-ins | `auth.json` (Continue's own service) | Named, never copied |
| `skills` | `skills/`, the project's `.continue/skills` | |
| `commands` | `prompts/`, `prompts` and `customCommands` in the configuration, the project's `.continue/prompts` and `.prompts/` | `{{{ input }}}` becomes `$ARGUMENTS`; other `{{ … }}` references stay as written and are named |
| `agents` | Markdown files in `agents/`, `assistants/`, `configs/` | The YAML files there are whole alternative configurations and are named, not imported |
| `rules` | `rules/`, `rules` and `systemMessage` in the configuration, `.continuerules` | `rules/continue/`, `rules/continuerules.md`; `regex` conditions are named. A project's `AGENTS.md` or `CLAUDE.md` is read where it is |
| `mcp` | `mcpServers` in the configuration and in `mcpServers/` | `${{ secrets.NAME }}` becomes `${NAME}` and is named |
| `settings` | none | `permissions.yaml`, `config.ts`, context providers, documentation sites and autocomplete settings are named |
| `chats` | `sessions/` | A compaction stays one; a session records neither times of messages nor its model |
| `memory` | none | Continue keeps none |

Its `read_file` and `read_file_range` are `read`, `create_new_file` is `write`, `edit_existing_file`,
`single_find_and_replace` and `multi_edit` are `edit`, `grep_search` is `grep`, `file_glob_search` and `ls` are
`glob`, `run_terminal_command` is `shell`, `search_web` is `web_search`, `fetch_url_content` is `web_fetch`; the
command line's `Read`, `Write`, `Edit`, `Bash` and their like are renamed the same way.

## Crush

| Kind | From | To, and what is left |
|---|---|---|
| `models` | `crush.json` in both directories: `providers`, `models` | Providers, the `default` role (`large`) and `smol` (`small`). Disabled providers, extra headers and bodies are named |
| `keys` | `providers.<id>.api_key` | `$NAME` becomes `api_key_env`; a key a shell command computes is named |
| sign-ins | `providers.<id>.oauth` | Listed; the tokens are never copied |
| `skills` | `skills/`, `global_skills_paths`, the project's `.crush/skills` and `.cursor/skills` | `.agents/skills` and `.claude/skills` are read where they are |
| `commands` | `commands/` (also `~/.crush/commands` and the data directory's) | A single `$NAME` becomes `$ARGUMENTS`; several become `$1`, `$2`, ... in order of appearance |
| `rules` | `CRUSH.md`, `~/.config/AGENTS.md`, `context_paths`, `global_context_paths` | `rules/crush-*.md`. A project's `AGENTS.md`, `CLAUDE.md`, `GEMINI.md` and Cursor or Copilot rules are read where they are |
| `mcp` | `mcp` | `enabled_tools` and `disabled_tools` become `includeTools` and `excludeTools`. A server whose command, arguments or address are computed by `$( … )` is left out; another computed value is left out of its server. Both are named |
| `settings` | `permissions.allowed_tools`, `options.default_mode` | `permissions.allow`; `yolo` becomes `auto`, unless blocked commands, disabled tools, a `PreToolUse` or other hook or a `crushrc` limit it, in the user's or a listed project's configuration. Everything else is named |
| `chats` | `crush.db` of every project in `projects.json` | Sub-agent sessions become the session's agents; the last compaction stays one, earlier summaries are not kept |
| `memory` | none | Crush keeps none |

`crushrc` files are shell programs: they are named and never run. Its `view` is `read`, `edit` and `multiedit`
are `edit`, `ls` and `glob` are `glob`, `bash` is `shell`, `fetch` and `web_fetch` are `web_fetch`, `todos` is
`todo` and `agent` is `task`.

## Goose

| Kind | From | To, and what is left |
|---|---|---|
| `models` | `config.yaml`, `custom_providers/` | Providers and the `default` role. `OPENAI_HOST`, `ANTHROPIC_HOST` and `OLLAMA_HOST` become the address of that provider |
| `keys` | `secrets.yaml` | Keys in the system keyring are not read |
| sign-ins | The token files under the configuration directory | Listed, never copied |
| `skills` | `skills/`, `~/.config/agents/skills`, the project's `.goose/skills` | `.agents/skills` and `.claude/skills` are read where they are |
| `agents` | `agents/`, `.agents/agents`, `.goose/agents` | `.claude/agents` comes with `--from claude` |
| `commands` | `recipes/`, the project's `.goose/recipes` and `.agents/recipes` | A recipe that is only instructions, a prompt and parameters; one that sets extensions, a model, a schema, retries or sub-recipes is named |
| `rules` | `.goosehints`, the configuration directory's and `.agents`' `AGENTS.md` | `rules/goose-*.md`. A project's `AGENTS.md` is read where it is |
| `memory` | `memory/` of the configuration directory, the project's `.goose/memory` | One memory an entry, its category first |
| `mcp` | `extensions` of type `stdio`, `streamable_http` and `sse` | Goose's own extensions are its tools and are left out; `env_keys` become `${NAME}`, `available_tools` becomes `includeTools` |
| `settings` | `GOOSE_MODE` | `auto` becomes `auto`; other modes and `permission.yaml` are named |
| `chats` | `sessions/sessions.db`, or the `.jsonl` files from before it | A compaction stays one; hidden sessions are left out, runs of scheduled recipes are counted; a sub-agent becomes its session's agent |

Its `developer` extension's `shell`, `write` and `edit` keep their names, `tree` is `glob`, `delegate` is
`task` and `todo_write` is `todo`.

## Cline

| Kind | From | To, and what is left |
|---|---|---|
| `models` | `settings/providers.json` of the data directory, and the act and plan mode of `globalState.json` | Providers, the `default` role (`plan` for another plan model). Other provider settings and providers azazel does not have are named |
| `keys` | `providers.json`, `secrets.json` | Other secrets are named |
| sign-ins | Cline accounts and OAuth sign-ins | Listed, never copied |
| `skills` | `~/.cline/skills`, the project's `.cline/skills` and `.clinerules/skills` | `.agents/skills` and `.claude/skills` are read where they are |
| `agents` | `agents/*.yml` of `~/.cline` and `.cline` | A tool azazel does not have is dropped; an agent with no other is left out |
| `commands` | `Documents/Cline/Workflows`, `.clinerules/workflows`, `.cline/workflows` | Commands of the same names |
| `rules` | `Documents/Cline/Rules`, `~/.cline/rules`, `.cline/rules`, directories inside `.clinerules` | `rules/cline/`. A project's `.clinerules` and `AGENTS.md` are read where they are. Files turned off in Cline are left out and named |
| `mcp` | `cline_mcp_settings.json` of the data directory and the extension | `autoApprove` and other fields are named |
| `settings` | `autoApprovalSettings` and the rest of the state | None is carried over; azazel keeps asking. Hooks and plugins are named |
| `chats` | `sessions.db` with its transcripts, and the tasks of `state/taskHistory.json` in the data directory and the extension's storage | A task in two places comes over once. A sub-agent's session becomes its session's agent. Tool calls that older tasks wrote as XML stay text |
| `memory` | none | Cline keeps none |

What Cline adds to your messages (`<environment_details>`, the `<task>` tags) is removed. Its `read_file` is
`read`, `write_to_file` is `write`, `replace_in_file` is `edit`, `apply_patch` is `patch`, `search_files` is
`grep`, `list_files` is `glob`, `execute_command` is `shell`, `new_task` and `use_subagents` are `task`; the
command line's `read_files`, `editor`, `run_commands` and their like are renamed the same way.

## Roo Code

| Kind | From | To, and what is left |
|---|---|---|
| `models`, `keys` | none | Roo keeps its provider profiles and keys in the editor's secret storage, which cannot be read; add them with `azazel login` |
| `skills` | `~/.roo/skills`, `.roo/skills` | Skills limited to one mode are named. `.agents/skills` is read where it is |
| `agents` | `custom_modes.yaml` of the extension, `.roomodes`, each with the Markdown files of its `rules-<mode>` directory (a project's mode takes only the project's) | The `read`, `edit`, `command` and `mcp` tool groups. A group limited to some files is not given to the agent |
| `commands` | `~/.roo/commands`, `.roo/commands` | Commands of the same names |
| `rules` | `~/.roo/rules`, `.roo/rules`, else `.roorules` | `rules/roo/`. Rules of the built-in modes are named. `.clinerules` and `AGENTS.md` are read where they are |
| `mcp` | `mcp_settings.json` of the extension, `.roo/mcp.json` | `alwaysAllow` and other fields are named |
| `settings` | none | The extension's settings are not read; those in the editor's `settings.json` are named |
| `chats` | `tasks/` of the extension's storage | A sub-task becomes its task's agent. Tool calls that older tasks wrote as XML stay text |
| `memory` | none | Roo keeps none |

Its `read_file` is `read`, `write_to_file` is `write`, `apply_diff`, `edit`, `search_replace` and `edit_file`
are `edit`, `apply_patch` is `patch`, `search_files` is `grep`, `list_files` is `glob`, `execute_command` is
`shell`, `update_todo_list` is `todo` and `new_task` is `task`.

## Cursor, VS Code, Windsurf and Claude Desktop

`--from editors` brings over the MCP servers of these four programs. Those of a project's `.cursor/mcp.json` and
`.vscode/mcp.json` go into that project's `.azazel/mcp.json`. The rule files of Cursor and Windsurf in a project
are read where they are ([rules](rules.md)). The chats, settings and sign-ins of these programs are not read.

## Aider

| Kind | From | To, and what is left |
|---|---|---|
| `models` | `model` of `~/.aider.conf.yml` | The `default` role, when it is `provider/model`, or a `claude-`, `gpt-` or `o` model. Short names (`sonnet`), a project's `model`, `.aider.model.settings.yml` and `.aider.model.metadata.json` are named |
| `keys` | `api-key`, `set-env`, `openai-api-key`, `anthropic-api-key` of `~/.aider.conf.yml`; `~/.env` | Only keys of providers azazel knows. A project's keys are not taken, as azazel would use them in every project |
| sign-ins | `~/.aider/oauth-keys.env` (OpenRouter) | Listed; the file is not opened |
| `rules` | The files of `read:` | `rules/aider-*.md`. A project's `AGENTS.md` and `CLAUDE.md` are read where they are. A project cannot name a file outside itself |
| `chats` | `.aider.chat.history.md` of a project | One conversation for each start of Aider that something was typed in. What Aider printed is kept beside it. A history holds no model, tool calls or token counts |
| `settings` | none | Every other setting is named |

Aider keeps no list of the projects it was used in, so chats are read from the project you are in and from
those you name with `--project`; `--all-projects` reaches only the projects another harness knows of. A later
run imports the sessions the history has gained.

## OpenClaw

`openclaw.json` is read as JSON with comments and trailing commas; a file that uses more of JSON5 is
reported and left unread.

| Kind | From | To, and what is left |
|---|---|---|
| `models` | `models.providers`, `agents.defaults.model` | Providers, and the `default` role with its fallbacks. `headers` that name a variable are left out, and a `!command` key is not run |
| `keys` | `apiKey` of a provider, `.env`, `env` | Keys of providers azazel knows or that come over |
| sign-ins | `auth.profiles` | Listed. The keys and tokens in each agent's SQLite file are not read |
| `mcp` | `mcp.servers` | With `toolFilter` and `requestTimeoutMs`; a server that excludes a tool as `server__tool`, or in a pattern azazel reads otherwise, is left out. Other fields of a server are named |
| `rules` | The workspace's `AGENTS.md`, `SOUL.md`, `TOOLS.md`, `IDENTITY.md` | `rules/openclaw-*.md`, applied to every project |
| `memory` | The workspace's `USER.md`, `MEMORY.md`, `memory/` | One memory for each list item and paragraph |
| `skills` | `skills/` of the state directory and of the workspace, the workspace's `.agents/skills` | `~/.agents/skills` is read where it is |
| `agents`, `chats`, `settings` | none | Its other agents, its chats, channels and every other setting are named |

## Antigravity CLI

It shares `~/.gemini` with Gemini CLI. What Gemini CLI reads there comes with `--from gemini` only.

| Kind | From | To, and what is left |
|---|---|---|
| `rules` | `config/AGENTS.md`, `config/GEMINI.md`, `config/rules/`, a project's `.agents/rules/` and `.agent/rules/` | `rules/`. A rule with a `trigger` is read on request. A file that is the same as `GEMINI.md` of Gemini CLI is left to it |
| `skills` | `config/skills/`, `antigravity-cli/skills/`, a project's `.agent/skills/` | `.agents/skills` is read where it is |
| `mcp` | `config/mcp_config.json` | With `enabledTools`, `disabledTools` and `timeoutSeconds`; a server whose list of tools cannot be read is left out. A project's `mcp_config.json` and the old `antigravity-cli/mcp_config.json` are named |
| `keys` | none | The sign-in is in the system keyring; use `azazel login` |
| `models`, `agents`, `commands`, `settings`, `chats` | none | The names in `config.json` and `settings.json`, agents, workflows, hooks, plugins and the conversations are reported |

## GitHub Copilot CLI

| Kind | From | To, and what is left |
|---|---|---|
| `mcp` | `mcp-config.json`, a project's `.copilot/mcp-config.json` | `tools` becomes `includeTools`; a server with an empty list is left out. Other fields are named |
| `agents` | `agents/`, a project's `.github/agents` | `name.agent.md` becomes `agents/name.md`. `search` becomes `grep` and `web` becomes `web_fetch`, never more |
| `skills` | `skills/`, a project's `.copilot/skills` and `.github/skills` | `.agents/skills` is read where it is |
| `rules` | `copilot-instructions.md`, `instructions/**/*.instructions.md` | `rules/`, with `applyTo` kept. A project's `.github/copilot-instructions.md` and `.github/instructions` are read where they are |
| `keys` | none | The sign-in is not copied; use `azazel login github-copilot` |
| `models`, `settings`, `chats` | none | The names in `config.json` and `settings.json`, hooks and the sessions are reported |

## Cloudroom

Only its skills are brought over, from `~/.cloudroom/skills` and the older `skills/` of its data directory; a
skill in both comes from the first. Cloudroom drives Claude Code, Codex, Pi and OpenCode, so their chats and
settings come over with `--from claude`, `codex`, `pi` and `opencode`. Its database is not read.

## The report

```text
omp (/home/you/.omp/agent)
  models
    imported  provider gate with 2 models -> models.yml
    imported  role default = anthropic/claude-x:high
    skipped   role smol = gate/small:low: roles.smol is already ["ollama/qwen"] (--overwrite replaces it)
    lossy     role odd: `nowhere/model-y` is left out: azazel has no provider `nowhere`
  keys
    imported  openrouter: API key from agent.db -> auth.json
    sign in   anthropic (d***@example.com): sign-ins are not copied; run `azazel login anthropic`
  chats
    imported  Fix the cart total (/work/shop): 14 messages, 1 sub-agent
    skipped   Old session (/work/shop): already imported

5 imported, 2 skipped, 1 lossy, 1 to sign in to
```

| Word | Meaning |
|---|---|
| `imported` (`would import` in a dry run) | Written |
| `skipped` | Left out because it is there already, or because something else is and `--overwrite` was not given |
| `lossy` | Carried over in part, or not at all, because azazel has nothing to hold it |
| `in place` | Not copied: azazel reads the file where it is |
| `sign in` | A sign-in to repeat with `azazel login <provider>` |
| `failed` | Could not be read or written; the exit code is 1 |

Settings, skills, commands and agent definitions written while the UI is open take effect after `/reload`
or a restart.

Next: [Getting started](getting-started.md) for a first run, and [Configuration](configuration.md) for the settings you just imported.
