# ADR-0023 - PLC passwords typed by a person in a tia-mcp dialog (`interactive_password`)

Date: 2026-12-09. Status: accepted (decision of the user, 2026-12-09). Amends ADR-0016 ("Passwords") and SPEC §9.6.
Code: worker `Handlers/PasswordDialog.cs`, `Compat/V21/OnlineV21.cs` (`Passwords`), `Compat/V21/HardwareV21.cs`
(`ProtectPlcConfiguration`); server `crates/tia-mcp/src/online.rs`, `hw_tool.rs`; protocol
`crates/tia-protocol/src/online.rs` (`PasswordRequest`, `interactive_password`, `hw.protect_plc_configuration`); fake
`crates/tia-fake-worker/src/online.rs` (`FakePerson`); T4 `tests/scenarios/t4-plcsim-password.yaml`,
`scripts/t4.ps1 -Scenario password`, `scripts/password-dialog-driver.ps1`.

## Context
A real download to PLCSIM Advanced (Softbus instance, CPU 1515-2 PN FW V3.0) failed: the CPU has the "protection of
confidential PLC configuration data" and TIA Portal asks for its password during the download
(`Siemens.Engineering.Download.Configurations.PlcMasterSecretPassword`, a `DownloadPasswordConfiguration` whose
`SetPassword(SecureString)` answers it). ADR-0016 refused every password question, so such a project could not be
downloaded through tia-mcp at all. The user decided: the server must allow the password, but ONLY typed by a person in
a native window; never passed by the agent / LLM, never in MCP or JSON-RPC parameters, never on disk, never in logs or
results.

## Decision
- **Opt-in per call, bound to the token.** `tia_online` download / compare / download_check get
  `interactive_password` (default false). It is part of the one-time token binding (target suffix
  `#interactive_password`, after `#trust_certificate`): a token issued without it never covers a call with it and the
  reverse. The download stays class D, mode `online`, allowlisted targets only (ADR-0016 gate order unchanged).
- **What the worker answers.** Inventory (coverage/raw/V21.inventory.json) of the password questions TIA can raise:
  - download (`DownloadConfigurationDelegate`): `DownloadPasswordConfiguration.SetPassword(SecureString)` with the
    subtypes `PlcMasterSecretPassword`, `ModuleWriteAccessPassword`, `ModuleReadAccessPassword`, `BlockBindingPassword`;
  - going online (`ConnectionConfiguration.OnlineLegitimation`, download and compare):
    `OnlinePasswordConfiguration.SetPassword(SecureString)` (subtype `OnlineReadAccessPassword`), and
    `OnlineAuthenticationConfiguration` (`OnlineCredentials.Type` / `Name` / `SetPassword`,
    `GetSupportedAuthenticationTypes()`): answered only when TIA offers the user type `PasswordOnly` [VERIFY on a
    real target]; anything that needs a user name is refused (`unsupported`) - superseded by the amendment 2026-12-11
    (user credentials typed by the person);
  - upload configurations (`UploadPasswordConfiguration` ...) are not used: tia-mcp has no upload.
