# azazel documentation

New here? Read [getting started](getting-started.md) first: it installs azazel and sends a first prompt. The pages
below are grouped in the order most people need them.

## Start here

| Page | What it is for |
|---|---|
| [Getting started](getting-started.md) | Install azazel, run it, send a first prompt, use print mode, update and uninstall. |
| [The terminal UI](tui.md) | Learn the screen layout, keys, input prefixes, slash commands and themes. |
| [Models and logins](models-and-logins.md) | Choose providers and models, set roles and fallbacks, and sign in with keys, subscriptions or cloud accounts. |
| [Permissions](permissions.md) | Control what agents may do: modes, rules, approvals and the guards against destructive commands. |
| [Sessions and checkpoints](sessions-and-checkpoints.md) | Resume, fork, export and share sessions, file bug reports, compact context and rewind. |
| [Migrating from another harness](migrating.md) | Bring your setup over from pi, omp, jcode, Claude Code, Codex CLI, Hermes, OpenCode, Gemini CLI, Qwen Code, Kimi CLI, Mistral Vibe, DeepSeek TUI, Continue, Crush, Goose, Cline, Roo Code, Kilo Code, Aider, OpenClaw, Antigravity CLI, GitHub Copilot CLI or Cloudroom with `azazel migrate` or `/migrate`. |

## Configure

| Page | What it is for |
|---|---|
| [Configuration](configuration.md) | Look up config files, load order, every setting, trust, command-line flags and subcommands. |

## Work as a team

| Page | What it is for |
|---|---|
| [The team](team.md) | Use built-in agents, write your own, run tasks in parallel and work in worktrees. |
| [Goals](goals.md) | Set a goal with `/goal` or `azazel goal` and let a checker decide when it is met. |

## Give agents more to work with

| Page | What it is for |
|---|---|
| [Tools](tools.md) | Look up every tool an agent can call. |
| [Memory](memory.md) | Keep project memory, recall it, search the code index and document collections. |
| [Web and browser](web-and-browser.md) | Set up web search and fetch, and drive Chromium. |
| [GitHub](github.md) | Work with issues and pull requests from prompts, `issue://` and `pr://`, and slash commands. |
| [Screen and playtesting](screen-and-playtesting.md) | Capture the screen, send input and run the playtester agent. |
| [Media and sprites](media-and-sprites.md) | Generate images, video, 3D models and audio, and build sprite sheets for game engines. |
| [Language servers](lsp.md) | Get diagnostics, definitions, references and renames from language servers. |
| [Voice](voice.md) | Dictate prompts and hear replies, and set up speech services and recorders. |

## Work away from the terminal

| Page | What it is for |
|---|---|
| [Background sessions, schedules and remote work](background-and-remote.md) | Run sessions in the background, schedule them, and work on another machine over SSH. |
| [Remote](remote.md) | Follow and steer a session from a browser or phone, with pairing links and access levels. |
| [Hosted](hosted.md) | Run azazel as a server behind a user name and password, with TLS and reverse proxies. |

## Extend azazel

| Page | What it is for |
|---|---|
| [MCP](mcp.md) | Connect MCP servers, or serve azazel to another MCP client. |
| [Hooks](hooks.md) | Run commands on tool calls and other events. |
| [Rules](rules.md) | Write rule files that apply always, by path or on request. |
| [Extensions](extensions.md) | Write Luau scripts and Rust extensions. |
| [Skills and commands](skills-and-commands.md) | Use skills and write custom slash commands. |
| [Packages](packages.md) | Install bundles of skills, agents, commands and extensions. |
| [RPC mode](rpc.md) | Drive azazel from another program over JSON lines. |
| [Agent Client Protocol](acp.md) | Use azazel as the agent of an editor that speaks ACP. |
