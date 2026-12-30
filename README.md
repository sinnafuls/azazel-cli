<p align="center">
  <img src="web/static/favicon.svg" alt="azazel" width="96">
</p>

<h1 align="center">azazel</h1>

<p align="center">
  <strong>A team of coding agents in your terminal.</strong><br>
  One Rust binary, any model, and a lead that doesn't call a job done until your build agrees.
</p>

<p align="center">
  <a href="https://github.com/sinnafuls/azazel-cli/actions/workflows/ci.yml"><img src="https://github.com/sinnafuls/azazel-cli/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI"></a>
  <a href="https://github.com/sinnafuls/azazel-cli/releases/latest"><img src="https://img.shields.io/badge/release-latest-8b5cf6?style=flat&colorA=222222" alt="Latest release"></a>
  <a href="CHANGELOG.md"><img src="https://img.shields.io/badge/changelog-keep-E05735?style=flat&colorA=222222" alt="Changelog"></a>
  <a href="https://www.rust-lang.org"><img src="https://img.shields.io/badge/Rust-DEA584?style=flat&colorA=222222&logo=rust&logoColor=white" alt="Rust"></a>
  <a href="#licence"><img src="https://img.shields.io/badge/licence-MIT%20or%20Apache--2.0-3FB950?style=flat&colorA=222222" alt="Licence: MIT or Apache-2.0"></a>
</p>

<p align="center">
  <a href="#install">Install</a> ·
  <a href="docs/getting-started.md">Getting started</a> ·
  <a href="docs/README.md">Documentation</a> ·
  <a href="CHANGELOG.md">Changelog</a> ·
  <a href="CONTRIBUTING.md">Contributing</a>
</p>

---

Azazel is a coding-agent harness. You talk to one agent, the **lead**, and it hands parts of the job to
specialists that run side by side: scouts that find their way around the code, a planner, coders, testers, a
reviewer, a verifier, a designer, a researcher, a playtester and an artist. Each starts with a fresh context and
its own model, and can work in its own git worktree. Their reports come back to the lead, which puts the work
together and runs your build and tests before it tells you it is finished.

It is a single binary with no runtime to install, built and tested on Windows, Linux and macOS. The interactive UI
is the main way in, but the same session can be driven from a script (`azazel -p`), another program
(`azazel rpc`), an editor (`azazel acp`), a browser or a phone (`azazel remote`), or a server you host
(`azazel serve`).

```text
› add rate limiting to the API and make sure the tests pass
```

## At a glance

| | |
|---|---|
| **Works as a team** | Specialists run in parallel, each in its own context and optionally its own worktree. Message or stop any of them while they work, or ask one a question without interrupting it. |
| **Any model** | 240 built-in providers, cloud and local, plus Claude and ChatGPT subscription sign-in. Every role takes a fallback chain, so a rate limit moves the work to the next model instead of stopping it. |
| **Goals with a checker** | `azazel goal "make cargo test pass"` keeps going until the project's checks pass and an independent verifier agrees. |
| **Careful by default** | Five permission modes from read-only planning to full auto, a checkpoint before every prompt, sub-agents that can never `git push`, and a guard against commands that would kill azazel itself. |
| **Sees and acts** | Web search and fetch, a real Chromium browser, screen capture and input for playtesting, language-server diagnostics after every edit, and a debugger it can drive. |
| **Leaves the terminal** | Background sessions, schedules and triggers (a CI failure, a PR comment, a changed file), sessions on another machine over SSH, and a web page to follow and steer it all from a phone. |
| **Remembers** | Project memory and a searchable index of your code that carry across sessions. |
| **Extensible** | MCP servers, hooks, Luau extensions, custom agents, skills, slash commands, packages, and a Rust API to embed it. |

## The team

The lead starts sub-agents with the `task` tool and reads each one's report, or a typed JSON result when it asks
for one. Ten specialists ship with azazel, and you can add your own: an agent is a Markdown file with a model, a
tool list and a prompt.

- **Parallel, but bounded.** At most `team.max_parallel` agents run at once; the rest wait in a queue.
- **Isolated when it matters.** An agent can work in its own git worktree, so two coders never edit the same
  file. When it finishes you apply its changes or discard them.
