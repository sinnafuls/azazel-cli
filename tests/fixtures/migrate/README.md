# Migration fixtures

Small, made-up homes of the harnesses `azazel migrate` reads, one per source: `<source>/home` is
a user's home directory, `<source>/project` a project where the source keeps files of its own.
Nothing here was copied from a real installation: names, paths, keys (`test-key-...`) and
conversations are invented. The SQLite stores of omp (`agent.db`, the mnemopi banks) are
created by the tests that need them.

The shapes follow each harness's own description of its files:

| Source | Shapes taken from |
|---|---|
| pi | `docs/session-format.md`, `docs/message-types.md`, `docs/settings.md`, `docs/models-configuration.md`, `docs/prompt-templates.md`, `docs/skills.md`, `docs/mcp.md` of the pi coding agent (github.com/badlogic/pi-mono, `packages/coding-agent`) |
| omp | `docs/session.md`, `docs/settings.md`, `docs/models.md`, `docs/mcp-config.md`, `docs/slash-command-internals.md`, `docs/task-agent-discovery.md`, `docs/rulebook-matching-pipeline.md`, `docs/blob-artifact-architecture.md` and `src/session/session-entries.ts` of oh-my-pi (github.com/can1357/oh-my-pi) |
| jcode | The serde types of `jcode-session-types`, `jcode-message-types`, `jcode-config-types` and `jcode-memory-types`, and `docs/SYSTEM_PROMPT_CONFIG.md` (github.com/1jehuang/jcode) |
| Claude Code | The settings, memory, sub-agent, slash-command and MCP pages of code.claude.com/docs, and the transcript lines Claude Code writes under `~/.claude/projects` |
| Kimi CLI | The files Kimi CLI writes under `~/.kimi` (github.com/MoonshotAI/kimi-cli) |
| Mistral Vibe | The files and session stores Mistral Vibe writes under `~/.vibe` (github.com/mistralai/mistral-vibe) |
| DeepSeek TUI (CodeWhale) | The files DeepSeek TUI writes under `~/.codewhale` and `~/.deepseek` (github.com/codewhale-hq/Codewhale) |
| Cursor, VS Code, Windsurf, Claude Desktop | The MCP pages of their documentation |
| Codex CLI | `docs/config.md` and the `RolloutLine`, `SessionMeta`, `ResponseItem` and `EventMsg` types of `codex-rs/protocol` (github.com/openai/codex), and the custom-prompts and config-reference pages of its documentation |
| Hermes | `persistence/sqlite/_schema_ddl.py`, `hermes_cli/config_defaults.py` and the memory and MCP tools of Hermes Agent (github.com/NousResearch/hermes-agent); its `state.db` is created by the test that needs it |
| OpenCode | The config, credential and session schemas of `packages/core` and `packages/schema` (github.com/anomalyco/opencode), the JSON storage of its earlier releases included; its database is created by the test that needs it |
| Continue | The YAML schemas of `packages/config-yaml`, and the paths, session types and prompt and rule loaders of `core` and `extensions/cli` (github.com/continuedev/continue) |
| Crush | The configuration loader, the database migrations and the message types of `internal/config`, `internal/db` and `internal/message` (github.com/charmbracelet/crush); its database is created by the test that needs it |
| Goose | The paths, configuration, recipe, memory and session code of `crates/goose` and its message types (github.com/block/goose); its database is created by the test that needs it |
