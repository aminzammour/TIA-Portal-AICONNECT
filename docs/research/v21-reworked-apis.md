# V21 reworked Openness APIs (Compat/ input list)

Research date: 2026-12-08. Installed: TIA Portal V21 (`Siemens.Engineering.Base.dll` file version 2100.0.121.1).

Sources:
- **R** = Readme TIA Portal Openness, chapter "Major changes for long-term stability in TIA Portal Openness V21" (`Help\en-US\ReadmeTIAPortalOpennessenUS.zip`).
- **X** = XML IntelliSense docs `PublicAPI\V21\net48\Siemens.Engineering.*.xml` (member list checked by name).

Verification column: `X: old absent / new present` means the member-name check against the installed V21 XML docs confirmed the change. `n/i` = the assembly that would contain it is not installed on this machine (Startdrive, DCC, SINUMERIK, SiVArc, Simotion), so the entry is taken from R only.

General notes (R):
- V21 ships **only API V21**. Older Openness API versions (V17..V20) are not shipped with TIA V21, so a V19/V20-built worker cannot run against V21, and a V21-built app cannot run against older TIA. Siemens reworked these items **without a deprecation phase** in V21.
- Not supported: accessing different TIA versions in the same AppDomain -> one worker process per TIA version.

## 1. Members moved to services (`GetService<T>()`) or other types

| # | Old (V20 and earlier) | Change kind | V21 replacement | Assembly (V21) | Verified |
|---|---|---|---|---|---|
| 1 | `TiaPortal.GetFeedbackContext()` / `GetFeedbackContext(...)` | moved to service | `TiaPortal.GetService<Siemens.Engineering.AddIn.FeedbackProvider>()` | AddIn.Base | X: old absent / new present |
| 2 | `TiaPortal.GetMessageBox()` | moved to service | `TiaPortal.GetService<Siemens.Engineering.AddIn.MessageBoxProvider>()` | AddIn.Base | X: old absent / new present |
| 3 | `TiaPortal.GetProgressContext()` / `GetProgressContext(...)` | moved to service | `TiaPortal.GetService<Siemens.Engineering.AddIn.ProgressProvider>()` | AddIn.Base | X: old absent / new present |
| 4 | `Siemens.Engineering.SW.ISoftwareCompareTarget` | namespace move | `Siemens.Engineering.Compare.ISoftwareCompareTarget` | Base | X: old absent / new present |
| 5 | `ProjectBase.Graphics` | moved to service | `ProjectBase.GetService<Siemens.Engineering.Hmi.Globalization.GraphicsProvider>()` | WinCC | X: old absent / new present |
| 6 | `ProjectBase.PlantViews` | moved to service | `ProjectBase.GetService<Siemens.Engineering.HmiUnified.Cpm.PlantViewsProvider>()` | WinCCUnified | X: old absent / new present |
| 7 | `ProjectBase.IsSimulationDuringBlockCompilationEnabled` | moved to service | `ProjectBase.GetService<Siemens.Engineering.SW.PlcSimulationSettingsProvider>().IsSimulationDuringBlockCompilationEnabled` | Step7 | X: old absent / new present |
| 8 | `ProjectBase.IsVirtualPlcDuringBlockCompilationEnabled` | moved to service | `ProjectBase.GetService<Siemens.Engineering.SW.VirtualPlcSettingsProvider>().IsVirtualPlcDuringBlockCompilationEnabled` | Step7 | X: old absent / new present |
| 9 | `HW.Address.AssignProcessImageToOrganizationBlock(...)` | moved to service | `Address.GetService<Siemens.Engineering.SW.ProcessImageProvider>().AssignProcessImageToOrganizationBlock(OB)` | Step7 | X: old absent / new present |
| 10 | `Library.ProjectLibrary.ImportDcbLibrary(...)` | moved to service | `ProjectLibrary.GetService<Siemens.Engineering.MC.Drives.Dcc.DcbLibraryImporter>()` | Dcc (n/i) | R only (n/i) |
| 11 | `SiVArc.ISivarcDataBlockSource` | interface removed | use `Siemens.Engineering.IEngineeringObject` | Sivarc (n/i) | R; X: absent from installed docs |
| 12 | `SiVArc.ISivarcProgramBlockSource` | interface removed | use `IEngineeringObject` | Sivarc (n/i) | R; X: absent |
| 13 | `SiVArc.ISivarcLibraryMasterCopy` | interface removed | use `IEngineeringObject` | Sivarc (n/i) | R; X: absent |
| 14 | `SiVArc.ISivarcLibraryItem` | interface removed | use `IEngineeringObject` | Sivarc (n/i) | R; X: absent |
| 15 | `MC.Drives.Enums.ConnectOption` | namespace move | `SW.TechnologicalObjects.Motion.ConnectOption` | Step7 | X: old absent / new present |
| 16 | `Motion.AxisEncoderHardwareConnectionInterface.Connect(telegram)` | overload replaced | `.Connect(telegram, connectOption)` | Step7 (TO) | R only |
| 17 | `Motion.AxisEncoderHardwareConnectionSDRInterface.Connect(telegram)` | overload replaced | `.Connect(telegram, connectOption)` | Step7 (TO) | R only |
| 18 | `Motion.TorqueHardwareConnectionInterface.Connect(telegram)` | overload replaced | `.Connect(telegram, connectOption)` | Step7 (TO) | R only |
| 19 | `Motion.TorqueHardwareConnectionSDRInterface.Connect(telegram)` | overload replaced | `.Connect(telegram, connectOption)` | Step7 (TO) | R only |
| 20 | `deviceItem.GetService<MC.Drives.DriveObjectContainer>()` (SINUMERIK telegram access) | service replaced | `deviceItem.GetService<MC.DriveConfiguration.DriveObjectCollection>()` | Sinumerik (n/i) | R only (n/i) |

