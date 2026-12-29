# ADR-0002 — C# worker toolchain and Openness assembly loading

Date: 2026-12-08. Status: accepted.

## Context
No Visual Studio / MSBuild on the machine, no admin rights. Workers must target .NET Framework 4.8 (Openness V21 net48 assemblies).

## Decision
- Build workers with a user-local .NET 8 SDK (`%LOCALAPPDATA%\Microsoft\dotnet`, installed by dotnet-install.ps1) using SDK-style csproj `TargetFramework=net48` and the NuGet package `Microsoft.NETFramework.ReferenceAssemblies` (no targeting pack needed). Verified: a net48 exe referencing `Siemens.Engineering.Base.dll` (HintPath, `Private=False`) builds with 0 warnings.
- All scripts set `DOTNET_CLI_TELEMETRY_OPTOUT=1` and `DOTNET_NOLOGO=1` (SPEC §9.9: no telemetry).
- Openness assemblies are **not** in the GAC (verified: `FileNotFoundException` for `Siemens.Engineering.Base, Version=21.0.0.0, PublicKeyToken=29bfe5fdf4ba5d3b` without a resolver). The worker installs an `AppDomain.AssemblyResolve` handler before touching any Siemens type, resolving `Siemens.Engineering.*` from the directory given in the registry value `HKLM\SOFTWARE\Siemens\Automation\Openness\21.0\PublicAPI\21.0.0.0\net48\Siemens.Engineering.Base` (overridable by `TIA_PUBLICAPI_V21`).

## Consequences
NuGet restore needs network once at first build (package cached afterwards). No Siemens binaries are ever copied to the output folder.
