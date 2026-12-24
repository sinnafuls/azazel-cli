# Hooks

A hook runs at a fixed point of a session: before a tool call, when you submit a prompt, when the agent is about
to stop. It can block the event, rewrite a tool's input, settle a permission request or add context for the model.
Use hooks for policy and automation that must not depend on the model remembering an instruction.

Hooks are shell commands by default. They can also be HTTP calls, a one-off model check or a verifier agent. For
logic that needs state or new tools, write an [extension](extensions.md) instead.

## Configuration

Hooks live in `config.toml` (see [configuration](configuration.md)) as arrays of tables, one array per event:

```toml
[[hooks.pre_tool_use]]
matcher = "shell"                    # regex on the tool name
if = "shell(git commit:*)"           # optional permission-rule prefilter
command = "\"$AZAZEL_PROJECT_DIR/scripts/check-commit.sh\""
timeout = 30

[[hooks.user_prompt_submit]]
command = "date +'Today is %A, %F.'"
```

Hook arrays concatenate across config layers: hooks from `~/.azazel/config.toml` run first, then the project's,
then `config.local.toml`. An unknown event name or an unknown field is a config error.

| Field | Default | Meaning |
|---|---|---|
| `matcher` | every tool | Regular expression that must match the whole tool name: `shell`, `write\|edit`, `mcp__github__.*`. Empty or `*` matches every tool. Tool events only |
| `if` | none | A permission rule (`tool` or `tool(pattern)`) the call must match: the simple commands of a `shell` call, the `path` of `read`/`write`/`edit`, `domain:<host>` of `http`, `web_fetch` and `web_grep`. Tool events only |
| `type` | `command` | `command`, `http`, `prompt` or `agent` |
| `command` | | Shell command (type `command`) |
| `url`, `headers` | | Endpoint and request headers (type `http`) |
| `prompt` | | Instruction (types `prompt` and `agent`) |
| `model` | `@smol` | Model or role for type `prompt` |
| `timeout` | `60` | Seconds. A command's process tree is killed at the timeout |
| `async` | `false` | `true`: start the hook and do not wait; its result is ignored |
| `once` | `false` | `true`: run at most one time per session |
| `wake` | `false` | With `async = true`: when the hook finishes, give what it printed to the lead agent; see [wake](#hooks-that-report-back-later) |

`request_secret` writes a file, but a matcher or `if` that names `write` or `edit` does not match it: name it
(`write|edit|request_secret`) in a hook that guards what is written.

### Hook types

| Type | What runs | Answer |
|---|---|---|
| `command` | The command, in the resolved shell (see [tools](tools.md)), in the agent's working directory, with the event JSON on stdin | Exit code and stdout, below |
| `http` | `POST` of the event JSON to `url` with `headers` | A 2xx reply whose body is empty or a JSON object with the same fields a command prints |
| `prompt` | One model call with your `prompt` and the event JSON | `{"ok": true}` or `{"ok": false, "reason": "..."}` |
| `agent` | A `verifier` agent (see [team](team.md)) given your `prompt` and the event JSON; it can read files and run commands | The same `{"ok": ...}` object at the end of its report |

## Events

`hook_event_name` is the name the hook receives on stdin.

| Config event | `hook_event_name` | Extra stdin fields | When it blocks |
|---|---|---|---|
| `pre_tool_use` | `PreToolUse` | `tool_name`, `tool_input`, `tool_use_id` | The call is denied and the reason goes to the model. May also rewrite the input or decide about the approval prompt |
| `post_tool_use` | `PostToolUse` | the same plus `tool_response` | The reason is appended to the tool result |
| `post_tool_use_failure` | `PostToolUseFailure` | the same plus `tool_response` | Cannot block |
| `user_prompt_submit` | `UserPromptSubmit` | `prompt` | The prompt is rejected and the reason shown to you |
| `session_start` | `SessionStart` | `source`: `startup`, `resume`, `clear` or `compact` | Cannot block |
| `session_end` | `SessionEnd` | none | Cannot block |
| `stop` | `Stop` | `stop_hook_active` | The lead keeps going, with the reason as a user message wrapped in `<stop-hook>` … `</stop-hook>` |
| `subagent_start` | `SubagentStart` | `agent_type` (the definition name) | The spawn is refused |
| `subagent_stop` | `SubagentStop` | `stop_hook_active`, `agent_transcript_path` | The sub-agent keeps going, with the reason wrapped in `<stop-hook>` as for `stop` |
| `pre_compact` | `PreCompact` | `trigger`: `manual` or `auto` | A manual compaction is cancelled; an automatic one cannot be blocked |
| `post_compact` | `PostCompact` | none | Cannot block |
| `permission_request` | `PermissionRequest` | `tool_name`, `tool_input` | The call is denied. May also allow it without asking you |
| `notification` | `Notification` | `message` | Cannot block. Fires in the terminal UI when something wants your attention |
| `file_changed` | `FileChanged` | `file_path` (absolute), `tool_name`, `tool_input` (`{ "path": ... }`) | Cannot block. Fires after a `write` or `edit` succeeded. `matcher` selects by tool (`write`, `edit`) and `if` by tool and path: `edit(src/**)`, or `*(src/**)` for either tool |
| `config_change` | `ConfigChange` | `source`: `settings` or `reload` | Cannot block. Fires after `/settings` or a reload changed the configuration |
| `worktree_create` | `WorktreeCreate` | `worktree_path`, `agent_id` | Cannot block. Fires when the worktree of an isolated agent was made (see [team](team.md)) |
| `worktree_remove` | `WorktreeRemove` | `worktree_path`, `agent_id` | Cannot block. Fires when that worktree was removed |
| `setup` | `Setup` | `trigger`: `init` or `trust` | Cannot block. Fires when `azazel init` finished, and the first time a project runs trusted |

Every hook also receives `session_id`, `transcript_path`, `cwd`, `agent_id` (`lead` or a sub-agent id) and
`permission_mode` (`plan`, `manual`, `accept-edits`, `auto` or `bypass`: the session's mode, or `plan` for an agent
whose definition keeps it there). `tool_response` is `{ "content": "<text>", "is_error": bool, "details"?: ... }`.

```json
{
  "hook_event_name": "PreToolUse",
  "session_id": "0195...",
  "transcript_path": "/home/me/.azazel/projects/app-1a2b3c4d/sessions/....jsonl",
  "cwd": "/home/me/app",
  "agent_id": "lead",
  "permission_mode": "manual",
  "tool_name": "shell",
  "tool_input": { "command": "git commit -m wip" },
  "tool_use_id": "call_1"
}
```

For a tool call the order is:

1. Deny rules, the git push guard, the kill guard and protected paths. Nothing overrides them.
2. `pre_tool_use` hooks.
3. The permission mode and rules.
4. `permission_request` hooks, only if you would be asked. They also run for `request_secret`, whose form is
   the question.

See [permissions](permissions.md).

## What a command hook returns

| Exit | Stdout | Effect |
|---|---|---|
| 0 | empty | The event proceeds |
| 0 | plain text | The event proceeds. On `user_prompt_submit` and `session_start` the text is added to the prompt as context |
| 0 | JSON (starts with `{`) | The fields below are honoured |
| 2 | ignored | Block, with stderr as the reason |
| other | ignored | Not blocking. You get a warning with stderr |

A hook that times out, prints invalid JSON or (for `http`) gets a non-2xx reply also only warns. Up to 1 MB of each
output stream is kept.

JSON fields:

| Field | Effect |
|---|---|
| `"decision": "block"`, `"reason"` | Block the event |
| `"decision": "approve"` | Same as `permissionDecision: "allow"` |
| `"continue": false`, `"stopReason"` | Block the event, with `stopReason` (or `reason`) as the reason |
| `hookSpecificOutput.permissionDecision` | `deny`: block (reason from `permissionDecisionReason`). `allow`: run the call without asking you. `ask`: do not waive the approval prompt; the permission mode and rules decide as usual. `allow` and `ask` have an effect on `pre_tool_use` and `permission_request` only |
| `hookSpecificOutput.updatedInput` | `pre_tool_use` only: an object that replaces the tool's whole input |
| `hookSpecificOutput.additionalContext` | Text added to the prompt (`user_prompt_submit`, `session_start`) or to the tool result (`post_tool_use`, `post_tool_use_failure`) |

When one answer says several things the strictest wins: `continue: false`, then `deny`, then `block`, then `ask`,
then `allow`.

An `allow` never overrides a deny rule, the push guard, the kill guard, a protected path, a secret file or a
destructive command, and a rewritten input is checked against them again. In `bypass` mode hooks still run and may
still block; `ask` then has no prompt left to keep.

Hooks of one event run in order. The first one that blocks ends the chain. Input rewrites accumulate, each hook
seeing what the previous ones left.

## Examples

Block a tool call with exit code 2:

```bash
#!/usr/bin/env bash
# scripts/check-commit.sh: refuse commits while the tests fail
if ! cargo test --quiet >/dev/null 2>&1; then
  echo "the tests fail; fix them before committing" >&2
  exit 2
fi
```

Rewrite a tool's input (needs `jq`):

```toml
[[hooks.pre_tool_use]]
if = "shell(cargo build:*)"
command = "jq '{hookSpecificOutput: {updatedInput: (.tool_input + {command: (.tool_input.command + \" --locked\")})}}'"
```

Post every file change to a local service without waiting, ask a model about risky commands, and have a verifier
check the work before the lead stops:

```toml
[[hooks.post_tool_use]]
matcher = "write|edit"
type = "http"
url = "http://localhost:8787/azazel"
async = true

[[hooks.pre_tool_use]]
matcher = "shell"
type = "prompt"
prompt = "Refuse commands that delete files outside the project directory."

[[hooks.stop]]
type = "agent"
prompt = "Run the project's tests. The event may proceed only if they pass."
timeout = 600
```

A `stop` hook that blocks makes the agent take another turn and then fires again, this time with `stop_hook_active:
true`. Exit with code 2 (or answer `ok: false`) to keep the agent going; any other non-zero code only warns. Let
the agent stop at some point: after hooks and extension handlers have blocked the same agent's stop `[limits] stop_hook_retries` times (3 by
default, `0` is no cap) in a row, the agent stops anyway and the user sees a warning with the last reason. The count
starts again with the next prompt.