## 2. Removed without replacement

| # | Old | Change kind | Replacement | Verified |
|---|---|---|---|---|
| 21 | `Siemens.Engineering.Simotion.SimotionProvider` | service removed | none | X: absent |
| 22 | `VersionControl.Workspace.UpdateLibraryInstancesInProject` | property removed | none | X: absent |

## 3. Renamed enum members (all in `Siemens.Engineering.HW`, assembly Base)

Each old name was checked absent and each new name present in `Siemens.Engineering.Base.xml` (spot-checked: every enum, at least one old and one new member; full lists per R).

| Enum | Old member(s) | New member(s) |
|---|---|---|
| `ConnectionType` | `Endstufe` | `OutputStage` |
| `DPMasterMode` | `LessthanBetriebsartFestlegenGeaterthan` | `Undefined` |
| `FlowVelocityUnit` | `KiloMetersPerHoure`, `MetersPerHoure` | `KilometersPerHour`, `MetersPerHour` |
| `InputDelay` | `Value0Dot1microsec`, `Value0Dot2microsec`, `Value0Dot4microsec`, `Value0Dot8microsec`, `Value10microsec`, `Value12Dot8microsec`, `Value1Dot6microsec`, `Value20microsec`, `Value3Dot2microsec`, `Value6Dot4microsec` | `Value0Dot1Microseconds`, `Value0Dot2Microseconds` (*), `Value0Dot4Microseconds`, `Value0Dot8Microseconds`, `Value10Microseconds`, `Value12Dot8Microseconds`, `Value1Dot6Microseconds`, `Value20Microseconds`, `Value3Dot2Microseconds`, `Value6Dot4Microseconds` |
| `InputDelayCH0` .. `InputDelayCH7` (8 enums) | `Value0dot1micros`, `Value0dot2micros`, `Value0dot5micros`, `Value1000micros`, `Value100micros`, `Value10micros`, `Value1micros`, `Value200micros`, `Value20micros`, `Value2micros`, `Value500micros`, `Value50micros`, `Value5micros` | `Value0Dot1Microseconds`, `Value0Dot2Microseconds`, `Value0Dot5Microseconds`, `Value1000Microseconds`, `Value100Microseconds`, `Value10Microseconds`, `Value1Microseconds`, `Value200Microseconds`, `Value20Microseconds`, `Value2Microseconds`, `Value500Microseconds`, `Value50Microseconds`, `Value5Microseconds` |
| `LevelSelection` | `ActivOnHighLevel`, `ActivOnLowLevel` | `ActiveOnHighLevel`, `ActiveOnLowLevel` |
| `PortCycleTime` | `Value120Dot0Milisecond`, `Value1Dot6Milisecond`, `Value20Dot8Milisecond`, `Value3Dot2Milisecond`, `Value40Dot0Milisecond`, `Value4Dot8Milisecond`, `Value80Dot0Milisecond`, `Value8Dot0Milisecond` | same with `...Milliseconds` suffix (e.g. `Value1Dot6Milliseconds`) |
| `PressureUnit` | `FeetOfWaterAt4Celcius`, `InchesOfMercuryAt0Celcius`, `InchesOfWaterAt4Celcius`, `MillimetersOfMercuryAt0Celcius`, `MillimetersOfWaterAt4Celcius` | same with `Celsius` |
| `ProcessValue` | `TotalFraktionA`, `TotalFraktionB` | `TotalFractionA`, `TotalFractionB` |
| `SoundVelocityUnit` | `KiloMetersPerHoure`, `MetersPerHoure` | `KilometersPerHour`, `MetersPerHour` |
| `StateSignalMaintenanceActive` | `SignalMaintainceOff`, `SignalMaintainceOn` | `SignalMaintenanceOff`, `SignalMaintenanceOn` |
| `TimeOfDayLocalTimeZone` | `UtcMinus0330Newfoundland`, `UtcPlus0200HelsinkiKievRigaSofiaTallinnWilna`, `UtcPlus0500AshgabatTashkent`, `UtcPlus0530SriJayawardenepura`, `UtcPlus0630YangonRangoon` | `UtcMinus0330NewfoundlandLabrador`, `UtcPlus0200HelsinkiKyivRigaSofiaTallinnVilnius`, `UtcPlus0500AshgabatToshkent`, `UtcPlus0530SriJayawardenepuraKotte`, `UtcPlus0630Yangon` |
| `UnitsOfMeasure` | `GradPerSecond` | `DegreePerSecond` |
| `VolumeFlowUnit` | `Hektorliter{PerDay,PerHour,PerMinute,PerSecond}`, `Litre{...}`, `Milibarrel{...}`, `Miligal{...}`, `MiligalUK{...}`, `Mililiter{...}` (24 members) | `Hectoliter{...}`, `Liter{...}`, `Millibarrel{...}`, `Milligal{...}`, `MilligalUK{...}`, `Milliliter{...}` |
| `Failsafe_InputDelay` | `Value0dot4ms`, `Value0dot5ms`, `Value0dot8ms`, `Value12dot8ms`, `Value1dot6ms`, `Value3dot2ms`, `Value6dot4ms` | `Value0Dot4ms`, `Value0Dot5ms`, `Value0Dot8ms`, `Value12Dot8ms`, `Value1Dot6ms`, `Value3Dot2ms`, `Value6Dot4ms` |
| `InputDelayDI0` .. `InputDelayDI11` (12 enums) | `Value0dot001ms`, `Value0dot003ms`, `Value0dot05ms`, `Value0dot1ms`, `Value0dot4ms`, `Value0dot8ms`, `Value12dot8ms`, `Value1dot6ms`, `Value20dot0ms`, `Value3dot2ms` | same with capital `Dot` (e.g. `Value0Dot001ms`) |

