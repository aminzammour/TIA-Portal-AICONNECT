# Client configurations for tia-mcp

`tia-mcp` is a stdio MCP server: the client starts it as a child process and speaks MCP JSON-RPC
over its stdin/stdout (one JSON object per line). Logs go to stderr only.

## The easy way: `tia-mcp setup`

```powershell
<TIA_MCP_EXE> setup --client claude-code     # or cursor | vscode | codex | gemini | opencode | print
```

`setup` checks the machine (TIA installed, "Siemens TIA Openness" group, worker, Openness AllowList,
PLCSIM Advanced), installs the worker shipped next to `tia-mcp.exe` into
`%LOCALAPPDATA%\tia-mcp\workers\<Ver>\` and writes the client configuration below with the absolute path of the
`tia-mcp.exe` you ran (merge: other servers and keys stay; `<file>.bak` is kept before a change; an identical entry
is not rewritten; a JSON file with comments is not rewritten and the entry is printed instead, except OpenCode's
JSONC files, which are edited in place keeping comments). In an interactive
terminal it opens the Windows folder dialog to choose the projects folder(s) the agent may open (ADR-0017).
It never elevates: fixes that need an administrator are printed as commands.

| Option | Meaning |
|---|---|
| `--client <x>` | `claude-code`, `cursor`, `vscode`, `codex`, `gemini`, `opencode`, or `print` (only print every snippet) |
| `--scope project\|user` | project folder (`--dir`, default: current directory) or your profile; default project (codex: user) |
| `--mode readonly\|edit\|online` | written into YOUR `%LOCALAPPDATA%\tia-mcp\config.toml` (not the entry), followed live by running servers (ADR-0029) |
| `--allowed-target <t>` | online target added to config.toml: `plcsim:<instance>` or `device:<ip>/<pn_name>` (repeatable; never removes one) |
| `--keep-args` | leave `--mode` / `--edit-strategy` / `--allowed-target` already in the entry there (default: moved into config.toml, diff printed) |
| `--edit-strategy direct\|copy` | written into config.toml (read at server start): working copy instead of direct edits (default `direct`; ADR-0020) |
| `--allowed-root <dir>` | projects folder(s) (repeatable); skips the folder dialog |
| `--change-folder` | only re-choose the projects folder(s) in the dialog and update the entry |
| `--tia-version V21` | force a version (default: highest installed one that has a worker) |
| `--no-gui`, `--json` | no folder dialog; `--json` = machine-readable output |
| `--no-install`, `--update-host` | skip the worker copy; replace a differing installed worker host (new Openness approval) |

Settings already in the entry (mode, version, folders) are kept unless you pass a flag. Exit code 0 unless a check
failed.

| Client | File written | Scope |
|---|---|---|
| Claude Code | `.mcp.json` (project) | user scope: prints `claude mcp add tia --scope user -- <TIA_MCP_EXE>` |
| Cursor | `.cursor/mcp.json` / `~/.cursor/mcp.json` | project / user |
| VS Code | `.vscode/mcp.json` | user scope: prints `code --add-mcp '{...}'` |
| Codex CLI | `~/.codex/config.toml` (or `$CODEX_HOME`) | user |
| Gemini CLI | `.gemini/settings.json` / `~/.gemini/settings.json` | project / user |
| OpenCode | `opencode.json(c)` (or `.opencode/opencode.json(c)`) / `~/.config/opencode/opencode.json(c)` | project / user |

## Minimal configuration by hand

The only required value is the path of `tia-mcp.exe` (`<TIA_MCP_EXE>`, e.g. `C:/Tools/tia-mcp/tia-mcp.exe`;
forward slashes avoid JSON escaping). Without arguments the server:
- finds the worker itself: `%LOCALAPPDATA%\tia-mcp\workers\<Ver>\Worker.<Ver>.exe` (installed by `setup`), else
  `workers\<Ver>\` next to `tia-mcp.exe`, for the highest installed TIA version that has a worker;
- allows projects under `%USERPROFILE%\Documents\Automation` (plus its data and working-copy folders);
- runs in `readonly` mode.

Optional flags (see `docs/mcp-design.md`): `--mode readonly|edit|online` (the agent cannot change it; a flag fixes the
mode against config.toml, without it the server follows config.toml and the person can switch it live, ADR-0029),
`--edit-strategy direct|copy` (default direct: writes on the open project, one TIA undo step per call; copy: working
copy, ADR-0020), `--backup-threshold <n>` (default 10), `--keep-backups <n>` (default 5),
`--allowed-root <dir>` (repeatable; replaces the default folder), `--tia-version V21`, `--worker <exe>` (explicit
worker) or `--fake [--fake-arg <flag>]...` (test double, `tia-fake-worker.exe` next to `tia-mcp.exe` or named by
`TIA_MCP_FAKE_WORKER`), `--data-dir <dir>` (default `%LOCALAPPDATA%/tia-mcp`; `audit.jsonl` and session exports).
Environment fallbacks: `TIA_MCP_MODE`, `TIA_MCP_EDIT_STRATEGY`, `TIA_MCP_BACKUP_THRESHOLD`, `TIA_MCP_KEEP_BACKUPS`, `TIA_MCP_WORKER`, `TIA_MCP_TIA_VERSION`, `TIA_MCP_DATA_DIR`,
`TIA_MCP_ALLOWED_TARGETS`, `TIA_MCP_LOG` (log filter, default `info`).

Some TIA operations (open, compile) can take minutes: raise the client's tool timeout where the client allows it
(shown below).

## Claude Code

Project-scoped `.mcp.json` at the repository root (file: [claude-code.mcp.json](claude-code.mcp.json)):

```json
{
  "mcpServers": {
    "tia": { "type": "stdio", "command": "<TIA_MCP_EXE>", "args": [] }
  }
}
```

Or from the command line:

```powershell
claude mcp add tia --scope project -- "<TIA_MCP_EXE>"
```

`MCP_TOOL_TIMEOUT` (milliseconds) raises Claude Code's tool timeout, e.g. `$env:MCP_TOOL_TIMEOUT = 1800000`.

## Cursor

`.cursor/mcp.json` in the project (or `~/.cursor/mcp.json` globally) (file: [cursor.mcp.json](cursor.mcp.json)):

```json
{
  "mcpServers": {
    "tia": { "command": "<TIA_MCP_EXE>", "args": [] }
  }
}
```

## VS Code (GitHub Copilot agent mode)

`.vscode/mcp.json` (file: [vscode.mcp.json](vscode.mcp.json)):

```json
{
  "servers": {
    "tia": { "type": "stdio", "command": "<TIA_MCP_EXE>", "args": [] }
  }
}
```

## Codex CLI

`~/.codex/config.toml` (file: [codex.config.toml](codex.config.toml)):

```toml
[mcp_servers.tia]
command = "<TIA_MCP_EXE>"
args = []
startup_timeout_sec = 30
tool_timeout_sec = 1800
```

## Gemini CLI

`~/.gemini/settings.json` or `.gemini/settings.json` in the project (file: [gemini.settings.json](gemini.settings.json)):

```json
{
  "mcpServers": {
    "tia": { "command": "<TIA_MCP_EXE>", "args": [], "timeout": 1800000 }
  }
}
```

## OpenCode

`opencode.json` or `opencode.jsonc` in the project folder (also inside `.opencode/`), or for every project
`~/.config/opencode/opencode.json(c)` (file: [opencode.json](opencode.json)). On Windows setup uses
`%USERPROFILE%\.config\opencode\`: OpenCode's documentation names `~/.config/opencode/` and does not state the Windows
path explicitly; setup does not follow `XDG_CONFIG_HOME` or `OPENCODE_CONFIG` (use `--scope project` or edit that
file by hand with the snippet).

```json
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "servers": {
      "tia": {
        "type": "local",
        "command": ["<TIA_MCP_EXE>"],
        "timeout": { "startup": 60000, "execution": 1800000 }
      }
    }
  }
}
```

- OpenCode has no separate `args`: the arguments follow the executable in the `command` array
  (`["<TIA_MCP_EXE>", "--tia-version", "V21"]`). Variables go in `"environment": { "NAME": "value" }`; a server is
  switched off with `"disabled": true` (not `enabled`).
- Timeouts (milliseconds) per server: OpenCode's defaults are `startup` 30 s, `catalog` 30 s, `execution` 12 h.
  Setup writes `startup` 60000 (the first start of the server and its worker can take longer than 30 s) and
  `execution` 1800000 (opening or compiling a project in TIA Portal can take minutes; 30 min bounds a call that hangs).
  Values you already set in the entry are kept; `mcp.timeout` (all servers) is not touched.
- Which file: the one that already defines `tia`; else an existing `opencode.jsonc` / `opencode.json` of the folder
  (then `.opencode/`); else a new `opencode.json` in the folder.
- The files may be JSONC (comments, trailing commas). Setup edits only the values of the `tia` entry in place
  (`type`, `command`, missing timeouts), so comments, formatting and every other key stay; the result is parsed
  again and nothing is written if it would differ from the intended entry. `<file>.bak` is kept before a change.
  An entry in the older layout `"mcp": { "tia": ... }` (without `servers`), a `command` that is a single string, or a
  file that does not parse is not changed: setup says why and prints the snippet.
- `--mode` / `--edit-strategy` / `--allowed-target` found in `command` move into `config.toml` like for the other
  clients (ADR-0029); every other argument stays.
- Precedence: a project file replaces the user entry of the same name entirely (no key-by-key merge), and
  `.opencode/` wins over the folder's own file. Setup warns when another of these files also defines `tia`.
- Check: `opencode mcp list` must show `tia` connected; in the TUI, `/mcps`.

## Generic stdio

Any MCP client that can launch a process works:

```text
<TIA_MCP_EXE> [--mode readonly|edit|online] [--edit-strategy direct|copy] [--allowed-root <PROJECTS_DIR>]...
```

Minimal session (each line is one message on stdin; responses come back one per line on stdout):

```json
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"my-client","version":"1.0"}}}
{"jsonrpc":"2.0","method":"notifications/initialized","params":{}}
{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"tia_server","arguments":{"action":"list_actions"}}}
```

Every `tools/call` result carries the envelope `{ok, data|error, warnings, diagnostics, next_hints, meta}`
in `structuredContent` and, serialized, as the single text content; `isError` is `!ok`. Exports are
MCP resources `tia://exports/<id>` (`resources/list`, `resources/read`).

The generic path is exercised by `scripts/mcp-e2e.ps1 tests/scenarios/smoke.yaml` (AC-005), which
drives `tia-mcp --fake` with exactly this newline-delimited JSON-RPC.