Format a file whenever an agent changed it, and install dependencies once when the project is set up:

```toml
[[hooks.file_changed]]
if = "*(**/*.rs)"            # any tool, Rust files only
command = "jq -r .file_path | xargs rustfmt --edition 2024"

[[hooks.setup]]
command = "npm ci"
timeout = 600
```

## Hooks that report back later

An `async` hook is not waited for, so normally its result is lost. With `wake = true` its output goes to the lead
agent when it finishes: what it printed (or `additionalContext`, or the reason when it exits 2), wrapped in
`<hook-result event="...">`. While the lead is working the text arrives as a steer message before its next request;
when the lead is idle it starts a new run. A hook that prints nothing wakes nobody.

```toml
[[hooks.post_tool_use]]
matcher = "write|edit"
command = "cargo clippy --quiet 2>&1 | tail -20"
async = true
wake = true
timeout = 300
```

`wake` without `async` is a mistake and the hook is not loaded: a hook that is waited for answers directly.

`once = true` suits hooks that should not repeat, such as a reminder on the first `stop` of a session or a one-time
check before the first tool call. The count starts over when another session is opened.

## Seeing what is configured

`/hooks` lists every loaded hook by event: what it runs, its matcher and `if`, its options, the file it comes from
(or the skill), and how its last run ended and how long it took (`ok`, `blocked: <reason>`, `failed: <why>`,
`allowed`, `asked`). Hooks that are loaded but will not run are marked with the reason: hooks switched off for the
run (`--no-hooks`), or project hooks in a project that is not trusted.

