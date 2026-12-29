# Dot-source in PowerShell: . scripts/env.ps1 - session-only PATH for Rust, .NET SDK and MinGW binutils.
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:LOCALAPPDATA\Microsoft\dotnet;$env:LOCALAPPDATA\Programs\mingw64-winlibs\mingw64\bin;$env:PATH"
$env:DOTNET_CLI_TELEMETRY_OPTOUT = '1'
$env:DOTNET_NOLOGO = '1'