- **The dialog.** With `interactive_password:true` the worker (a console process on the user's desktop) shows its own
  WinForms window on a dedicated STA thread: TopMost, title "tia-mcp — password richiesta da TIA Portal", device,
  password kind (readable name + type), reason (the operation), TIA's own message, attempt n of 3, a masked field
  (typed twice for a new password), OK / Annulla, no "remember" option, closes itself after 5 minutes (= cancel).
  Characters go one by one into a `SecureString` (WM_CHAR and an external WM_SETTEXT are read character by
  character; clipboard messages are ignored; the text box only holds mask characters). The worker calls `SetPassword`
  with it and disposes it immediately. It works with a headless TIA session too. Without an interactive desktop
  (service session) the outcome is `no_desktop`. The form calls `ShowWindow(SW_SHOWNORMAL)` itself once shown:
  Windows replaces the first `ShowWindow` of a process with the `wShowWindow` of its STARTUPINFO, and a worker
  started from a hidden console chain (MCP client, script) got SW_HIDE there (first T4 run: the dialog stayed invisible
  and timed out).
- **Status channel.** While the dialog is open the request emits `$/progress` `password_prompt:open`, then
  `password_prompt:closed` (no other content); tia-mcp turns them into `status::set_password_prompt(true/false)` so the
  control app shows "TIA chiede una password: guarda la finestra tia-mcp". The flag is also cleared when any call with
  `interactive_password:true` ends, and when the worker goes away.
- **Outcomes, errors.** Results carry only `PasswordRequest {kind, phase, outcome, prompts}`; outcomes `entered`,
  `required` (no dialog: interactive_password false), `cancelled`, `timed_out`, `no_desktop`, `too_many_attempts`
  (TIA asked again after 3 dialogs: wrong password), `unsupported`. Two new stable error codes: `PASSWORD_REQUIRED`
  (required, no_desktop, too_many_attempts, unsupported) and `PASSWORD_CANCELLED` (cancelled, timed_out), each with
  a hint (repeat with interactive_password:true and a NEW token / ask the user / do it in TIA Portal) and the question
  as a diagnostic. The log has "password requested by TIA Portal (<kind>) for <device>: dialog shown" and "password
  entered by user: yes/no (<outcome>)": never a value, never a length.
- **Setting a protection.** `tia_hw(action=protect_plc_configuration)` (worker `hw.protect_plc_configuration`, class
  D like every `PlcMasterSecretConfigurator` method in policy/method-classes.toml, capability `hw.protect`):
  `Protect(SecureString)` (scope `confidential`, default) or `ProtectAllPlcConfigurationWithPassword(SecureString)`
  (scope `all`), the new password typed twice by the person in the same dialog; `interactive_password:true` is
  mandatory; an existing password is never changed (`ChangePassword` would need the old one: TIA Portal); dry run reads
  `MasterSecretConfiguration`. Token binding `<path>#<scope>`.
- **PLCSIM.** A download to PLCSIM Advanced is an `online.download` like any other: same logic. `sim.*` never asks
  for a password.
- **Tests.** No test switch exists in the real worker. T1/T2: the fake simulates the person with
  `--password-dialog=enter|wrong|cancel|timeout|no_desktop` (comma separated, one per dialog, the last repeats);
  `--plc-protected` (access level: download `ModuleWriteAccessPassword`, compare `OnlineReadAccessPassword`); a CPU
  protected through `hw.protect_plc_configuration` asks `PlcMasterSecretPassword` at every download. T4 (real
  worker, TIA, PLCSIM Advanced): `scripts/t4.ps1 -Scenario password` generates a random test password held only in
  memory, starts `scripts/password-dialog-driver.ps1` which answers OUR dialog through window messages (WM_SETTEXT into the
  password fields, BM_CLICK; the managed UI Automation client saw the WinForms controls only as anonymous panes) (allowed: it is
  tia-mcp's window, not a Siemens dialog; Siemens dialogs are still never automated), runs
  `tests/scenarios/t4-plcsim-password.yaml` and finally searches every log and artifact of the run for the password
  (must find nothing).

## Consequences
- A protected project can be downloaded through tia-mcp, but only while a person sits at the PC and types the
  password; an unattended agent gets `PASSWORD_REQUIRED`.
- The agent can make the dialog appear (with a token, in mode online, to an allowlisted target), not fill it: a person
  can always press Annulla.
- The worker now references System.Windows.Forms / System.Drawing (.NET Framework, no new package).
- [VERIFY] whether a TIA session asks the same master-secret password again after it was entered once (T4 records
  what it saw); whether `OnlineAuthenticationConfiguration` with `PasswordOnly` accepts a password alone on a real CPU.

## Amendment 2026-12-10 - notification, focus and speed of the password window

Field report (Windows 11, installed package): "clicking the notification does not show the password window" and
"a long delay between the notification and the window". Cause found in the status channel: the `password_prompt`
attention item was raised as soon as a call with `interactive_password:true` STARTED, with the call's start time as its
key, so the control app's toast came when the download began, long before TIA Portal asked (compile, connection), the
window it pointed at did not exist yet, and no second toast came when the window really opened (same key). The toast
had no click action either. Changes:
- **"open" means visible.** The worker sends `password_prompt:open` from the form's `OnShown` (after `ShowWindow`),
  not before the dialog thread starts; `password_prompt:closed` is still always sent. The log says
  "password dialog visible after N ms (in the foreground | ... taskbar button flashes)".
- **Status file.** New field `password_window {since_ms, worker_pid}` while the window is open; the `password_prompt`
  attention item then carries the window's opening time (a new key per dialog, attempt 2 notifies again). The item
  for a running `interactive_password` call stays (older apps keep working) but the app treats it as information:
  "This call may ask for a PLC password ... Nothing to do now", blue, no toast, no "needs you". After
  `PASSWORD_REQUIRED` the card and the toast say to repeat the call with `interactive_password`. A change of the window
  state wakes the status publisher at once (no 1 s wait).
- **Bring to front.** tia-mcp gives its worker `TIA_MCP_STATUS_DIR` (the status folder). While open, the dialog polls
  `<status dir>\<worker pid>.password-focus` every 150 ms; the control app writes it when the user clicks the toast
  (`on_activated`, body or the "Show password window" button), presses "Show password window" on the server card, or
  opens / re-shows the app window while a password window is open. The dialog then restores itself, attaches its input
  to the foreground thread for the call (`AttachThreadInput`, `BringWindowToTop`, `SetForegroundWindow`) and flashes its
  taskbar button (`FlashWindowEx`) if Windows still refuses. On first show it only asks politely (`SetForegroundWindow`,
  TopMost; flashing if refused): a person typing elsewhere is not interrupted. The Rust app cannot call Win32 itself
  (`unsafe` is forbidden), hence the file. Unclaimed requests are swept with the other leftovers after 2 minutes.
- **Toast.** Shown by the tray within 0.6 s of the status change (poll 500 ms, tick 100 ms; was 2 s), 25 s on screen
  (not the "reminder" scenario: it would stay after the window closed), short text "Click to bring the password window
  to the front." and a "Show password window" button.
- **Texts.** The dialog is in English like the app's default ("tia-mcp — Password requested by TIA Portal"; Device /
  Password / For / TIA Portal says table, Caps Lock warning). `scripts/password-dialog-driver.ps1` accepts the English
  and the Italian title and buttons and takes `-ProcessId` to answer only one process's dialogs.
- **Tests without TIA.** `workers/Tools.PasswordDialog` (harness exe that links the same `PasswordDialog.cs`; not
  shipped; the real worker still has no test switch) and `scripts/password-dialog-check.ps1`: fill (driver, outcome
  `entered`, password not found in any output), cancel, focus request served within 1 s, window visible within 1.5 s.
  T1 contract test `status::tests::focus_request_contract_matches_the_worker_dialog` keeps the env name, the file
  suffix and the "notify from OnShown" in step between Rust and C#.
- [VERIFY manual] the click on a real toast reaches `on_activated` in the tray (Windows calls it in process while the
  tray runs; UI Automation could not reach the toast popup to automate the click).

## Amendment 2026-12-11 - user credentials of a PLC with user management (UMAC), partial downloads

Field report (V21, PLCSIM Advanced, CPU with user management and access control): a full download (hardware and
software) loaded the hardware, then TIA Portal raised `ConnectionConfiguration.OnlineLegitimation` with an
`OnlineAuthenticationConfiguration` offering user types that need a user name; the worker answered only
`PasswordOnly`, refused the rest, and the download stopped half way with a partially loaded CPU. The result did not say
so. Openness manual V21 (installed help, topics "Supporting UMAC on PLC device", "Setting PLC Online", "Accessing PLC
access control configuration provider"; paraphrased): every UMAC legitimation of an online function arrives at that
event; the application reads `GetSupportedAuthenticationTypes()` (`AuthenticationType.CurrentUserType`), sets
`OnlineCredentials.Type`, `Name` and `SetPassword(SecureString)`; TIA legitimates after the callback returns, and with
insufficient rights the online action fails with an exception. Changes:
- **Credentials typed by the person.** With `interactive_password:true` the same native dialog (same title, so the
  status channel, toast, focus request and driver keep working) switches to a credentials mode: it lists the user
  types the PLC offers as radio buttons (project user, global user (UMC), access-level password only, anonymous user,
  none; single sign-on is shown but cannot be chosen: tia-mcp never answers it, and a question offering only single
  sign-on is `unsupported` without a dialog), a user name field and the masked password field. A type with user name
  + password is preselected; anonymous and none are NEVER preselected: only an explicit choice of the person sends
  them. The name is a plain string in the worker for the duration of the call only: it is never logged, never in a
  result, and every TIA text the worker returns (download messages, decisions, the connection error) is scrubbed of it
  (`<user>`). The password stays a `SecureString` as before. Log: "user credentials entered by user: yes (user type
  project_user)". Results: `PasswordRequest` gains `user_type` (the type chosen) and `offered` (the types the PLC
  offered); `kind` is `OnlineAuthenticationConfiguration`. New outcome `rejected`: credentials entered, then the
  connection / download failed (wrong name or password, or a user without the needed rights) -> `PASSWORD_REQUIRED`
  with a hint to check user, password and roles. Cancel / timeout -> `PASSWORD_CANCELLED` as before. Enums cross the
  protocol as stable strings (`project_user`, `global_user`, `password_only`, `anonymous_user`, `none`,
  `single_sign_on_user`); the mapping to `Online.Configurations.UserType` is in `Compat/V21/OnlineV21.cs`, so
  `PasswordDialog.cs` stays free of Siemens types (it is linked into `Tools.PasswordDialog`).
