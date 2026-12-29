# Source this in Git Bash: . scripts/env.sh — puts the pinned Rust toolchain, user-local .NET SDK
# and portable MinGW binutils (dlltool/as, needed by windows-gnu raw-dylib) on PATH for this shell only.
export PATH="$HOME/.cargo/bin:$LOCALAPPDATA/Microsoft/dotnet:$LOCALAPPDATA/Programs/mingw64-winlibs/mingw64/bin:$PATH"
export DOTNET_CLI_TELEMETRY_OPTOUT=1 DOTNET_NOLOGO=1
