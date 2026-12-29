# C# workers (TIA Portal Openness)

Thin .NET Framework 4.8 processes that talk to TIA Portal Openness for the Rust core (SPEC section 2).
Protocol: `docs/worker-protocol.md`. Toolchain: `docs/adr/0002-csharp-worker-toolchain.md`. Host/handlers
split: `docs/adr/0003-stable-worker-host-exe.md`.

## Layout

| Path | What |
|---|---|
| `Directory.Build.props` | net48, x64, `LangVersion=latest`, warnings as errors, `Microsoft.NETFramework.ReferenceAssemblies`; resolves `$(TIA_PUBLICAPI_V21)` and sets `$(TiaV21Available)` |
| `SkipWithoutTia.targets` | imported by version projects when their TIA is not installed: prints `SKIPPED ...` instead of failing |
| `Tia.Worker.Common/` | shared sources (no Siemens reference), linked into each handlers project: JSON-RPC line loop, dispatch table, error mapping to the 17 `tia_code`s, DTOs, capability keys, the single Openness thread |
| `Worker.V21.Host/` | `Worker.V21.exe`, the stable host: AssemblyResolve setup, loads `Tia.Worker.V21.Handlers.dll` from its own folder, calls `Tia.Worker.Handlers.Entry.Run(string[], TextReader, TextWriter, TextWriter)`. No Siemens types at compile time. Bump `HostVersion` on every change |
| `Worker.V21.Handlers/` | `Tia.Worker.V21.Handlers.dll` (`TIA_V21`): handlers, `Compat/` interfaces, `Compat/V21/` implementations and enum tables |
| `Worker.Inspect/` | reflection inventory of the Openness API, writes `coverage/raw/<version>.inventory.json` |
| `Tools.PasswordDialog/` | test harness of the password dialog (links `Worker.V21.Handlers/Handlers/PasswordDialog.cs`, no Siemens reference, not shipped): `scripts/password-dialog-check.ps1` (ADR-0023 amendment 2026-12-10) |
| `tia-workers.sln` | all of the above |

Build outputs (git-ignored): `workers/bin/V21/<Configuration>/` (host + handlers + Newtonsoft.Json),
`workers/bin/Inspect/<Configuration>/`. Siemens assemblies are referenced with `Private=False` and are never
copied anywhere; at run time they are resolved from the TIA installation.

## Prerequisites

- User-local .NET 8 SDK (ADR-0002). In Git Bash: `. scripts/env.sh` (PATH, `DOTNET_CLI_TELEMETRY_OPTOUT=1`,
  `DOTNET_NOLOGO=1`). In PowerShell: `. scripts/env.ps1`.
- NuGet needs network once for `Microsoft.NETFramework.ReferenceAssemblies` 1.0.3 and `Newtonsoft.Json` 13.0.4.
- TIA Portal V21 for the handlers project. The PublicAPI folder is taken from `TIA_PUBLICAPI_V21` (env var or
  `-p:TIA_PUBLICAPI_V21=...`), else from the registry value
  `HKLM\SOFTWARE\Siemens\Automation\Openness\21.0\PublicAPI\21.0.0.0\net48` / `Siemens.Engineering.Base`
  (its directory). Without it `Worker.V21.Handlers` prints `SKIPPED ...` and the build still succeeds.

## Build

```
dotnet build workers/tia-workers.sln -c Debug
```

Must finish with 0 warnings and 0 errors (`TreatWarningsAsErrors`).

## Deploying a worker (host built rarely, handlers often)

The Openness firewall AllowList entry is bound to the host exe's path, modification date and SHA-256
(docs/verified-facts.md section 2). So the host lives in a fixed folder and is rebuilt only when its own
sources change; handlers are rebuilt next to it as often as needed:

```
dotnet build workers/Worker.V21.Host/Worker.V21.Host.csproj -c Release -o "%LOCALAPPDATA%\tia-mcp\workers\V21"
dotnet build workers/Worker.V21.Handlers/Worker.V21.Handlers.csproj -c Release -o "%LOCALAPPDATA%\tia-mcp\workers\V21"
```

The second command never touches `Worker.V21.exe`. Rebuild the host only when `Worker.V21.Host/` changed
(and bump `HostVersion`); expect the first-connection approval prompt again after that.

At start the host resolves the PublicAPI folder (`TIA_PUBLICAPI_V21`, else registry), installs an
`AppDomain.AssemblyResolve` handler (`Siemens.*` from the PublicAPI folder, anything else from the host
folder), and passes `tia-mcp.host_version` / `tia-mcp.publicapi_dir` to the handlers via AppDomain data.
`worker.hello` reports `worker_version` (handlers) and `host_version` (host).