- **The right model for each job.** Point the scouts at a fast, cheap model and the reviewer at a strong one, or
  turn on model routing and let a small model rate each task first.
- **A second opinion.** The [advisor](docs/team.md#advisor) is a separate model that reads the lead's work and
  leaves notes when it sees a problem.
- **Coordinator mode.** The lead only plans and delegates, and never edits a file itself.

See [the team](docs/team.md) and [goals](docs/goals.md).

## Models and logins

Azazel speaks the Anthropic Messages, OpenAI Responses, OpenAI Chat and Google Generative APIs. That covers
Anthropic, OpenAI, Google, OpenRouter, Groq, DeepSeek, xAI, Mistral, Bedrock, Vertex and Azure, every provider
[models.dev](https://models.dev) lists for those APIs, and local servers such as Ollama, LM Studio, llama.cpp,
vLLM and LiteLLM.

You name a model as `provider/model` (`anthropic/claude-sonnet-4-5`, `ollama/qwen3:8b`), group models into roles
with fallback chains, and give each provider a key or a sign-in. `azazel usage` shows what your Claude and ChatGPT
subscriptions have left and when each window resets. See [models and logins](docs/models-and-logins.md).

## Safety

| Mode | What it is for |
|---|---|
| `plan` | Investigates read-only and writes a plan under `.azazel/plans/`; changes nothing else |
| `manual` (default) | You approve every action beyond reading the project |
| `accept-edits` | File edits inside the project go through; commands still ask |
| `auto` | No approvals, but protected paths, secret files and destructive commands still ask |
| `bypass` | No approvals, and only the guards that hold in every mode |

A few things hold in every mode. Rules you mark `deny` are refused, sub-agents cannot push, commands that
would kill azazel by name (and with it your own session) are refused, and so is deleting a drive root, your home
folder, a system folder or a credentials folder. Before each prompt azazel snapshots the
project into a separate repository, so `/rewind` can take back the files, the conversation or both without
touching your git history. See [permissions](docs/permissions.md) and
[sessions and checkpoints](docs/sessions-and-checkpoints.md).

## Away from the terminal

```sh
azazel bg "fix the flaky test"                    # run in the background; azazel attach <id> opens it later
azazel schedule add every 1h "triage new issues"  # on a clock
azazel schedule add --on ci-failure "find the cause and fix it on a branch"
azazel --ssh build-box                            # the same UI, on a session that runs on another machine
azazel remote --tunnel                            # follow and steer sessions from your phone
```

`azazel remote` serves a web page for your background sessions. You can read the transcript as it streams, answer
approvals and questions, start new sessions, watch the agent's browser, and look through the files it changed in
the Code tab. Reach it from another device over a Cloudflare tunnel or Tailscale with single-use pairing links.
`azazel serve` runs the same page as a server for a VPS or a home box, behind a user name and password, with TLS
and a Docker setup. See [remote](docs/remote.md), [hosted](docs/hosted.md) and
[background sessions](docs/background-and-remote.md).

## Seeing and acting

- **The web:** search, fetch and grep pages, and drive a real Chromium with its own profile for sites that need a
  sign-in. See [web and browser](docs/web-and-browser.md).
- **Your screen:** capture it and send input, so an agent can play the game it just built and report what broke.
  See [screen and playtesting](docs/screen-and-playtesting.md).
- **Language servers:** errors after every write, plus definitions, references and renames. See
  [language servers](docs/lsp.md).
- **A debugger:** breakpoints, the stack and locals over the Debug Adapter Protocol, for Rust, C, C++, Python and
  Go. See [tools](docs/tools.md#debugger).
- **GitHub:** `#12` in a prompt pulls in the issue, and `/pr` and `/review` work on pull requests. See
  [GitHub](docs/github.md).
- **Assets:** images, video, 3D models and audio, and sprite sheets packed for Godot, Unity, Roblox, Unreal or
  plain JSON. See [media and sprites](docs/media-and-sprites.md).
- **Voice:** dictate a prompt and have replies read aloud. See [voice](docs/voice.md).

## Extending it

| Way in | What it gives you |
|---|---|
| [MCP](docs/mcp.md) | Connect any MCP server, or serve azazel to another MCP client |
| [Hooks](docs/hooks.md) | Run a command on tool calls and other events |
| [Rules](docs/rules.md) | Instructions that apply always, by path or on request; other tools' rule files are read too |
| [Skills and commands](docs/skills-and-commands.md) | 29 built-in skills (debugging, code review, security review, refactoring and more) and your own slash commands |
| [Extensions](docs/extensions.md) | Luau scripts that add tools, commands and event handlers, or a Rust crate built on `azazel_cli::Builder` |
| [Packages](docs/packages.md) | Install bundles of skills, agents, commands and extensions |
| [RPC](docs/rpc.md) and [ACP](docs/acp.md) | Drive a session from another program over JSON lines, or use azazel as an editor's agent |

## Install

Linux and macOS:

```sh
curl -fsSL https://raw.githubusercontent.com/sinnafuls/azazel-cli/main/install/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/sinnafuls/azazel-cli/main/install/install.ps1 | iex
```

Then open a new terminal, `cd` into a project and run `azazel`. The first start walks you through signing in or
adding an API key. Update later with `azazel update`.

Releases are built for Windows (x86_64), Linux (x86_64 and aarch64) and macOS (Apple silicon and Intel). From
source (Rust 1.99): clone the repository and run `./install/install.sh` or `.\install\install.ps1`.

## Use

```sh
azazel                               # interactive UI in the current project
azazel -p "explain src/main.rs"      # one prompt, answer on stdout
azazel goal "make cargo test pass"   # work until the checker verifies it; exits 0 when done
azazel open                          # pick a recent session of any project and resume it
azazel doctor                        # what is configured and what is missing
azazel models                        # the models you have a credential for
```

In the UI, `/` opens the slash commands, `@` attaches a file, `!` runs a shell command, and `/rewind` goes back to
an earlier checkpoint. Every key and command is in [the terminal UI](docs/tui.md).

### Coming from another harness

`azazel migrate` brings over what pi, omp, jcode, Claude Code, Codex CLI, Hermes, OpenCode, Gemini CLI, Qwen Code, Kimi CLI, Mistral Vibe, DeepSeek TUI, Continue, Crush, Goose, Cline, Roo Code, Kilo Code, Aider, OpenClaw, Antigravity CLI, GitHub Copilot CLI and Cloudroom hold: models, keys, skills, commands,
agents, MCP servers, rules, settings, conversations and memory. Run it with `--dry-run` first to see what it would
change. `azazel convert` lets the agent do it with you, including what `migrate` leaves out. See
[migrating](docs/migrating.md).

## Documentation

Start with [getting started](docs/getting-started.md); every feature has its own page in [docs/](docs/README.md).
CI checks the docs against the code, so every setting, flag, tool and command listed there exists, with the
default shown.

## Working on azazel

Azazel is a Cargo workspace (edition 2024, tokio) split by concern: the model APIs (`azazel-ai`), the agent loop
(`azazel-agent`), configuration, permissions and sessions (`azazel-core`), the built-in tools (`azazel-tools`),
the team (`azazel-team`), the renderer (`azazel-tui`) and the binary (`azazel-cli`). MCP, memory, the browser,
media and Luau are optional features, and the remote page is a SvelteKit app in `web/`. The tests run against a
scripted model provider, so they need no keys and no network.

[AGENTS.md](AGENTS.md) has the layout, the build and test commands and the conventions, for people and coding
agents alike.

## Issues and contributing

Found a bug or want something added? [Open an issue](https://github.com/sinnafuls/azazel-cli/issues/new/choose)
with the bug report or feature request template. Search the existing issues first, keep one problem per issue, and
never paste API keys, tokens or `auth.json`; security problems go to a
[private report](https://github.com/sinnafuls/azazel-cli/security/advisories/new). For a bug, include
`azazel --version`, your OS and terminal, the steps, and a screenshot if anything is drawn wrong; `azazel bug`
writes a zip with the version, system, doctor output and settings (without secrets) that you can attach.

Pull requests are welcome: [CONTRIBUTING.md](CONTRIBUTING.md) has the ground rules and the checks to run.

## Licence

Licensed under either of [Apache-2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at your option.
