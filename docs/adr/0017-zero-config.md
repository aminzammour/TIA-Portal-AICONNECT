# ADR-0017 - Zero-configuration start, `tia-mcp setup` and the portable release

Date: 2026-12-08. Status: accepted (owner asked: "unpack a folder, run ONE command, connected").

## Context
Before this ADR a user had to build the workers, run `install-worker.ps1`, start `tia-mcp` with
`--worker <long path> --tia-version V21 --allowed-root ...` and edit the client configuration by hand. SPEC 3.3
already says the supervisor "picks the worker by the requested version, defaulting to the highest installed one
that has a worker"; SPEC 0 allows no installer beyond a portable folder; SPEC 11 asks for `scripts/package.ps1`.

## Decisions

### 1. Worker discovery (no `--worker` needed)
Without `--worker` / `--fake`, `tia-mcp` looks for `Worker.<Ver>.exe` in, in this order:
1. `%LOCALAPPDATA%\tia-mcp\workers\<Ver>\` (the installed copy),
2. `workers\<Ver>\` next to `tia-mcp.exe` (the portable folder),
and crosses the result with the TIA versions installed according to the registry (the `list_installations`
parser): the highest installed version that has a worker wins; `--tia-version` forces a version. If the registry
cannot be read, the highest worker is used (with a warning). Nothing found never stops the server: it starts, and
every worker action returns `UNSUPPORTED_ON_VERSION` with the reason and the hint "run `tia-mcp setup` ...".
`tia_server(info)` shows how the worker was found (`worker.discovery`).

**Order deviates from the first draft of the request (portable first) on purpose**: the Openness AllowList
entry is bound to the exe's path, date and SHA-256 (docs/verified-facts.md, ADR-0003, ADR-0009). A worker
running from the unpacked folder gets a new path with every new release folder (`tia-mcp-0.2.0\...`), so TIA
would ask for approval after every update. The installed copy has a fixed path and its host exe is replaced only
when it really changes, so approval (or the admin-written AllowList entry) survives updates. If the installed
handlers differ from the shipped ones, the server logs and reports "run `tia-mcp setup` to update it".

### 2. Worker installation from the portable folder
`tia-mcp setup` copies `workers\<Ver>\` of the package into `%LOCALAPPDATA%\tia-mcp\workers\<Ver>\` with the
rules of `install-worker.ps1` (ADR-0003): the host `Worker.<Ver>.exe` (+ `.config`) only when missing, or with
`--update-host`; every other file (handlers DLL, SimHost, Newtonsoft.Json) whenever its content differs; never a
`Siemens.*` file. A host that is byte-identical is not touched (its modification date is part of the AllowList
entry). Only versions installed on the machine are copied.

### 3. Default allowed root
Without `--allowed-root` the server allows `%USERPROFILE%\Documents\Automation` (the folder in which TIA Portal
creates projects by default; present on the dev machine with the user's projects) plus, as always, the data dir and
the working-copy folder. Security reasoning: the agent can only open/create projects there (path guard, SPEC 9.8),
not anywhere on the disk; the folder holds TIA projects only, which the user already edits with TIA; the default
mode stays **readonly**, so a default root alone never allows a write; in `edit` mode the original project is
still never written (working copy, ADR-0010). An explicit `--allowed-root` replaces the default (it is not added
to it), so a user who wants a narrower root gets exactly that. Known limit: a redirected "Documents" folder
(OneDrive, GPO) is not followed; then setup's folder dialog or `--allowed-root` is the way.

### 4. `tia-mcp setup`
Reads the system only (registry via `reg query`, `whoami`, `net localgroup`, file metadata): TIA installations,
"Siemens TIA Openness" membership (token and local group), worker found, worker in the Openness AllowList
(compared with path, date and Base64 SHA-256 exactly like `openness-allowlist.ps1`), PLCSIM Advanced present. Every
problem comes with a concrete fix (`net localgroup ... /add` as administrator, sign out/in; `openness-allowlist.ps1
-Exe <installed worker>` as administrator, or "Yes to all" at the first prompt). Setup never elevates, never writes
the registry, ACLs or groups. With `--client` it writes the client configuration (non-destructive merge, `.bak`
before a change, no write when identical; files with comments are not rewritten, the snippet is printed instead; amended 2026-12-11: OpenCode's JSONC files are edited in place keeping comments, see docs/clients/README.md);
for Claude Code user scope and VS Code user scope it prints `claude mcp add ...` / `code --add-mcp ...` instead of
editing those clients' state files. Settings already in the client entry (mode, version, roots) are kept unless a
flag overrides them. All system access is behind the `SystemProbe` trait (T1 tests with canned outputs, also on
Linux).

### 5. Folder dialog: the only GUI (exception to SPEC 0 "No GUI")
On explicit request of the owner, interactive `tia-mcp setup --client <x>` (Windows, stdin/stdout are a terminal,
no `CI`, no `--json`, no `--no-gui`, no `--allowed-root`) opens the **Windows system folder dialog**
(IFileOpenDialog with FOS_PICKFOLDERS and multi-select, through the `rfd` crate, a Windows-only dependency,
default features off). It starts in the configured root or `Documents\Automation`; the chosen folders become
`--allowed-root` arguments in the client configuration (choosing exactly the default writes none); cancelling
keeps the configured roots or the default and says so. `tia-mcp setup --client <x> --change-folder` reopens it
later and updates only the roots (mode and version are kept, no worker install). This is the only UI of tia-mcp:
it exists only in `setup`, a one-shot command started by the user, and **never in the running MCP server**.
Tests use a `FolderPicker` double.

### 6. Portable release
`scripts/package.ps1` builds `dist\tia-mcp-<version>\` and a zip: `tia-mcp.exe`, `workers\V21\` (our worker host,
handlers, PLCSIM helper, Newtonsoft.Json), `scripts\openness-allowlist.ps1`, `README.md`, `LICENSE`,
`THIRD-PARTY.md`, `docs\tools.md`, `docs\clients\`, `SHA256SUMS.txt`. The folder is checked by
`guard-siemens-binaries.ps1 -Path` (exact file list; no `Siemens.*`, no .pdb/.chm/.pdf, no TIA project, no assembly
signed with the Siemens key, no Siemens version info) and deleted if anything is found. Whether the compiled
worker may be redistributed is open: docs/legal-open-questions.md.

## Consequences
- Client configuration shrinks to the absolute path of `tia-mcp.exe` without arguments.
- After unpacking a new release the user runs `tia-mcp setup` again (it updates the handlers; the host and so the
  approval stay unless the host changed).
- The user should unpack the release to a permanent folder: client configurations point to that `tia-mcp.exe`.

## Amendment (ADR-0029, 2026-12-10)
`tia-mcp setup` writes `--mode`, `--edit-strategy` and the new `--allowed-target` into `<data dir>\config.toml`
instead of the client entry, moves those arguments from an existing entry into config.toml (`--keep-args` keeps
them), never drops any other argument, and prints a diff of both files (ADR-0029 section 6).