## Threading

All requests run on one dedicated thread (`OpennessThread`, `BlockingCollection` queue) in arrival order.
`$/cancel` drops a queued request (no reply, same as the fake worker) or signals the running one's
`CancellationToken`. The thread is **MTA**: Openness objects are not thread-safe, a `TiaPortal` created on an
STA thread binds its objects to that thread, Siemens recommends MTA when multithreading, and no STA
requirement is documented for UI or headless mode (docs/verified-facts.md section 3). Thread affinity comes
from the single thread; an STA thread blocking on a queue without a message pump would risk deadlocking
callbacks. Must be confirmed by T3 in UI and headless mode.

## Implemented methods (M1 read path)

**Status: compiled against the V21 PublicAPI only. Nothing below has been executed against a running TIA
Portal yet (T3 pending); every Openness member used exists in `coverage/wip/V21.json` / the V21 XML docs.**

Behaviour, error codes, sorting and pagination mirror `crates/tia-fake-worker` so one contract suite
(`tests/contract/cases`) runs against both. Shared checks, in the fake's order: unknown method (-32601) ->
`worker.hello` gate (-32600 before hello) -> params (-32602 `VALIDATION_FAILED`: unknown members, wrong types,
malformed paths, unknown export format) -> capability (`UNSUPPORTED_ON_VERSION`) -> `NOT_CONNECTED` ->
`NO_PROJECT_OPEN` -> path (`NOT_FOUND` with `details.path`; wrong object kind is `VALIDATION_FAILED`).

| Method | Openness members |
|---|---|
| `session.launch {ui}` | `new TiaPortal(TiaPortalMode.WithUserInterface/WithoutUserInterface)`, `TiaPortal.GetCurrentProcess().Id`; events `Confirmation`, `Notification`, `Disposed` |
| `session.attach {pid}` | `TiaPortal.GetProcesses()`, `TiaPortalProcess.Id/Mode/Attach()`; adopts `TiaPortal.Projects[0]` if a project is open |
| `session.list_running` | `TiaPortal.GetProcesses()`, `TiaPortalProcess.Id/Mode/ProjectPath` (sorted by pid) |
| `session.status` | `ProjectBase.Name`, `IsModified`; extra `degraded`/`degraded_reason` when set |
| `session.open_project {path}` | `ProjectComposition.Open(FileInfo)` after the fake's checks (`.apNN` else VALIDATION_FAILED, `.ap21` else UNSUPPORTED_ON_VERSION, file exists else NOT_FOUND) |
| `session.close_project` | `Project.Close()` |
| `session.disconnect`, `worker.shutdown` | `TiaPortal.Dispose()` (closes a TIA launched by us, only detaches from an attached one). `TiaPortalProcess.Dispose()` is never called and `TiaPortalProcess` objects are never disposed (ADR-0005 item 5) |
| `project.tree`, `object.*` path resolution | `ProjectBase.Devices`, `UngroupedDevicesGroup.Devices`, `DeviceGroups` (recursive, `DeviceUserGroup.Groups/Devices`), `HardwareObject.DeviceItems`, `DeviceItem.GetService<SoftwareContainer>().Software as PlcSoftware`, `PlcSoftware.BlockGroup/TagTableGroup/TypeGroup`, `PlcBlockGroup.Groups/Blocks`, `PlcTagTableGroup.Groups/TagTables`, `PlcTagTable.Tags`, `PlcTypeGroup.Groups/Types`, `.Count` for `has_children` |
| `project.list_devices` | `HardwareObject.Name`, `TypeIdentifier`, `GetAttribute("OrderNumber")` (try/catch; else derived from an `OrderNumber:` type identifier) |
| `project.list_plc_software` | as above; `device_path` = `Devices/<device>` |
| `project.hash` | see "Project hash" |
| `blocks.list` | `PlcBlock` .NET type -> kind (`OB`, `FB`, `FC`, `ArrayDB`, `InstanceDB` incl. `TechnologicalInstanceDB`, `GlobalDB`; other types skipped), `Number`, `IsConsistent`, `ProgrammingLanguage` via `Compat/` (`IBlockLanguage` + enum map) |
| `blocks.export` | xml: `PlcBlock.Export(FileInfo, ExportOptions.WithDefaults, DocumentInfoOptions.None)`; scl_source: `PlcSoftware.ExternalSourceGroup.GenerateSource(IGenerateSource[], FileInfo, GenerateOptions.None)`; simatic_sd: `PlcBlock.ExportAsDocuments(DirectoryInfo, string)` -> `DocumentExportResult.State/Messages` |
| `blocks.get_interface` | XML export (as above) into a scratch file, parsed with System.Xml (element names from `SW.InterfaceSections_v5.xsd`/`SW.Common_v3.xsd`) |
| `tags.list_tables` | recursive `PlcTagTableGroup`, `PlcTagTable.Tags.Count` |
| `tags.list_tags` | `PlcTag.Name`, `DataTypeName`, `LogicalAddress`, `Comment` (`MultilingualText.Items.Find(Language)`; editing language, then reference language from `ProjectBase.LanguageSettings`, then first non-empty) |
| `udt.list` | recursive `PlcTypeGroup.Groups/Types` |
| `object.describe` | `IEngineeringObject.GetAttributeInfos()` (`Name`, `AccessMode`, `SupportedTypes`), `GetCompositionInfos()` (+ model compositions), `IEngineeringServiceProvider.GetServiceInfos()`, `GetInvocationInfos()` plus the public instance methods declared by the object's Siemens type (.NET reflection) |
| `object.get_attributes` | `GetAttributeInfos()`, `GetAttribute(name)`; values marshalled to JSON (enums through the Compat enum map, DateTime as UTC ISO 8601, MultilingualText as `{culture: text}`, objects as `{type, name}`, bounded collections) |
| `object.list_children` | model children; other compositions via `GetComposition(name)` (named elements only) |