- **Same for compare and go_online** (the same event and the same `Passwords` object of the call).
- **Partial downloads.** The worker notes when a legitimation question comes after the pre-download checks were
  answered (the transfer has started) and when the download fails after that point (exception or result `error`).
  Such a download returns `downloaded:false` with `interrupted {stage, hardware, software, cpu_state, reason}`:
  `stage` = `legitimation_during_transfer` / `error_during_transfer`; `hardware` / `software` = `not_requested` or
  `unknown` (Openness reports no per-part status, so the worker never guesses `loaded`); `cpu_state` = the PLCSIM
  Advanced instance's operating state (sim.status) or absent for a device (Openness V21 has no operating-state read).
  The server never answers ok for it: the error message starts with "download INTERRUPTED ... the CPU may hold a
  PARTIAL load (hardware: ..., software: ..., CPU: ...)", the hint says to repeat the complete download with a new
  token, and the diagnostic `download_interrupted:<stage>` (severity error) comes first. Before this change an
  exception after the transfer start escaped as a bare `OPENNESS_EXCEPTION`.
- **download_check warns first.** `online.configuration` reports `access_control` (the CPU's
  `PlcAccessControlConfigurationProvider.PlcAccessControlConfiguration`, a `DeviceItemFeature`, S7-1500 FW 3.1+, snake
  case; absent when the CPU has no such service). When it is not `disabled`, download_check adds the check
  `user_legitimation`: `ok:false` without `interactive_password` (no token is issued: the download would stop half
  way), informational (`ok:null`) with it.