## Environment

Command hooks inherit your environment plus:

| Variable | Value |
|---|---|
| `AZAZEL_PROJECT_DIR` | The project root |
| `AZAZEL_SESSION_ID` | The session id |
| `AZAZEL_HOOK_EVENT` | The config event name, for example `pre_tool_use` |
| `AZAZEL_HOOKS_DISABLED` | `1` |
| `CLAUDE_PROJECT_DIR` | The project root, when `[compat] claude` is true |

Like every process started for an agent, a hook cannot push to a git remote.

`AZAZEL_HOOKS_DISABLED` is the recursion guard. When it is set in the environment Azazel starts with, no hooks are
loaded at all. Hooks run with it set, so an `azazel -p ...` started from a hook runs without hooks. You can set it
yourself to start one session without hooks:

```bash
AZAZEL_HOOKS_DISABLED=1 azazel
```

An `agent` hook does not fire for events caused by the verifier it started.

## Hooks carried by skills

A skill can bring hooks in its `SKILL.md` frontmatter. They become active the first time the skill is used in a
session and stay active until the session ends. See [skills and commands](skills-and-commands.md).

```yaml
hooks:
  Stop:
    - hooks:
        - type: command
          command: "$AZAZEL_SKILL_DIR/check.sh"
          timeout: 30
  PreToolUse:
    - matcher: Bash
      hooks:
        - type: command
          command: "$AZAZEL_SKILL_DIR/guard.sh"
```

They differ from config hooks in four ways:

- Events are named as in `hook_event_name` (`PreToolUse`, `Stop`, ...). Only `command` hooks are accepted, and of
  the options only `timeout` and `once` are understood.
- `matcher` and the `tool_name` on stdin use Claude-style names for built-in tools: `Bash` (`shell`), `Read`,
  `Write`, `Edit`, `Glob`, `Grep`, `WebFetch` (`web_fetch`), `WebSearch` (`web_search`), `Task` (`task`). Other
  tools keep their own names.
- The environment adds `AZAZEL_SKILL_DIR` and `CLAUDE_SKILL_DIR` (the directory holding `SKILL.md`) and, for
  skills of a package, `CLAUDE_PLUGIN_ROOT`.
- They run after the config hooks of the same event.

## Trust

Hooks run commands on your machine, so where they come from matters:

| Source | Runs |
|---|---|
| `~/.azazel/config.toml` | Always |
| `<project>/.azazel/config.toml`, `config.local.toml` | Only when the project is trusted. Otherwise the `hooks` table is skipped, and the start-up notice and `azazel doctor` say so |
| Skills in the project (`.azazel/skills`, `.claude/skills`, `.agents/skills`) | Only when the project is trusted |
| Skills of a [package](packages.md) | Only when you enabled the package's code at install |

Headless runs (`-p`, `goal`, `rpc`) use the recorded trust decision; pass `--trust` to trust the project for one
run.

Next: [Extensions](extensions.md) for logic a command line cannot express.
