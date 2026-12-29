# Third-party components

Rust dependencies and their licenses are enforced by `cargo deny check licenses` (see `deny.toml`); this file lists the direct ones.

| Component | Use | License |
|---|---|---|
| rmcp | MCP server SDK | Apache-2.0 / MIT (verify with cargo deny) |
| tokio, serde, serde_json, schemars, clap, thiserror, anyhow, tracing | runtime, serialization, CLI | MIT / Apache-2.0 |
| quick-xml, roxmltree, rayon, sha2, hex, toml | XML, parallelism, hashing, config | MIT / Apache-2.0 |
| miniz_oxide (+ adler2) | raw DEFLATE for reading `.s7dcl.zip` SD exports in `tia-verify` (lad-loop) | MIT / Zlib / Apache-2.0 (adler2: 0BSD / MIT / Apache-2.0) |
| proptest, criterion, jsonschema, tempfile | tests and benchmarks (dev) | MIT / Apache-2.0 |
| Microsoft.NETFramework.ReferenceAssemblies (NuGet) | net48 build-time reference assemblies, not shipped | MIT |
| Siemens TIA Portal Openness | referenced at build/run time from the local installation, never committed or shipped | Siemens license |
| rfd (+ windows-sys, raw-window-handle, log) | Windows folder dialog of `tia-mcp setup` only (ADR-0017), compiled into `tia-mcp.exe` on Windows | MIT (windows-sys, raw-window-handle, log: MIT / Apache-2.0) |
| eframe / egui (glow backend), winit, tray-icon (muda), tauri-winrt-notification | `tia-mcp-control.exe` only (ADR-0024): window, tray icon, notifications; Windows only | MIT / Apache-2.0 (winit: Apache-2.0) |
| Newtonsoft.Json (NuGet) | worker JSON-RPC; `Newtonsoft.Json.dll` is shipped in the portable release (`workers\V21\`) | MIT |