(*) The readme lists the new name as `Value0dot2Microseconds`; the installed V21 XML docs contain `Value0Dot2Microseconds` (lowercase variant absent). Trust the assembly, not the readme. Re-check by reflection (`Worker.Inspect`) once the worker builds.

## 4. Changed enum values (additions)

| Enum | Change | Verified |
|---|---|---|
| `Siemens.Engineering.SW.Blocks.ProgrammingLanguage` | new member `ST` (blocks imported from SIMATIC AX / TIAX workflow) | X: present (Step7) |

## 5. Packaging changes (not member-level, but Compat/ / build relevant)

| Item | V20 | V21 |
|---|---|---|
| Openness assembly | `Siemens.Engineering.dll` (+ `Siemens.Engineering.Hmi.dll`) | modular: `Siemens.Engineering.Base.dll`, `.Step7`, `.Safety`, `.SafetyValidation`, `.WinCC` (+ `.WinCC.Extension`), `.WinCCUnified`, `.TeamcenterGateway`, `.Startdrive`, `.Dcc`, `.Sinumerik`, `.Sivarc`, `.Testsuite`, `.ScadaExporter`, `.CFC`, `.SafeKinematics` (per installed products) |
| Add-In assembly | `Siemens.Engineering.AddIn.dll` | `Siemens.Engineering.AddIn.Base`, `.Permissions`, `.Utilities`, `.Step7`, `.Safety` |
| Public key token | `d29ec89bac048f84` (Openness), `65b871d8372d6a8f` (Add-Ins) | `29bfe5fdf4ba5d3b` (both) |
| Install folder | `PublicAPI\V20\` (+ `V20.AddIn\`) | `PublicAPI\V21\net48\` (shared) |
| Registry (assembly) | `Openness\20.0\PublicAPI\20.0.0.0\` | `Openness\21.0\PublicAPI\21.0.0.0\net48\` |
| Registry (firewall) | `Openness\20.0\Whitelist\` | `Openness\AllowList\` (version-independent) |

## 6. Proposed Compat/ interface grouping (suggestion for the orchestrator)

- `IProcessImageAccess` -> #9
- `ISimulationSettings` -> #7, #8
- `IGraphicsAccess` / `IPlantViewsAccess` -> #5, #6 (HMI; only if HMI tools are in scope)
- `ICompareTargets` -> #4
- `IAddInUi` (feedback/message box/progress) -> #1-#3 (Add-In only; the worker is a standalone Openness app and likely does not need them)
- `IMotionHardwareConnection` -> #15-#19
- `IDcbLibraryImport`, `IDriveObjectAccess` -> #10, #20 (products not installed: capability `unknown`)
- `ISimotion` -> #21 (V19 only; V21 `unsupported`)
- `IVciWorkspace` -> #22
- Enum mapping tables (stable tia-mcp strings <-> per-version members) -> section 3 and 4.