The remaining protocol methods (`session.create_project`, `session.save`, `tags.create_tag`,
`tags.delete_tag`, `plc.compile`, `snapshot.*`) are registered so params are validated, and fail with
`UNSUPPORTED_ON_VERSION` (capability `unknown`, "not implemented yet"), exactly like the fake for a
capability that is not supported. `hw.hwd_yaml` is `unsupported` ("V21.1+").

### Decisions

- **Paths.** `Project`, `Devices`, then PLC software names are the roots (first match wins in that order).
  Devices of all device groups are flattened under `Devices/` (first name wins). In a group, user groups are
  matched before blocks/tables/types. A segment that is not a model child is looked up in the object's
  generic compositions by `Name` attribute (bounded to 5000 elements), so `object.*` reaches any named
  Openness object. System block/type groups (`SystemBlockGroups`, `SystemTypeGroups`) are not modelled yet.
  Sorting is by escaped path, code-point ordinal (= Rust `String` order). Cursors are tia-protocol's
  `c1<16 hex>`.
- **Project hash** (`project.hash`): sha256 (lowercase hex) over sorted tab-separated lines `v1`,
  `project <name>`, `device <path> <TypeIdentifier>` (devices and all device items), `plc <name> <device path>`,
  `block <path> <kind> <number> <language> <ModifiedDate UTC>`, `tagtable <path> <ModifiedTimeStamp> <tag count>`,
  `udt <path> <ModifiedDate>`. Tags are covered through their table's timestamp and count, not per tag, to
  keep the hash cheap ([VERIFY] at T3: editing a tag updates `PlcTagTable.ModifiedTimeStamp`).
- **Exports** go to `<export_dir>/<path segments joined by _, non [A-Za-z0-9_-] -> _>.<ext>`; an existing file
  is replaced. XML uses `DocumentInfoOptions.None` so repeated exports are byte-identical (AC-022, [VERIFY] T3).
  `scl_source`: code blocks must be SCL (else `UNSUPPORTED_BY_API`, as the fake), DBs give `.db`.
- **SIMATIC SD packaging.** `ExportAsDocuments` runs into a scratch folder in the export dir. One produced
  file is moved to `<stem><ext>` (`.s7dcl`, media type `text/plain`, as the protocol says); if V21 produces
  several files (e.g. a document plus resources) they are packed into `<stem>.s7dcl.zip` (`application/zip`,
  entries sorted, fixed 1980-01-01 timestamps, so the archive is deterministic). GRAPH, STL and F_STL blocks
  are rejected with `UNSUPPORTED_BY_API` (ADR-0005 item 3); a `Failure` result is `OPENNESS_EXCEPTION` with the
  messages in details.
- **Errors.** `EngineeringSecurityException` -> `AWAITING_USER_APPROVAL` (retryable; hint: approve the TIA
  Openness access prompt or add an AllowList entry; also check the user group). `NonRecoverableException` ->
  `OPENNESS_EXCEPTION`, session degraded and every later call fails until `session.disconnect`.
  `EngineeringTargetInvocationException` (and subclasses) -> `OPENNESS_EXCEPTION`, `degraded` reported in
  status until the next successful call. Stack traces only on stderr with the incident id.
