# TIA-Portal-AICONNECT

**Let your AI coding agent work inside Siemens TIA Portal.**

[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
![TIA Portal V21](https://img.shields.io/badge/TIA%20Portal-V21-009999)
![Platform: Windows x64](https://img.shields.io/badge/platform-Windows%20x64-lightgrey)
![Status: beta](https://img.shields.io/badge/status-beta-orange)

TIA-Portal-AICONNECT (`tia-mcp`) is an [MCP](https://modelcontextprotocol.io) server for **Siemens TIA Portal**,
built on the official **TIA Portal Openness** API. It lets a coding agent such as Claude Code, Cursor,
VS Code Copilot, Codex CLI, Gemini CLI or OpenCode **read, analyze, write, compile and verify** PLC programs, tags,
data types, hardware and more, in the TIA Portal project you have open.

It is **safe by default**. The agent starts read-only. You decide when it may change the project or go online,
and every change is one undo step in TIA Portal.

> Independent open-source project, not affiliated with or endorsed by Siemens AG. See [Disclaimer](#disclaimer).

---

## What you can ask

```text
"Open C:\Users\me\Documents\Automation\Plant\Plant.ap21 and explain what FB_Motor does."
"Find every place where the tag Conveyor_Run is written, and tell me if two networks fight over it."
"Lint the program for logic bugs only, then compare the LineA blocks with their LineB twins."
"Add a start/stop latch for Pump_2 in FC_Pumps, network 4, in LAD, then compile."
"Create 40 tags for the new valve island from this list and assign the I/O addresses."
"Which channels of the analog output module are set to 4-20 mA?"
"Download the PLC to the PLCSIM instance Line1_cpu1 and tell me if it goes to RUN."
```

## Highlights

| Area | What the agent can do |
|---|---|
| **Project and session** | List TIA Portal installations and running instances; launch or attach to TIA (with UI); open, save, archive, retrieve and upgrade projects; open any object in the TIA editor and bring TIA to the front. |
| **PLC code** | Read blocks as readable LAD/FBD/SCL/STL text; create and edit them in SIMATIC SD text or SimaticML; network-level edits; compile with the full error/warning list. |
| **Analysis** | Lint with profiles (`bugs`, `style`, `all`) and logic rules: multiple writers, set without reset, constant conditions, reused timer/FB instances, writes to inputs, temps read before written, duplicate networks, references to another machine line. Native cross-references, call graphs, block and twin-line comparison, bulk render of a whole program to text files. |
| **Tags, UDTs, DBs** | Tag tables in bulk (create, edit, import), I/O addresses, comments in several languages, PLC data types, data blocks and start values. |
| **Hardware** | Hardware catalog search, devices and modules, I/O channel parameters (e.g. 0-20 / 4-20 mA), networks and addresses through a plan/apply workflow. |
| **Online and simulation** | S7-PLCSIM Advanced instances, compare, download, go online and offline. Only allowed for the targets you allow, each step confirmed by a token. PLC passwords are typed by you in a native dialog, never by the agent. |
| **Anything else Openness can do** | A generic `tia_object` tool reaches any object, attribute or action that the Openness API exposes. |

The full tool and action reference is in [docs/tools.md](docs/tools.md).

## Safe by design

- **Read-only by default.** Three modes, `readonly`, `edit` and `online`, chosen by **you** in the control app, the
  CLI or `config.toml`. The agent can never raise its own mode or add online targets.
- **Every change is one undo step** in TIA Portal (`Edit > Undo`, named `tia-mcp: <action> <target>`). Nothing is
  saved automatically, so you save when the change is right.
- **Destructive actions** (delete, overwrite, restore) need an explicit confirmation. Large operations take a temporary
  backup first. Online actions need a one-time token for each target.
- **Projects only from your folders.** The agent can open projects only under the folders you allow (default
  `Documents\Automation`).
- **TIA dialogs belong to you.** The server never clicks Openness, license or Siemens dialogs. If TIA asks something
  while you are working, you answer it.
- **No telemetry, no network.** The server opens no outbound connection. Logs and exports stay in
  `%LOCALAPPDATA%\tia-mcp`.

## Status

**Beta.** Developed and tested against **TIA Portal V21** (Openness V21, S7-PLCSIM Advanced) with an automated test
suite that runs on real TIA Portal, not only on mocks. Support for **V19** is planned as a bounded port. Version-specific
calls are isolated behind compatibility interfaces. V20 is not supported yet.

## Requirements

- Windows x64 with **TIA Portal V21** and the **TIA Openness** option installed.
- Your Windows user in the local group **"Siemens TIA Openness"**. Sign out and in again after being added.
- Optional: **S7-PLCSIM Advanced**, for simulation and download.
- Nothing else at run time. `tia-mcp.exe` is a single native executable. The worker runs on the .NET Framework 4.8
  that ships with Windows and loads the Openness assemblies from **your** TIA installation, so no Siemens files are
  shipped.

## Quick start

1. **Get the build.** Build it from source (see [Build from source](#build-from-source)) and unpack
   `tia-mcp-<version>-win-x64.zip` to a permanent folder, e.g. `C:\Tools\tia-mcp`.
2. **Connect your agent.** Start `tia-mcp-control.exe` and follow the guided setup, or run this in a terminal:
   ```powershell
   C:\Tools\tia-mcp\tia-mcp.exe setup --client claude-code   # or cursor | vscode | codex | gemini | opencode | print
   ```
   Setup checks TIA Portal, the Openness group and the Openness AllowList, installs the worker into
   `%LOCALAPPDATA%\tia-mcp\workers`, lets you pick your TIA projects folder and writes the client configuration
   (keeping a `.bak`). Every problem it finds comes with the command that fixes it.
3. **Use it.** Restart your agent and ask, for example, *"list the TIA Portal installations"*.

The client entry is just the path of the executable:

```json
{ "mcpServers": { "tia": { "command": "C:\\Tools\\tia-mcp\\tia-mcp.exe", "args": [] } } }
```

On the first connection TIA Portal may show the **Openness access prompt** once. Answer **Yes to all**, or let an
administrator run the `openness-allowlist.ps1` command that `setup` prints.

TIA operations such as opening or compiling a large project can take minutes. `setup` tells you how to raise your
client's tool timeout (Claude Code: `MCP_TOOL_TIMEOUT=1800000`). Manual client configuration is described in
[docs/clients/README.md](docs/clients/README.md).

## Control app

`tia-mcp-control.exe` puts an icon in the system tray and shows every running server live:
- which agent started it and its mode;
- the open project, with an **Unsaved changes** badge;
- what the server is doing right now, with progress and time left for long exports;
- anything that needs you, such as an Openness approval, a TIA dialog or a password window.

It also has:
- a **guided setup**;
- a **log viewer**;
- **live switches** for the mode and the allowed online targets, applied to running servers within a second;
- **Stop** buttons for the servers.

The app reads local files only and opens no network connection. Languages: English and Italian; light and dark
theme. Details: [ADR-0024](docs/adr/0024-control-app.md).

## Modes and permissions

| Mode | What the agent can do |
|---|---|
| `readonly` (default) | read, export and analyze |
| `edit` | also change the project |
| `online` | also compare, download and go online, only with the **allowed targets**, each with a confirmation token |

Mode and targets are kept in `%LOCALAPPDATA%\tia-mcp\config.toml` and can be changed while servers run:

```powershell
tia-mcp.exe config show                         # config.toml and every running server
tia-mcp.exe config set mode edit                # all servers that follow config.toml
tia-mcp.exe config add-target plcsim:Line1_cpu1 # allow a PLCSIM instance (or device:<ip>/<profinet-name>)
tia-mcp.exe config set mode online --pid 1234   # only one running server
```

Lowering the mode or removing a target invalidates the confirmation tokens already issued. Details:
[ADR-0029](docs/adr/0029-person-config-and-live-mode.md).

## How changes are made

- **`direct`** (default): changes go into the project open in TIA Portal, one undo step per call. A call that fails
  is rolled back. Save with `tia_session(action=save)` or in TIA Portal.
- **`copy`** (`--edit-strategy copy`): changes go to a working copy with a snapshot before each write. The original
  stays untouched until you `promote` the copy.

When TIA Portal runs with its user interface, every write opens the changed block, tag table or device in the TIA
editor, so you see what the agent did. A TIA Portal started with a user interface stays open when the server stops,
and a new server can attach to it again. Details: [ADR-0020](docs/adr/0020-direct-edit.md),
[ADR-0018](docs/adr/0018-show-in-editor.md).

## Tools

| Tool | Purpose |
|---|---|
| `tia_server` | server info, capabilities, version |
| `tia_session` | installations, launch/attach, open/save/archive/retrieve, editors |
| `tia_project` | project tree |
| `tia_blocks` | PLC blocks: read, write, compile |
| `tia_tags` | PLC tag tables and tags |
| `tia_udt` | PLC data types |
| `tia_db` | data blocks and start values |
| `tia_lib` | libraries |
| `tia_code` | analysis, lint, cross-references, compare, render, structured edits |
| `tia_hw` | hardware, catalog, channels, networks (plan/apply) |
| `tia_object` | generic access to any Openness object |
| `tia_online` | compare, download, online/offline (gated) |
| `tia_plcsim` | S7-PLCSIM Advanced instances |
| `tia_exports` | large results stored as files |

## Build from source

Requirements:
- Rust **1.100.1**, installed by `rustup` from `rust-toolchain.toml` (GNU toolchain, see
  [ADR-0001](docs/adr/0001-rust-gnu-toolchain.md));
- MinGW binutils;
- .NET SDK, for the .NET Framework 4.8 worker;
- for the worker, a TIA Portal V21 installation with Openness.

```powershell
. scripts\env.ps1                                   # session PATH for Rust, .NET SDK and MinGW
scripts\doctor.ps1                                  # checks the machine
scripts\verify.ps1 -Quick                           # format, lint, unit and integration tests (fake worker)
scripts\package.ps1                                 # builds dist\tia-mcp-<version>-win-x64.zip
```

Tests run in tiers:
- **T0-T2** run anywhere with a fake worker;
- **T3** runs against a real TIA Portal (`scripts\t3.ps1 -Version V21`);
- **T4** runs against S7-PLCSIM Advanced.

The architecture is a Rust core (analysis, IR, diff, lint and hardware planning, free of Siemens types) plus a thin
C# worker per TIA version that only calls Openness. See [SPEC.md](SPEC.md), [docs/mcp-design.md](docs/mcp-design.md)
and the decision records in [docs/adr](docs/adr).

## Documentation

- [docs/tools.md](docs/tools.md): every tool and action;
- [docs/clients/README.md](docs/clients/README.md): client configuration, timeouts, generic stdio;
- [docs/sd-lad-guide.md](docs/sd-lad-guide.md): writing LAD with SIMATIC SD text;
- [docs/verified-facts.md](docs/verified-facts.md): Openness behaviour verified on a real TIA Portal;
- [docs/adr](docs/adr): design decisions.

## Disclaimer

Siemens, SIMATIC, STEP 7, TIA Portal, WinCC and S7-PLCSIM are trademarks of Siemens AG. This project is independent and
is not affiliated with, endorsed by or sponsored by Siemens AG. It contains no Siemens software, assemblies or
documentation. It uses the TIA Portal Openness API of an installation that you license separately from Siemens.

This software changes PLC programs and can download them to devices. **Always review changes before using them on
a real machine.** It is provided "as is", without warranty of any kind, as described in the license.

## License

[Apache License 2.0](LICENSE). Copyright 2026 Amin Zammour. See also [NOTICE](NOTICE) and
[THIRD-PARTY.md](THIRD-PARTY.md).
