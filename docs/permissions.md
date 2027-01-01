# Permissions

Every tool call an agent makes passes one gate before it runs. The gate combines the session's permission mode, allow/ask/deny rules from config, and seven safety guards: deny rules, protected paths, secret files, destructive commands, a floor under recursive deletes, a guard that stops agents from pushing and a guard that stops them killing azazel by name. When it has to ask, your answer decides.

There is no OS-level sandbox: containment is this gate, [checkpoints](sessions-and-checkpoints.md) and [worktree isolation](team.md#worktree-isolation).

```sh
azazel --mode plan        # start read-only: investigate and write a plan
azazel --mode auto        # no approvals; the guards still ask
```

In the UI, `/mode` switches the mode of the running session.

## Modes

There are five modes. One mode governs the whole session: the lead, every sub-agent and what the session runs in the background.

| Mode | What it is for | Runs without asking | Asks | Refuses |
|---|---|---|---|---|
| `plan` | Investigating and writing a plan | Read-only tools; `write`/`edit` under `.azazel/plans/`; `plan_submit` | Reads of secret files; reading the web (`web_search`, `web_fetch`, `web_grep`, `read` of an address) unless an `allow` rule covers it | Every other write, command and network call |
| `manual` (default) | You approve each action | Read-only tools on paths inside the project | Everything else | |
| `accept-edits` | Edits flow, commands are yours | As `manual`, plus file writes inside the project | Commands, network, writes outside the project | |
| `auto` | No approvals, every guard on | Everything | Only what a guard forces: an `ask` rule, a protected path, a secret file, a destructive command | |
| `bypass` | No approvals, only the guards that hold in every mode | Everything, including protected paths, secret files, destructive commands and what `ask` rules name | Nothing | Only what a `deny` rule, the push guard, the kill guard or the [delete floor](#folders-that-are-never-deleted) refuses |

"Inside the project" means under the folder azazel was started in (the working directory, `--cwd`) or one of
`permissions.additional_dirs`, plus directories added with `--add-dir <DIR>` or, for the rest of the run,
`/add-dir <path>`. A project's `additional_dirs` count only once it is [trusted](configuration.md#trust). `/dirs` lists them all; Luau extensions see only the configured ones. A read outside those roots
asks in `manual` and `accept-edits`.

The relative paths of a command are judged in the directory it runs in: the `cwd` of the `shell` call, or the
directory the program of a terminal was started in when text is typed into it. The approval says `runs in <dir>`
when that is not the agent's own directory. On Windows a `shell` call whose `cwd` is a network share outside the
project and the added directories is refused before anything looks into it.

When azazel is started in a folder of the project (`foo/web` of a project in `foo`), that folder is the root: a write to `foo` or to a sibling folder is outside it and is asked about, as in Claude Code, until `--add-dir ..` or `/add-dir ..` adds it. Relative `additional_dirs` are still taken from the project root, where the configuration lives, and the project's `.azazel/config.toml` and the other [protected paths](#protected-paths) stay protected wherever you started. Started at the project root, nothing changes.

Commands are `shell`, `eval`, `browser`, `screen`, `schedule` when it adds or removes a [schedule](background-and-remote.md#schedules), and MCP tools that are not marked read-only; network calls are `web_search`, `web_fetch`, `web_grep`, `read` of a URL or of a `pr://` or `issue://` address, and the `generate_*` tools. A Luau `eval` script itself counts as a read (Python and JavaScript `eval` count as `exec`); each tool call its script makes is judged like a call the agent makes directly.

A file tool's call on `local://` files, the session's [scratch directory](tools.md#url-schemes-read-accepts), is allowed in every mode, plan mode included; a `local://` name that leads out of it with `..` is refused.

`manual` was called `ask` before 0.5. The old name is refused wherever a mode is given (config, `--mode`, `/mode`, RPC, ACP) with a message that names `manual`. The `ask` list of rules is something else and keeps its name.

### The guards, mode by mode

| Guard | `plan` | `manual` | `accept-edits` | `auto` | `bypass` |
|---|---|---|---|---|---|
| `deny` rule | refused | refused | refused | refused | refused |
| [Push guard](#sub-agents-never-push) | refused | refused | refused | refused | refused |
| [Kill guard](#no-killing-azazel-by-name) | refused | refused | refused | refused | refused |
| [Delete floor](#folders-that-are-never-deleted) | refused | refused | refused | refused | refused |
| `ask` rule | refused unless it is a read, which asks | asks | asks | asks | runs |
| Write to a [protected path](#protected-paths) | refused | asks | asks | asks | runs |
| [Secret file](#secret-files) | a read asks; a write or a command is refused | asks | asks | asks | runs |
| [Destructive command](#destructive-commands) | refused | asks | asks | asks | runs |

### Bypass

`bypass` is for a machine or a checkout you are willing to lose: a container, a throwaway VM, a scratch clone. Nothing is asked and nothing is guarded except by your own `deny` rules, the push guard, the [kill guard](#no-killing-azazel-by-name) and the [delete floor](#folders-that-are-never-deleted). [Hooks](hooks.md) still run and may still block a call; a hook's answer `ask` has nothing left to ask for. `[permissions] destructive = "deny"` is your refusal, like a deny rule, and holds in bypass too.

Entering it always takes a deliberate step:

| How | The confirmation |
|---|---|
| `/mode bypass`, or `bypass` in the `/mode` picker | A warning box whose first answer is `No` |
| `--mode bypass` | Typing the flag is the confirmation |
| `/settings` → Permissions → mode → `bypass` | A question whose first answer is `No`; the setting applies to the sessions you start afterwards |
| `[permissions] mode = "bypass"` in a project's config | Ignored until the project is [trusted](configuration.md#trust); your own `~/.azazel/config.toml` needs no trust |

`Shift+Tab` never reaches it. The status line shows `⚠ bypass` in the colour of errors, and the rules around the input take the same colour, for as long as the session is in it. Over [ACP](acp.md) the mode is offered to the editor only when azazel was started in it; an MCP client of `azazel mcp serve` cannot ask for it; an [RPC](rpc.md) client that sends `set_mode bypass` is expected to have asked its user.

### Switching

| How | Scope |
|---|---|
| `Shift+Tab` | Cycles `plan` → `manual` → `accept-edits` → `auto` in the TUI; from `bypass` it goes to `plan` |
| `/mode` | Picker; `/mode auto` sets it directly |
| `--mode <mode>` | This run; works with `-p`, `azazel goal` and `azazel rpc` |
| `[permissions] mode = "manual"` | Default for new sessions |
| `AZAZEL_PERMISSIONS__MODE=auto` | Environment override |

The mode belongs to the session and each change is recorded in the transcript. A change takes effect at once for everyone in the session: a sub-agent that is in the middle of its work is judged by the new mode from its next tool call on, and so is every agent started later. A background session started with `/bg` begins in the mode the session has at that moment; attached to one (`azazel attach`), `/mode` and `Shift+Tab` change the mode of the background session itself.

No agent has a mode of its own that lets it do more than the session. A definition can only narrow: an agent whose definition says `permission-mode: plan` stays in plan mode whatever the session mode is (see [team](team.md)), `bypass` included.

## Rules

```toml
# <project>/.azazel/config.toml
[permissions]
mode = "manual"
allow = ["shell(cargo build:*)", "shell(cargo test:*)", "edit(src/**)", "web_fetch(domain:docs.rs)"]
ask   = ["shell(rm:*)", "write(*.lock)"]
deny  = ["read(.env)", "read(secrets/**)", "shell(curl:*)", "mcp__github__delete_*"]
additional_dirs = ["../shared-lib"]
```

A rule is `tool` or `tool(pattern)`. The tool part is a glob over tool names, so `mcp__github__*` covers every tool of one MCP server. A rule without a pattern covers every call of the tool. What the pattern matches depends on the tool:

| Tool | Pattern | Examples |
|---|---|---|
| `shell` | Ending in `:*`: a prefix, matching that command alone or followed by a space and anything. Otherwise a glob over the command. | `shell(git diff:*)`, `shell(npm run *)` |
| `read`, `write`, `edit`, `glob`, `grep`, `lsp`, `ast_grep` | Gitignore-style path. No `/`: matches at any depth in the project. With `/`: relative to the project root. Absolute and `~/` paths are allowed. Naming a directory covers everything below it. | `read(.env)`, `edit(src/**)`, `write(~/notes/**)` |
| `web_fetch`, `browser` | `domain:<host>` matches the host and its subdomains. `read` of a URL and `web_grep` are matched as `web_fetch`, and so is `read` of a `pr://` or `issue://` address (host `github.com`). For `browser` actions other than `open` and `navigate`, the pattern is a glob over the action name. | `web_fetch(domain:github.com)`, `browser(snapshot)` |
| `http` | `domain:<host>` as for `web_fetch`, and `auth:<service>` (a glob over the name) when the request would carry a credential stored with `azazel secrets add`. An `allow` has to cover both subjects. | `http(domain:api.github.com)`, `http(auth:github)` |
| Any other tool | A glob over the tool's subject, if it has one (for `screen`, the action name) | `screen`, `screen(capture)` |

The `allow`, `ask` and `deny` arrays concatenate across config layers (home, project, `config.local.toml`, environment). A project's `permissions.allow` is ignored until the project is trusted, and so are `additional_dirs` and a `mode` looser than the layers under it give (`plan` is the strictest, then `manual`, `accept-edits`, `auto`, `bypass`); its `ask` and `deny` always apply. See [configuration](configuration.md).

A file tool writes through a symbolic link or junction, of the file or of a folder on its way, to where it leads. A `deny` or `ask` rule, a protected path and a secret file apply when they match the path as written or that file; an `allow` rule, a session grant and `accept-edits` have to cover that file. An `allow` rule written as an absolute path may name the project through a link.

### Shell commands

A `shell` command line is parsed and split into its simple commands: through pipelines, `&&`/`;` lists, subshells, command substitutions, and scripts passed to `sh -c` or `eval`. Leading variable assignments and the wrappers `sudo`, `env`, `command`, `nohup`, `time` and `xargs` are stripped. Each simple command is matched on its own.

- A `deny` or `ask` rule applies when it matches **any** of the commands.
- An `allow` rule lets the call through only when **every** command is covered by some allow rule.

So `shell(cargo test:*)` allows `cargo test -p core` but not `cargo test; rm -rf target`, and `deny = ["shell(rm:*)"]` catches `ls && sudo rm -rf x`.

A command line that cannot be parsed, and any command when the resolved shell is PowerShell, is treated as one opaque string: deny rules and glob patterns still see it, but allow rules never auto-allow it.

### Programs in a terminal

A [program in a terminal](tools.md#programs-in-a-terminal) is started by a `shell` call (`interactive: true`), which is decided like every other `shell` call: the same rules, the same guards, the same prompt.

The `pty` tool then types into the program and stops it. There are no rules for `pty` to write: those for `shell` decide.

- `pty` `send` and `stop` are allowed where running the program is. They are matched against the command that runs
  in the terminal, as the `shell` call that started it was.
  - With `allow = ["shell(npm init:*)"]` an agent starts `npm init` and answers its questions without a prompt.
  - In `manual` mode without such a rule you are asked for each `send`. The prompt shows what would be typed, and
    `Allow this session` and `Always allow` add the rule for the program.
- What is typed is held to the limits no mode lifts, as if it were a command of its own, because the program may be
  a shell:
  - a `deny` rule for `shell` that matches the text refuses the call;
  - the push guard refuses `git push`;
  - the kill guard refuses a command that [kills azazel by name](#no-killing-azazel-by-name);
  - a [destructive command](#destructive-commands) and a command that names a [secret file](#secret-files) are asked
    about in every mode but `bypass`, and `destructive = "deny"` refuses the first.
- Keys (`enter`, `ctrl+c`, arrows) are not text and are not checked.
- `pty` `read` and `list` only look: they are reads.
- Text you type into a terminal yourself is yours and is never checked.

These checks read what the agent sends, not what the program does with it. Like the checks on `shell` they catch mistakes, and are no sandbox.

## How a call is decided

In this order; the first step that settles the call wins.

1. A `deny` rule matches: refused, with the rule and the file it came from.
2. The calling agent's definition restricts the tool to patterns (`tools: shell(git diff:*)`) and the call is
   outside them: refused.
3. The push guard matches: refused.
4. The kill guard matches (a command that ends processes by a name that can match azazel, or every process): refused.
5. The call deletes one of the [folders that are never deleted](#folders-that-are-never-deleted), or
   `[permissions] destructive = "deny"` and it is a destructive command: refused.
6. [Hooks](hooks.md) and [extensions](extensions.md) see the call. They can block it, rewrite its input (the
   rewritten call goes through steps 1–5 again), or waive the prompt.
7. The agent is in `plan` mode and the call is not a read: refused, unless it writes a plan file or is
   `plan_submit`.
8. The session is in `bypass` mode: allowed.
9. The call writes to a protected path: it goes to step 14, whatever the mode, allow rules or a waived prompt say.
10. An `ask` rule matches: it goes to step 14, unless a hook waived the prompt, in which case it is allowed.
11. The mode decides, as in the table above.
12. Every subject of the call is covered by `allow` rules: allowed.
13. A hook waived the prompt: allowed.
14. `permission_request` hooks may settle it. Otherwise you are asked.

A [destructive command](#destructive-commands), and a call that names a [secret file](#secret-files), that steps 10
to 13 would allow goes to step 14 instead.

## Protected paths

File-writing tools ask before touching:

- anything inside a `.git` directory;
- `<project>/.azazel/config*.toml`;
- the project's `<project>/.azazel/models.yml`, `<project>/.azazel/mcp.json` and `<project>/.mcp.json`, which name
  programs azazel runs and where it sends requests, and copies of them inside `<project>/.azazel/`;
- every folder skills are loaded from: the project's `<project>/.azazel/skills/`, `<project>/.claude/skills/` and `<project>/.agents/skills/`, `~/.claude/skills/` and `~/.agents/skills/`, the skill folders of installed packages, of `--skill` and of `-e` (as the session holds them), the state file `<project>/.azazel/skills-state*` that says who made each skill, and copies of these folders inside `<project>/.azazel/` (an agent's worktree, `.azazel/worktrees/<id>/.azazel/skills/`);
- the project's Luau extensions `<project>/.azazel/extensions/` and custom commands `<project>/.azazel/commands/` and
  `<project>/.claude/commands/`, the command folders of packages and `-e`, and copies of these inside
  `<project>/.azazel/`;
- anything under `~/.azazel/`;
- shell profiles: `.bashrc`, `.bash_profile`, `.zshrc`, `.zprofile`, `.profile`, `profile.ps1`, `Microsoft.PowerShell_profile.ps1`.

On Windows these names also count written with trailing dots or spaces, or with a stream after a colon
(`config.toml::$DATA`), since Windows opens the same file.

These prompts have no "always allow" choice, and no allow rule or `auto` mode removes them. Only `bypass` does.

Why the skill and extension folders are protected:

- An extension runs code with file and process access, and a `` !`cmd` `` line of a command runs in the shell
  unchecked. A file tool that could write one would add code that runs without a prompt in a later session. The same
  applies to `lsp` `rename` and `rename_file`, which write files.
- A skill's `allowed-tools` is honoured once the project is trusted, so a tool that could write one could write
  itself permissions.
- Only the `skill_write` tool may write in `.azazel/skills/`, without asking, because an agent's skill gains no
  permissions. It never writes the state file or the other folders, and does not patch a file reached through a link.
- In `plan` mode these writes are refused, not asked about.

## Secret files

Files that hold credentials are asked about before an agent reads or writes one, in every mode but `bypass`, `auto` included. No allow rule and no hook waives the question, and it has no "always allow" choice: you allow the call once, or the file for the rest of the session.

| What | Paths |
|---|---|
| Environment files | `.env` and `.env.*` anywhere, except `.env.example`, `.env.sample` and `.env.template` |
| Keys | `*.pem`, `*.key`, `id_rsa*`, `id_ed25519*` anywhere |
| Under your home directory | `~/.ssh/**`, `~/.aws/**`, `~/.config/gcloud/**`, `~/.azure/**`, `~/.kube/config`, `~/.docker/config.json`, `~/.netrc`, `~/.npmrc`, `~/.pypirc`, `~/.git-credentials` |
| azazel's own | `~/.azazel/auth.json` and `~/.azazel/secrets.json` (wherever `AZAZEL_HOME` puts them) and `~/.azazel/.env` |
| Yours | Every pattern in `permissions.secret_paths`, written like the path of a rule |

```toml
[permissions]
secret_paths = ["config/prod.yaml", "vault/", "*.kdbx", "~/.config/op/**"]
```

What counts as using one:

- `read`, `write`, `edit`, `lsp` and `ast_grep` on the file, and `grep` or `glob` whose `path` is the file or a
  directory of secrets (`~/.ssh`).
- A `shell` command with a word that names one:
  - `cat .env`, `type .env`, `less ~/.ssh/id_ed25519`, `cp server.pem /tmp`, `scp deploy.key host:`,
    `base64 $HOME/.aws/credentials`, `curl -d @.env …`, `--data=@tls.key`, and redirections such as
    `grep KEY < .env`.
  - Scripts given to `sh -c` are read too.
  - `$HOME`, `${HOME}`, `%USERPROFILE%` and `$env:USERPROFILE` count as `~`; a web address names no file.
  - A command line that cannot be parsed is split at white space and checked word by word.
- Each call a Luau `eval` script makes, like any other call.

A `grep` over a directory does not ask: it passes the secret files by and ends with `[2 secret files were not searched; name one as `path` to search it]`. Once you allow a file for the session, searches include it.

[`request_secret`](tools.md#request_secret) writes such a file without this question: its form shows the file
and is the approval, in every mode, `bypass` included. It is refused, before the form, by what would refuse a
write there: a `deny` rule for `write`, `edit`, `read` or `request_secret` on the path, plan mode, an agent
without write tools, the paths an agent's `tools` entries limit it to, and a [protected path](#protected-paths).
A file outside the working directories is not refused: the form shows its full path with a warning, and filling
it in approves it. An `ask` rule adds no question before the form; a `permission_request` hook does run for it
and can deny it.

Tools of MCP servers are not covered: a file server reads what its own configuration lets it read. Use `deny` rules on its tools to bound it.

With nobody to ask (print mode, `azazel goal`) the call is refused:

```text
`.env` is a secret file; using it needs the user's confirmation and nobody is here to give it
```

`/forget-approvals` takes back the files allowed for the session. A command that both destroys work and names a secret file can only be allowed once.

## Destructive commands

Some commands destroy work that no checkpoint or `git` history brings back, or run code nobody has read. A `shell` call that contains one is asked about in every mode but `bypass`, `auto` included, and no allow rule or hook waives the question. The prompt names the risk and has no "always allow" choice.

| Command | Why |
|---|---|
| `rm -r` on `/`, `~`, `..`, or a path outside the project and its extra directories | Deletes a directory tree outside the project |
| `Remove-Item -Recurse` (also as `ri`, `rm`, `del`, `erase`, `rd`, `rmdir`, with `-r` or `-rec`), `rd /s`, `rmdir /s`, `del /s` on the same targets as `rm -r` | The Windows forms of `rm -r` |
| `format <drive>:`, `diskpart` | Formats a drive or changes its partitions |
| `vssadmin delete shadows` | Deletes the copies Windows restores files from |
| `bcdedit /set`, `bcdedit /delete` and its other switches that change something | Changes how the machine boots |
| `git reset --hard` | Discards uncommitted changes |
| `git clean -f` | Deletes untracked files |
| `git checkout -- .`, `git checkout .`, `git restore .` | Discards uncommitted changes |
| `git branch -D` (or `-d --force`) | Deletes a branch that is not merged |
| `git stash drop`, `git stash clear` | Deletes stashed changes |
| `dd of=/dev/...` | Writes over a device |
| `mkfs`, `mkfs.<type>` | Formats a file system |
| `chmod -R`, `chown -R` on `/` or `~` | Changes permissions or owners of everything |
| `terraform destroy`, `terraform apply -destroy` | Destroys managed infrastructure |
| `kubectl delete namespace` | Deletes a namespace and everything in it |
| `docker system prune -a` | Removes every unused image, container and network |
| `drop database` in a `psql` or `mysql` `-c`/`-e` argument | Drops a database |
| `curl`, `wget`, `iwr` or `irm` piped into `sh`, `bash`, `zsh`, `iex`, `pwsh`, `python` or another interpreter; `bash <(curl …)`, `sh -c "$(curl …)"`, `eval "$(curl …)"`, `iex (irm …)` | Runs what it downloads without anyone having read it |

The check looks at the parsed command words, so it finds these inside pipelines, `&&` lists, subshells and `sh -c` scripts, and it is not fooled by a command that merely mentions one (`echo git reset --hard`). Scripts handed to `cmd /c` and `powershell -Command` are read too.

`rm -r` inside the project, for example `rm -r target/tmp`, is ordinary work. A download that is saved (`curl -o install.sh …`) or read as data (`curl … | jq .`, `curl … | python -m json.tool`, `curl … | bash process.sh`) is ordinary too: only an interpreter that takes its program from the pipe counts. A command line that cannot be parsed is split roughly and checked the same way.

### Folders that are never deleted

A recursive delete (any of the `rm -r` and Windows forms above) is refused in every mode, `bypass` and `destructive = "allow"` included, when its target is:

- a drive or file system root;
- your home folder, everything directly in it (`~/*`), or a folder that holds it;
- a system folder (`/etc`, `/usr`, `/bin`, `/sbin`, `/lib`, `/boot`, `/var`, `/System`, `/Library`, the Windows folder, Program Files) or everything directly in it (`/etc/*`); a single folder further down, such as `/var/tmp/x`, is not refused;
- `~/.ssh`, `~/.gnupg`, `~/.aws`, `~/.kube`, `~/.docker`, or anything inside them.

A link is judged by where it leads, except that `rm -r link` in a POSIX shell, which removes only the link, is judged by the link itself (`rm -r link/` follows it). `Remove-Item` and `rd` are always taken to follow a link.

The message names the path. If it really has to go, run the command yourself, outside azazel. No rule or hook lifts this. It guards against mistakes, not against someone who hides a command: a path built at run time, or one reached by a `cd` earlier in the same line, is not seen.

```toml
[permissions]
destructive = "ask"     # ask (default), allow or deny
```

| Value | Effect |
|---|---|
| `ask` | You are asked, whatever the mode and the allow rules say; `bypass` mode runs the command, except where the delete floor refuses it |
| `allow` | No extra question: the mode and rules decide as for any other command |
| `deny` | The call is refused and the model is told why, in `bypass` mode too |

With nobody to ask (print mode, `azazel goal`) `ask` refuses the call:

```text
this command discards uncommitted changes (git reset --hard); it needs the user's confirmation and nobody is here to give it (`[permissions] destructive = "allow"` runs such commands unattended)
```

Deny rules and plan mode still come first: a deny rule refuses the command outright, and plan mode refuses every command.

## The approval prompt

The prompt is titled `<agent> wants to use <tool>` and shows the commands, path or host involved.

| Choice | Effect |
|---|---|
| `Allow once` | This call only |
| `Allow this session` | Allows it, and everything the rule shown under `Always allow` covers, until azazel exits. Nothing is written to a file; the rule is listed by `/permissions` as a session rule and `/forget-approvals` takes it back |
| `Always allow <rule>` | Allows it and appends the rule to `permissions.allow` in `<project>/.azazel/config.local.toml` |
| `Deny` | The model is told the user denied the call |
| `Deny and say why` | As `Deny`, with your text passed to the model |

`Esc` denies. The selection starts on `Allow once`, except for a destructive command, where it starts on `Deny` and
neither `Allow this session` nor `Always allow` is offered. For a [secret file](#secret-files) `Allow this session`
allows that file until azazel exits, and `Always allow` is not offered.

The suggested rule is narrow: `shell(cargo test:*)` for a single command with a subcommand, `edit(src/**)` for a
file's directory, `web_fetch(domain:<host>)` for a host, `screen(click)` for a `screen` action (`screen({steps,click,elements})` for a call with several), the bare tool name for other tools. When no single rule
covers the call (a pipeline of several commands, for example) neither of the two choices that need a rule is
offered.

Sub-agents use the same prompt; the roster shows `waiting for your approval` beside the agent until you answer.

`/permissions` lists the current mode and every rule in effect with its kind and source: this session, a config
file path, or `environment or command line`. In the list:

- `d` removes the selected rule when it was added in this session or remembered with "always allow" (it leaves
  `config.local.toml` too). A rule from another config file is shown with the file to edit.
- `a` adds a rule typed as `allow shell(cargo test:*)` (`allow`, `ask` or `deny`). An `allow` rule can be kept
  for this session or saved for the project; `ask` and `deny` rules added here last until azazel exits.
- `/permissions add <kind> <rule>` adds a session rule without opening the list.

`/forget-approvals` drops every remembered approval and every rule added in this session, and says how many.

## Sub-agents never push

The lead pushes when you ask it to; its system prompt tells it to push only then. Sub-agents never push: two layers enforce it, in every mode, `bypass` included, and no rule or hook can lift them.

**Command analysis.** A sub-agent's `shell` call is refused when any of its commands is:

- `git push` or `git send-pack` (with or without options such as `-C dir` before the subcommand);
- `jj git push`, `hg push`;
- `gh pr create`, `gh pr merge`, `gh release create`, or `gh repo create --push`.

A command line that could not be parsed is refused when it contains `git … push` or `git … send-pack` within one command. The model receives:

```text
sub-agents never push. Report that the work is ready; the lead or the user pushes it.
```

**Environment.** Every process started on a sub-agent's behalf, and every process no single agent starts (command
hooks, verify commands, `azazel.exec` in Luau extensions), runs with `GIT_TERMINAL_PROMPT=0` and extra git
configuration. It is passed through `GIT_CONFIG_COUNT` / `GIT_CONFIG_KEY_<n>` / `GIT_CONFIG_VALUE_<n>` and rewrites
the push URL of `https://`, `http://`, `ssh://`, `git://`, `git@` and `file://` remotes to
`azazel-push-blocked://denied/`.

A push started indirectly, by a script or a package manager, therefore fails at the transport with `azazel-push-blocked` in git's error. Fetching and pulling are not affected.

Commands you type yourself with the `!` prefix in the TUI (`!git push`) run in your shell outside the gate and without this environment.

## No killing azazel by name

Your own azazel sessions are processes named `azazel`, so a command that ends processes by a name that can match it, or that ends every process, would end them and every agent in them. The kill guard refuses such a command for every agent, the lead included, in every mode, `bypass` included; no allow rule or hook lifts it. It has its own reader, which works the same for bash, PowerShell and `cmd`.

The reader takes in:

- statements (cut at `;`, `&`, `&&`, `||` and line ends) and pipelines (`|`, `|&`);
- `$( )` and backtick substitutions;
- `( )` and `{ }` groups: a `{` glued to a word opens a block, as in `%{ }` and `try{ }`, except `{}` and `-I{}`,
  which are words;
- the script of `bash -c`, `sh -c`, `eval`, `cmd /c`, `pwsh -Command` and `powershell -Command`.

A line that ends in `\` or a PowerShell backtick, or that ends in `|`, `&&` or `||`, goes on in the next line. A heredoc body is text, unless a shell is named on the same line as the `<<` (`bash <<EOF`, `sh`, `pwsh`, `powershell`, `cmd`); `<<<` is a here-string, whose word is read as a command's argument. Text in single quotes is text; text in double quotes is read for `$( )`. After a `#` that starts a word, quotes are plain characters to the end of the line, and the line is still read, as `cmd` has no comments.

The reader sees through `sudo`, `env`, `xargs`, `timeout`, `nice`, `exec`, `winpty` and `start`. A variable in front of a command or between a wrapper and its command is skipped (`$SUDO pkill azazel`, `sudo $OPTS pkill azazel`).

A variable (`$SHELL`, `${SHELL:-sh}`) or a leading `$(...)` or backtick substitution followed by options including
`-c` may be a shell (`$SHELL -l -c 'pkill azazel'`, `sudo $SHELL -c ...`). A variable or substitution after `timeout` is read both ways, as its duration and as the command, unless the next word starts like a program name (a letter other than `inf`, `/`, `~` or `_`); each `timeout` of a chain is read on its own.

Limits:

- A chain that needs more than 32 wrapper readings, or one statement needing more than 200 extra readings (a second
  reading of one command, or a variable read as a shell), is refused with its own message.
- A variable that holds a shell is only recognised before a `-c` option, so `$SHELL script.sh` is not read.
- A variable that holds the kill command itself and is not followed by a name azazel can match is not read.

A command is refused for its name when it is, or feeds a command that ends processes with a list made in the same statement or kept in a variable (`$p = Get-Process azazel; $p | Stop-Process`):

- `taskkill` with `/IM`, `-IM` or `//IM` naming `azazel`, `azazel.exe` or a wildcard that can match it (`az*`, `a*`, `*`), or `/FI "IMAGENAME eq azazel.exe"`; or with a `/PID` that is not a number written out (`taskkill /PID $_.Id`, `xargs taskkill //PID` after `tasklist | grep azazel`);
- `pkill` or `killall` with a pattern that matches `azazel`;
- `Stop-Process -Name` or `-ProcessName` (or `spps`, `kill -Name`) with such a name, `Get-Process azazel* | Stop-Process`, the same with `Get-CimInstance` or `Where-Object` filters, and `.Kill()`;
- `kill $(pgrep azazel)`, `pgrep azazel | xargs kill`, `ps aux | awk '/azazel/ {print $2}' | xargs kill`, `wmic process where name='azazel.exe' delete`, and `Invoke-CimMethod -MethodName Terminate` on a process query for that name.

A command that ends every process is refused with its own message:

- `Get-Process | Stop-Process`, `Get-Process | % { $_.Kill() }`, `ps | Stop-Process`, `(Get-Process) | Stop-Process`
  and `foreach ($p in Get-Process) { $p.Kill() }`;
- `Get-CimInstance Win32_Process | Invoke-CimMethod -MethodName Terminate` and `wmic process delete`;
- `taskkill /F /FI "STATUS eq running"` (a filter with no `/PID`, `/IM` or `IMAGENAME eq`);
- `kill -9 -1`, `kill -- -1`, `pkill -u $USER` and `killall -u x` (a name narrows both; `-P`, `-g`, `-t` or `-s`
  narrow `pkill` only, as `killall -s` is a signal);
- `kill -9 $(ps -eo pid=)` and an unfiltered `ps` piped to a killer through `awk '{print $2}'`, `cut`, `tr`,
  `sed 's/…//'` or `xargs` (`ps -eo pid= | xargs kill -9`).

`taskkill /FI "PID eq 1234"` (or `PID eq $pid`) and `/FI "WINDOWTITLE eq <title>"` pick one process and are not refused, unless the title names azazel.

Not refused: killing by id written out (`taskkill /PID 1234`, `kill 1234`, `Stop-Process -Id 42`), `kill $SERVER_PID` (a variable is not provably azazel), other names (`pkill node`, `Get-Process node | Stop-Process`, `taskkill /IM cargo.exe`), a listing in another statement than the kill (`pgrep azazel; kill $SERVER_PID`), and text that only mentions a kill (`echo taskkill /IM azazel.exe`).

It also reads:

- `powershell -EncodedCommand`, `-enc`, `-ec` and `-e` (also `/enc`, `--enc`):
  - The base64 is decoded (UTF-16LE) and the script analysed like any other, together with the rest of the command
    line.
  - What follows `-Command` or `-File` belongs to that script or file, so `pwsh -File build.ps1 -e prod` is not an
    encoded command.
  - A value that cannot be decoded, and an encoded command nested deeper than the guard reads (three levels), is
    refused with its own message (the third one below): pass the script with `-Command` or a script file.
  - `pwsh build.ps1 -e prod` and `pwsh -wd /e build.ps1` are not encoded commands either: the scan stops at the
    first argument that is neither a switch nor a switch's value.
- Bash brace expansion (`pkill {azazel,x}`, `killall azazel{,.exe}`; up to 16 groups and 256 words, and a longer
  expansion counts as a computed name) and globs in a `killall` or `pkill` pattern (`killall azaz?l`).
- A script file a command runs (`bash x.sh`, `bash < x.sh`, `bash -o pipefail x.sh`, `powershell -File x.ps1`,
  `cmd /c x.bat`, `call x.bat`, `. ./x.ps1`, `./x.sh`, `./kill`) when it is a regular file under the working
  directory of the agent that runs the command:
  - Absolute paths, `..`, `~`, UNC paths, devices and pipes are never opened, and with `bash -c` the text is the
    script, not a file.
  - Each file is read once, up to 256 KiB of it, and again when it is reached at a shallower nesting level. Script
    text is read up to 1 MiB per command (programs with NUL bytes cost nothing), and a command that passes that, or a
    file cut short by it, is refused with its own message (the last one below).
  - UTF-8 and UTF-16 (with a byte order mark) are decoded. Lines that are only a `#` comment are blanked in `.sh`,
    `.ps1` and extensionless files (not in `.bat` and `.cmd`, not a line that starts with `#>`, not inside an open
    quote), and a backslash or backtick at the end of a comment does not join the next line.
  - Options stop at the first positional word (`bash build.sh -c release` runs `build.sh`).
  - Files with NUL bytes (programs) are not read, and a file reached through any link under the directory is not
    opened. The check that the file is a regular file is made on the path and again on the opened handle; a swap for
    a pipe in between could block the open.
  - A file that is missing, outside the directory or unreadable is not refused, since the guard cannot tell what it
    holds.
  - When a script file causes a refusal, the message ends with ` (found in the script file <file>)`, so you can see
    which file to change.
- Process names that are variables (`$n = 'azazel'; Stop-Process -Name $n`, `n=azazel; pkill $n`,
  `taskkill /IM %n%`, `!n!`), also in listings (`Get-Process -Name $n | Stop-Process`, `pgrep $n | xargs kill`) and
  `IMAGENAME` filters, and an unquoted substitution as a name (`pkill $(cat name)`) are refused, as the name may be
  azazel.
- A PID in a variable or a substitution is allowed (`kill $x`, `kill $(cat pidfile)`, `pkill -P $(cat ppid)`,
  `Stop-Process -Id $x`, `taskkill /PID $x`), because an agent legitimately kills the PID it captured. A `$` that
  ends a regex (`pkill -x '^vite$'`) is not a variable.

Like the push guard, it does not read what it cannot see:

- the Python or JavaScript run by the `eval` tool (the shell's own `eval` is read);
- script files outside the working directory or built at run time, and the directory a command changes to first
  (`cd x && bash k.sh`);
- the directory a schedule runs in: what a schedule runs later is scanned as a command line, but its script
  files are looked for under the agent's working directory;
- PIDs passed through files or arrays, and names assembled in a way a variable does not show.

It catches mistakes and is no sandbox.

The model receives, for a name:

```text
this command ends processes by name, and the name can match azazel itself, which would end your session and every agent in it. Kill the process by the PID of the one you started (`taskkill /PID <pid>`, `kill <pid>`, `Stop-Process -Id <pid>`), wait for it to finish, or build into another target dir instead of freeing a locked binary.
```

for every process:

```text
this command ends every process, azazel's among them, which would end your session and every agent in it. Kill the one process you started by its id (`taskkill /PID <pid>`, `kill <pid>`, `Stop-Process -Id <pid>`).
```

for an encoded PowerShell command that cannot be read:

```text
this command carries an encoded PowerShell script that cannot be read, and it could end azazel itself. Pass the script with -Command or in a script file instead.
```

for a command with more wrapper readings than the guard follows:

```text
this command has too many wrapper readings (stacked `timeout`, `sudo`, `env` or nested shells with variables) for the kill guard to follow, and it could end azazel itself. Simplify the command.
```

and for a command that runs more than 1 MiB of script text:

```text
this command runs more than 1 MiB of script text (files it names, read once per nesting level), which is more than the kill guard reads per command, and it could end azazel itself. Run the scripts in separate commands.
```

## Plan mode

In `plan` mode the agent is told to investigate with read-only tools and the web, write a plan to `.azazel/plans/<short-name>.md` (what changes, in which files, in what order, how it is verified), and call the `plan_submit` tool with that path. A sub-agent held to plan mode reads the web without asking when the session is in `auto` or `bypass` mode. Anything else that is not a read returns:

```text
plan mode: only read-only tools are available. Write the plan to a file under .azazel/plans/ and call plan_submit.
```

`plan_submit` shows the plan in the transcript and asks:

| Choice | Effect |
|---|---|
| `Approve and run` | A session in `plan` mode goes to `accept-edits`; the agent is told `approved; implement the plan`. A session in another mode keeps it: the plan came from an agent whose definition keeps it in plan mode |
| `Revise` | You type feedback; the agent revises the plan and submits again |

Closing the review without choosing leaves the mode unchanged and tells the agent to ask what you want changed.

```sh
azazel --mode plan            # start a session in plan mode
```

## Headless behaviour

In print mode (`-p`) and `azazel goal` nobody can answer a prompt. A call that would ask is refused instead, and the model sees:

```text
permission required for <tool>: re-run with --mode auto or add an allow rule
```

Choose the mode and rules up front:

```sh
azazel -p "fix the failing test" --mode accept-edits
azazel goal "make cargo test pass" --mode auto
```

`auto` still refuses what a guard would ask about, since nobody is there to answer: a write to a protected path, a secret file, a destructive command. `--mode bypass` runs those too.

A project's own `permissions.allow` counts only if the project is trusted; pass `--trust` for a run in a project you have not trusted interactively. `plan_submit` without a user returns the plan's path and tells the agent to stop and summarise the plan.

`azazel rpc` is not headless in this sense: prompts are sent to the client as `approval_request` events and answered with `approval_response` (`allow`, `session`, `always`, `deny`). See [rpc](rpc.md).

## Secrets in tool results

```toml
[tools]
redact_output = true    # default false
```

With this on, the text of every tool result passes the same detector that hides secrets in what the terminal UI shows (`[tui] redact`, see [tui](tui.md)) before the model and the session file get it: API keys, tokens, `KEY=value` assignments and private key blocks are replaced by `[redacted:<kind>]`. The diff kept with an edit is cleaned the same way, and the tool card says `2 secrets redacted`. The file on disk is not changed, and the model works with the placeholders: it cannot copy a value it never saw. Leave it off when the agent has to handle the values themselves.