- **Dialogs.** The worker subscribes to `TiaPortal.Confirmation`; a confirmation raised during a request is
  answered `Cancel` (else `No`; the M1 worker never writes, so declining is the safe answer) and, if the call
  then fails, the error is `TIA_DIALOG_BLOCKED` with caption/text/answer in details. `Notification` events
  are logged and marked handled. **Limitation:** Openness has no API to detect a modal dialog that is not
  raised through these events (e.g. license or UI-only dialogs in UI mode); such a call blocks the Openness
  thread. For that case the worker answers `$/probe_ui` (AC-021, ADR-0015; `Tia.Worker.Common/UiProbe.cs`) on the
  stdin reader thread, outside the Openness thread: the visible top-level windows (title, class, owner state)
  of the TIA Portal process in scope (`UiProbeScope`: the connected / attaching pid; during a launch every
  instance that did not run before) and of the worker itself, via `EnumWindows` (read-only, never clicks).
  `worker.hello` lists `features:["ui_probe"]`. The supervisor turns them into `AWAITING_USER_APPROVAL` /
  `TIA_DIALOG_BLOCKED` with the window title, else `TIMEOUT`. `TiaPortal.Disposed` (TIA closed by the user) turns
  the next call into `NOT_CONNECTED`.

## Smoke test (no TIA needed, no TIA contact)

`worker.hello`, `session.status`/`configure`/`disconnect` without a connection and every pre-connection
error path never create a `TiaPortal` (no firewall prompt). In Git Bash after building:

```
printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"worker.hello","params":{"protocol_version":1,"client":"smoke"}}' \
              '{"jsonrpc":"2.0","id":2,"method":"project.hash","params":{}}' \
              '{"jsonrpc":"2.0","id":3,"method":"worker.shutdown","params":{}}' \
  | workers/bin/V21/Debug/Worker.V21.exe
```

Expect the hello result with `"tia_version":"V21"` and 37 capabilities, a `NOT_CONNECTED` error for id 2, then
`{"jsonrpc":"2.0","id":3,"result":{}}`; exit code 0. Do not smoke-test `session.list_running`, `launch` or
`attach` outside a supervised T3 run: they contact TIA Portal.

## Compat check (AC-013, T0)

`scripts/check-compat.ps1` fails (exit 1, `file:line` findings) if a `.cs` file under `workers/` outside
`Compat/` uses an identifier from the tables of `docs/research/v21-reworked-apis.md` or a raw member of an
enum mapped in `Compat/V21/EnumTablesV21.g.cs` (comments and string literals are ignored).

## Worker.Inspect (coverage inventory)

```
workers/bin/Inspect/Debug/Worker.Inspect.exe --api-dir "C:\Program Files\Siemens\Automation\Portal V21\PublicAPI\V21\net48" --out coverage/raw/V21.inventory.json --tia-version V21
```

Loads every `Siemens.Engineering*.dll` with `Assembly.LoadFrom` (pure reflection, never creates a
`TiaPortal`), lists public types and their public constructors, methods, properties, events and fields,
each member once on its declaring type (members of delegate types and inherited `System.*` members are
skipped). Ids use C# XML-doc syntax. Output is sorted by id and deterministic (`generated_at` is the UTC
date; override with `--generated-at`). The tool then compares its ids with the `<member name>` ids of
the `Siemens.Engineering*.xml` files next to the DLLs (names only, no doc text) and prints the match ratio
(`--no-xml-check` turns this off). Then seed the ledger: `tia-coverage seed --inventory coverage/raw/V21.inventory.json`.

## Compat/ layer and enum tables

`Worker.V21.Handlers/Compat/CompatInterfaces.cs` has one interface per entry group of
`docs/research/v21-reworked-apis.md` (section 6); `Compat/V21/CompatV21.cs` implements them for V21;
`CompatLayer.Current` picks the implementation at compile time. No reworked Openness member may be used
outside `Compat/` (SPEC 3.4).

`Compat/V21/EnumTablesV21.g.cs` maps stable tia-mcp strings to V21 enum members for the 34 renamed HW enums
and `SW.Blocks.ProgrammingLanguage`. It is generated from the inventory, so every member is real and
referenced at compile time. To regenerate after a new inventory, for each enum `E` take the field ids
`F:Siemens.Engineering.HW.E.<Member>` (or `F:Siemens.Engineering.SW.Blocks.ProgrammingLanguage.<Member>`) from
`coverage/raw/V21.inventory.json` and emit `{ "<Member>", HW.E.<Member> },` per member in id order. The
stable strings, once published, must never change; a later version maps the same strings to its own
member names (e.g. V19 `ConnectionType.Endstufe` for `"OutputStage"`).