- **Tests.** T1: protocol (PasswordRequest fields, interruption JSON, access control), server (credentials hints,
  interrupted error, user_legitimation check). T2: fake `--plc-umac` (offers `project_user`, `anonymous_user`; a
  download loads the hardware, then asks for the credentials: unanswered = partial load, CPU STOP, compare differs);
  `--password-dialog` gains `anonymous` (the fake PLC gives the anonymous user no rights: `rejected`) and `wrong`
  means rejected for credentials; `e2e_online.rs` `umac_*`. Dialog without TIA: `scripts/password-dialog-check.ps1`
  cases `user` (driver picks "Project user", types a random FAKE user name and password; the harness reports only
  whether the name arrived; name and password found in no output), `anonym` (explicit choice), `ucancel`, `anonpre`
  (only anonymous offered: not preselected, OK stays disabled). The driver writes the password only into fields with
  `ES_PASSWORD` and the fake user name (`TIA_MCP_T4_DIALOG_USER`) only into the plain user name field; new plan actions
  `user`, `global`, `pwonly`, `anonymous`, `none`.
- **Real T4 with user management: manual.** Openness V21 can configure it (`ProjectBase.ProtectProject(user,
  SecureString)`, `UmacConfigurator.ProjectUsers.Create(name, SecureString)`, roles with device function rights,
  `PlcAccessControlConfigurationProvider.PlcAccessControlConfiguration`), but enabling project users protects the
  project, and a protected project can only be opened with a `UmacDelegate` (project credentials), which the worker
  does not support yet (`ProjectWriteHandlers.cs`); a fixture would also need project-user passwords set through
  Openness. Probes on real V21 (2026-12-11): a new CPU 1511-1 PN FW V3.1 has `EnabledWithAccessControl` by default,
  `online.configuration` reports it and download_check adds `user_legitimation` (confirmed); its hardware does not
  compile until at least one user has the runtime right "Full access", so without configured users the download stops
  at the compile (COMPILE_FAILED, nothing downloaded) and no credentials question is reached. tia-mcp creates no users
  (that needs passwords from the agent or a new dialog flow), so the automated T4 stays on the password scenario and
  the credentials flow is verified by hand (see below). [VERIFY] which user types PLCSIM Advanced 8.0 offers.

