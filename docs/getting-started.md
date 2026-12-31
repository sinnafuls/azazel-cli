# Getting started

Azazel is a coding-agent harness for the terminal: one binary, `azazel`, that runs a lead agent and a team of
specialists against the project in your current directory. This page takes you from nothing installed to a first
answer, then to print mode, updates and removal.

```sh
curl -fsSL https://raw.githubusercontent.com/sinnafuls/azazel-cli/main/install/install.sh | sh  # Windows: see Install
cd my-project                          # azazel works on the directory you start it in
azazel                                 # opens the UI; the first run asks you to sign in or add a key
azazel -p "what does this project do?" # the same without the UI: prints the answer and exits
```

## Install

Linux and macOS:

```sh
curl -fsSL https://raw.githubusercontent.com/sinnafuls/azazel-cli/main/install/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/sinnafuls/azazel-cli/main/install/install.ps1 | iex
```

Both scripts download the latest GitHub release for your platform and verify its SHA-256 before installing.
Releases are built for Windows (x86_64), Linux (x86_64 and ARM64) and macOS (Apple silicon and Intel); on
anything else, install [from source](#from-source).
The Linux builds need glibc 2.36 or newer (Ubuntu 22.04, Debian 12) and no graphics libraries, so they run on a
headless server; they leave out the [`screen` tool](screen-and-playtesting.md).

| Platform | Installed to | PATH |
|---|---|---|
| Linux, macOS | `~/.local/bin` | added through `~/.profile`, `~/.bashrc`, `~/.zshrc` |
| Windows | `%LOCALAPPDATA%\Programs\azazel` | added to the user PATH |

Open a new terminal afterwards so the PATH change takes effect, then check:

```sh
azazel --version
```

The scripts take a few options:

| Unix | PowerShell | Effect |
|---|---|---|
| `--dir <directory>` | `-Dir <directory>` | Install there instead; also set by `AZAZEL_INSTALL_DIR` |
| `--from <binary>` | `-From <binary>` | Install a binary you already have |
| `--no-modify-path` | `-NoPath` | Leave PATH alone; also set by `AZAZEL_NO_MODIFY_PATH` on Windows |

The Unix installer adds a line marked `# added by the azazel installer` to the shell files above, only when the
directory is not already on PATH; uninstalling removes those lines again. Options go after `sh -s --` when the
script is piped: `curl ... | sh -s -- --dir ~/bin`.

### From source

```sh
git clone https://github.com/sinnafuls/azazel-cli
cd azazel-cli
./install/install.sh          # Linux, macOS
.\install\install.ps1         # Windows
```

The scripts build with cargo and install the result the same way as above. To let cargo install it instead:

```sh
cargo install --path crates/azazel-cli
```

### Updating

```sh
azazel update            # install the newest release
azazel update --check    # only report whether one exists
```

The interactive UI also checks GitHub in the background, at most once a day, and shows a notice when a newer
version exists. Turn that off with `[update] check = false` in [configuration](configuration.md) or with the
environment variable `AZAZEL_NO_UPDATE_CHECK=1`.

With `[update] auto = true` the background check also downloads a newer release, verifies it against its
published SHA-256 and keeps it in `~/.azazel/cache/update/<version>/`. When you leave the UI, azazel installs it
the way `azazel update` does and prints one line ("azazel updated 0.2.0 -> 0.3.0; the next start runs it"). A
download that does not match its checksum is thrown away. Print mode, RPC mode and the subcommands never
install anything on their own, and nothing is downloaded when the release cannot be reached. A GitHub token in
`GITHUB_TOKEN` or `GH_TOKEN` is used when set, which lifts GitHub's limit on anonymous requests.

The first time the UI starts after an update it says so, with the number of changes. `azazel changelog` (or
`/changelog`) shows what changed in each release; `azazel changelog --since 0.2.0` shows only what is newer.

## First run

Start it inside a project:

```sh
cd my-project
azazel
```

Azazel needs a model before it can answer. When none is usable, the UI opens `/settings` on its Accounts page:

| Row | What it does |
|---|---|
| Sign in with a subscription | Signs in with a Claude or ChatGPT account, or another account a provider signs in with |
| Add an API key | Stores a provider key in `~/.azazel/auth.json` |
| Sign out or forget a key | Removes a stored login or key (shown once something is stored) |

After your first sign-in or key, it moves on to choosing a default model. That choice is saved as `roles.default`
in `~/.azazel/config.toml`, and the Models page (`Tab`) changes it later. Come back any time with `/settings`.

The shell has two commands for the same job:

```sh
azazel init      # pick the default model; in a project without one, write .azazel/config.toml
azazel doctor    # report what was found: config files, credentials, roles, shell, git, checkpoints
```

`azazel init` offers the providers that are ready: those with a key in the environment (for example
`ANTHROPIC_API_KEY`, `OPENAI_API_KEY` or `GEMINI_API_KEY`) or in `auth.json`, and local servers such as Ollama
that answer. `azazel doctor` exits with code 1 when it finds an error. Providers, roles and fallback chains are
in [models and logins](models-and-logins.md).

To try a model without saving anything:

```sh
azazel --model <provider>/<model-id>
```

The first time you open azazel in a folder it asks whether you trust the project. Trust lets the project's
configuration run commands (hooks, extensions, MCP servers and similar); with no, azazel goes on without it. See [trust](configuration.md#trust).

Coming from pi, omp, jcode, Claude Code, Codex CLI, Hermes, OpenCode, Gemini CLI, Qwen Code, Kimi CLI, Mistral Vibe, DeepSeek TUI, Continue, Crush, Goose, Cline, Roo Code, Kilo Code, Aider, OpenClaw, Antigravity CLI, GitHub Copilot CLI or Cloudroom? `azazel migrate --dry-run` shows what `azazel migrate`
would bring over: models and roles, API keys, skills, commands, agents, MCP servers, rules, settings,
conversations and memory. `azazel convert` does the same with the agent's help, and also deals with what
`azazel migrate` leaves out. A new azazel home that finds one of these asks once in the terminal UI whether to bring
it over. See [migrating](migrating.md).

## A first prompt

Type a request and press `Enter`:

```text
› what does this project do? @README.md
```

- `@path` attaches a file, `!command` runs a command in your own shell, `/` starts a slash command.
- The reply streams in; finished output scrolls into your terminal's normal scrollback.
- In the default `manual` mode, edits and shell commands need your approval. The prompt offers `Allow once`,
  `Allow this session`, `Always allow <rule>`, `Deny` and `Deny and say why`. `Shift+Tab` switches the mode.
- `Enter` while the agent is working steers it; `Esc` interrupts it.
- `/rewind` puts files, conversation or both back to before an earlier prompt.
- `Ctrl+C` twice, `Ctrl+D` on an empty line, or `/quit` exits.

See [permissions](permissions.md), [sessions and checkpoints](sessions-and-checkpoints.md) and
[the terminal UI](tui.md) for the keys and commands.

Words after `azazel` are sent as the first message: `azazel fix the failing test` opens the UI and starts on it.
Quote the prompt or put `--` before it when it contains something that looks like a flag or starts with a
subcommand's name (`azazel -- init the repository`).

To continue where you left off next time, run `azazel -c`. `azazel open` (or `/open` in the UI) lists the recent
sessions of every project, and opening one takes you to its project; `/cd <dir>` and `/worktree` take the session
elsewhere. See [projects and directories](sessions-and-checkpoints.md#projects-and-directories).

## Print mode

`-p` runs the prompt without the UI and prints the final answer. The prompt is every word after the flags, quoted
or not. Anything piped on standard input is appended to it; with no prompt, the piped text is the prompt.
`@path` works here too: text files are inlined and images (up to 8) are attached.

```sh
azazel -p summarise the changes in the last commit
azazel -p "what is wrong in @screenshot.png"
git diff | azazel -p "review this diff"
azazel -p "fix the failing test" --mode auto
azazel -p "list the TODO comments" --output json
azazel -p "compare these" -f before.png -f after.png -f notes.md
azazel -p "try the upgrade" --mode auto --worktree=upgrade --archived
```

| Flag | Effect |
|---|---|
| `--output text` | Print the final assistant text (default) |
| `--output json` | Print one JSON event per line, each tagged with the `agent` that emitted it |
| `--mode <mode>` | Permission mode for the run: `plan`, `manual`, `accept-edits`, `auto`, `bypass` |
| `--trust` | Trust the project's configuration for this run |
| `--max-cost <USD>` | Stop once the run has spent this much |
| `--json-schema <FILE\|JSON>` | Print only JSON that matches this schema; exit 1 when the run produced none (see [typed results](team.md#typed-results)) |
| `-f`, `--file <PATH>` | Give the prompt a file, up to 100: a text file is added as `@path` adds it, an image is attached |
| `--worktree[=NAME]` | Run in a new git worktree on a branch `azazel/<NAME>` from HEAD; its path is printed at the end (see [worktrees](sessions-and-checkpoints.md#worktrees)) |
| `--archived` | Keep the run's session out of `/resume`, `/open`, `-c` and `azazel sessions list` |
| `--tools`, `--system-prompt`, `--bare`, ... | See [command-line flags](configuration.md#command-line-flags) |

Nobody is there to approve a tool call in print mode, so a call that would prompt is denied with
`permission required for <tool>: re-run with --mode auto or add an allow rule`. A project that needs trust and
has no recorded decision runs untrusted unless you pass `--trust`.

Exit codes:

| Exit code | Meaning |
|---|---|
| 0 | The agent finished |
| 1 | The run failed (for example no model: `no model configured: run "azazel init" or pass --model provider/id`) |
| 2 | Usage error: a missing prompt, an unknown tool, an ambiguous model name |
| 130 | Interrupted with `Ctrl+C` |

To leave a prompt running after you close the terminal, use `azazel bg "<prompt>"`; `azazel attach <id>`
opens it again, and `azazel --ssh <host>` works on another machine. See
[background sessions and remote work](background-and-remote.md).

To drive azazel from another program, see [RPC mode](rpc.md). For runs that only end when the work is verified,
see [goals](goals.md).

## Tab completion

`azazel completions <bash|zsh|fish|powershell|elvish>` prints a completion script. To load it in every new shell:

| Shell | Add to |
|---|---|
| bash | `eval "$(azazel completions bash)"` in `~/.bashrc` |
| zsh | `eval "$(azazel completions zsh)"` in `~/.zshrc` |
| fish | `azazel completions fish \| source` in `~/.config/fish/config.fish` |
| PowerShell | `azazel completions powershell \| Out-String \| Invoke-Expression` in `$PROFILE` |

## Where things are stored

| Where | What |
|---|---|
| `~/.azazel` | Settings (`config.toml`), logins and keys (`auth.json`), sessions and logs; set `AZAZEL_HOME` to move it |
| `~/.azazel/logs/azazel.log` | The log; add `--debug` for debug-level lines. Past 10 MB its end moves to `azazel.log.1`, replacing the one before, and the log starts over |
| `<project>/.azazel` | Per-project settings, plans and other files; see [configuration](configuration.md#files-and-load-order) |

`azazel doctor` reports which of these it found.

## Uninstall

Linux and macOS:

```sh
~/.local/share/azazel/install.sh --uninstall
```

Windows (PowerShell):

```powershell
& "$env:LOCALAPPDATA\Programs\azazel\install.ps1" -Uninstall
```

By default `~/.azazel` stays, with your settings, logins and sessions. Add `--purge` (Unix) or `-Purge`
(Windows) to delete it too.

Next: [Configuration](configuration.md) lists every setting, and [Models and logins](models-and-logins.md) covers providers.