### Manual verification (person at the PC, own TIA Portal with the project, PLCSIM Advanced)
1. In TIA Portal: a project with a CPU S7-1500 FW 3.1 or later; Security settings > Users and roles: protect the
   project, create a project user (e.g. `tester`) with a role that has the PLC function rights "full access" /
   download; CPU properties > Protection & Security > Access control: "Enable access control"; compile.
2. Start a PLCSIM Advanced instance (Softbus), download once from TIA Portal so the CPU holds the user management, then
   go offline. Keep TIA Portal open (tia-mcp attaches to it).
3. tia-mcp with `--mode online --allowed-target plcsim:<instance>`, attached to that TIA. Ask the agent for
   `tia_online(action=download_check, plc=<PLC>, target={kind:plcsim, instance:<instance>})`: expect
   `configuration.access_control` = `enabled_with_access_control` (or another enabled value) and the check
   `user_legitimation` with `ok:false`, no token.
4. Repeat with `interactive_password:true`, then download with the token: the tia-mcp window "TIA Portal needs PLC
   user credentials" lists the offered user types; pick "Project user", type `tester` and its password, OK. Expect
   `downloaded:true`, `download.password = {kind: OnlineAuthenticationConfiguration, outcome: entered, user_type:
   project_user, offered: [...]}`. Record in docs/verified-facts.md which types the PLC offered and whether the
   question came at connect time or after the hardware part.
5. Download again (new token) and press Cancel: expect `PASSWORD_CANCELLED`; if TIA had already started loading,
   the message starts with "download INTERRUPTED" and names the CPU state. Download again with a wrong password:
   expect `PASSWORD_REQUIRED` with outcome `rejected`.
6. `tia_online(action=compare, ..., interactive_password:true)` and `go_online` ask the same dialog.
7. Search `%LOCALAPPDATA%\tia-mcp\logs` and the MCP client transcript for the user name and the password: no hit.
