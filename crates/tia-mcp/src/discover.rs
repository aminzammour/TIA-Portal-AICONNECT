//! Zero-configuration discovery (ADR-0017): which TIA Portal versions are installed, which worker
//! executables exist, which one the server uses when `--worker` / `--fake` are not given, the Openness
//! AllowList state of a worker and the default allowed project roots.
//!
//! Everything that reads the system (registry, group membership, files of the PLCSIM Advanced
//! installation) goes through [`SystemProbe`], so the decision logic is unit tested with canned
//! outputs on every platform. [`RealProbe`] only reads: `reg query`, `whoami`, `net localgroup` and
//! file metadata. Nothing here writes the registry, ACLs or groups, and nothing asks for elevation.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tia_supervisor::TiaVersion;

use crate::config::default_data_dir;
use crate::local::{OPENNESS_GROUP, openness_group_from, parse_reg_query};

/// Openness root key (installations below it, `AllowList` next to them).
pub const OPENNESS_KEY: &str = r"HKLM\SOFTWARE\Siemens\Automation\Openness";
/// AllowList key (ADR-0009, docs/verified-facts.md section 2).
pub const ALLOWLIST_KEY: &str = r"HKLM\SOFTWARE\Siemens\Automation\Openness\AllowList";
/// Folder name of the workers next to `tia-mcp.exe` and below the data dir.
pub const WORKERS_DIR: &str = "workers";
/// Folder (below the user's profile) where TIA Portal creates projects by default.
pub const DEFAULT_PROJECTS_SUBDIR: [&str; 2] = ["Documents", "Automation"];
/// Name of the PLCSIM Advanced runtime API assembly (detection only; never loaded by tia-mcp).
const PLCSIM_ADV_API: &str = "Siemens.Simatic.Simulation.Runtime.Api.x64.dll";
const CMD_TIMEOUT: Duration = Duration::from_secs(20);

// ---------------------------------------------------------------------------------------------
// System access

/// Read-only access to the parts of the system discovery and `tia-mcp setup` look at.
pub trait SystemProbe {
    /// `reg query <OPENNESS_KEY> /s` output; `Ok(None)` = the key does not exist (no Openness
    /// installed); `Err` = the registry could not be read (not Windows, reg.exe failed).
    fn openness_registry(&self) -> Result<Option<String>, String>;
    /// `reg query <ALLOWLIST_KEY> /s` output; `None` = key missing or unreadable.
    fn allowlist_registry(&self) -> Option<String>;
    /// `whoami`, `whoami /groups /fo csv /nh` and `net localgroup "Siemens TIA Openness"` outputs.
    fn group_outputs(&self) -> (Option<String>, Option<String>, Option<String>);
    /// Path of the PLCSIM Advanced runtime API, if installed.
    fn plcsim_advanced(&self) -> Option<PathBuf>;
}

/// The real system (Windows). On other platforms every query reports "not available".
#[derive(Debug, Default, Clone, Copy)]
pub struct RealProbe;

/// Run a command with a timeout; stdout when it exits with status 0.
fn run_text(program: &str, args: &[&str]) -> Option<String> {
    let mut child = tia_supervisor::spawn::command(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = out.read_to_end(&mut buf);
        buf
    });
    let deadline = Instant::now() + CMD_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let bytes = reader.join().ok()?;
    status
        .success()
        .then(|| String::from_utf8_lossy(&bytes).into_owned())
}

impl SystemProbe for RealProbe {
    fn openness_registry(&self) -> Result<Option<String>, String> {
        if !cfg!(windows) {
            return Err("TIA Portal only runs on Windows; no registry on this platform".to_owned());
        }
        // `reg query` exits 1 both for a missing key and for other errors; a query of the parent key
        // tells them apart (it exists on every machine with any Siemens Automation software).
        match run_text("reg", &["query", OPENNESS_KEY, "/s"]) {
            Some(t) => Ok(Some(t)),
            None => match run_text("reg", &["query", r"HKLM\SOFTWARE"]) {
                Some(_) => Ok(None),
                None => Err("reg.exe could not be run".to_owned()),
            },
        }
    }

    fn allowlist_registry(&self) -> Option<String> {
        if !cfg!(windows) {
            return None;
        }
        run_text("reg", &["query", ALLOWLIST_KEY, "/s"])
    }

    fn group_outputs(&self) -> (Option<String>, Option<String>, Option<String>) {
        if !cfg!(windows) {
            return (None, None, None);
        }
        (
            run_text("whoami", &[]).map(|s| s.trim().to_owned()),
            run_text("whoami", &["/groups", "/fo", "csv", "/nh"]),
            run_text("net", &["localgroup", OPENNESS_GROUP]),
        )
    }

    fn plcsim_advanced(&self) -> Option<PathBuf> {
        let base = std::env::var_os("CommonProgramFiles(x86)")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Program Files (x86)\Common Files"));
        find_file(
            &base.join("Siemens").join("PLCSIMADV").join("API"),
            PLCSIM_ADV_API,
            3,
        )
    }
}

/// A file called `name` below `dir` (depth-limited; deterministic: highest folder name first).
fn find_file(dir: &Path, name: &str, depth: usize) -> Option<PathBuf> {
    let direct = dir.join(name);
    if direct.is_file() {
        return Some(direct);
    }
    if depth == 0 {
        return None;
    }
    let mut subs: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .collect();
    // Highest (version) folder first: API/8.0 before API/3.0.
    subs.sort();
    subs.reverse();
    subs.iter().find_map(|s| find_file(s, name, depth - 1))
}

// ---------------------------------------------------------------------------------------------
// Installations

/// One installed TIA Portal Openness version.
#[derive(Debug, Clone, PartialEq)]
pub struct Installed {
    pub version: TiaVersion,
    /// The parsed `list_installations` entry.
    pub entry: Value,
}

/// TIA versions installed according to the registry. `Err` = the registry could not be read.
pub fn installed_versions(probe: &dyn SystemProbe) -> Result<Vec<Installed>, String> {
    let text = probe.openness_registry()?;
    Ok(installed_from_reg(text.as_deref().unwrap_or("")))
}

/// Pure part of [`installed_versions`]: `PortalVersion` (`V21`), else the key name (`21.0`).
pub fn installed_from_reg(text: &str) -> Vec<Installed> {
    let mut out: Vec<Installed> = parse_reg_query(text)
        .into_iter()
        .filter_map(|entry| {
            let by_portal = entry["portal_version"].as_str().and_then(|s| s.parse().ok());
            let by_key = entry["openness_version"]
                .as_str()
                .and_then(|s| s.split('.').next())
                .and_then(|s| s.parse().ok());
            by_portal.or(by_key).map(|version| Installed { version, entry })
        })
        .collect();
    out.sort_by_key(|i| i.version);
    out.dedup_by_key(|i| i.version);
    out
}

/// Openness group status (same shape as `list_installations`).
pub fn group_status(probe: &dyn SystemProbe) -> Value {
    let (user, groups, members) = probe.group_outputs();
    openness_group_from(user.as_deref(), groups.as_deref(), members.as_deref())
}

// ---------------------------------------------------------------------------------------------
// Workers

/// Where a worker was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerSource {
    /// `%LOCALAPPDATA%\tia-mcp\workers\<Ver>\`: the stable path the Openness AllowList entry is bound
    /// to (ADR-0003, ADR-0009); preferred.
    Installed,
    /// `workers\<Ver>\` next to `tia-mcp.exe` (the portable folder).
    Portable,
}

impl WorkerSource {
    pub fn as_str(self) -> &'static str {
        match self {
            WorkerSource::Installed => "installed",
            WorkerSource::Portable => "portable",
        }
    }
}

/// A worker executable on disk.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkerFound {
    pub version: TiaVersion,
    pub exe: PathBuf,
    pub source: WorkerSource,
}

/// `Worker.V21.exe`.
pub fn worker_exe_name(v: TiaVersion) -> String {
    format!("Worker.{}.exe", v.as_str())
}

/// `workers\` next to the running executable.
pub fn portable_workers_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.parent()?.join(WORKERS_DIR))
}

/// `%LOCALAPPDATA%\tia-mcp\workers` (fixed, independent of `--data-dir`: the AllowList entry is
/// bound to this path).
pub fn installed_workers_dir() -> PathBuf {
    default_data_dir().join(WORKERS_DIR)
}

/// The worker folders searched, in order of preference: installed first, then portable.
pub fn search_dirs(installed: &Path, portable: Option<&Path>) -> Vec<(WorkerSource, PathBuf)> {
    let mut v = vec![(WorkerSource::Installed, installed.to_path_buf())];
    if let Some(p) = portable
        && p != installed
    {
        v.push((WorkerSource::Portable, p.to_path_buf()));
    }
    v
}

/// Every `<dir>\<Ver>\Worker.<Ver>.exe` that exists, in the order of `dirs`.
pub fn find_workers(dirs: &[(WorkerSource, PathBuf)]) -> Vec<WorkerFound> {
    let mut out = Vec::new();
    for (source, dir) in dirs {
        for v in TiaVersion::ALL {
            let exe = dir.join(v.as_str()).join(worker_exe_name(v));
            if exe.is_file() {
                out.push(WorkerFound {
                    version: v,
                    exe,
                    source: *source,
                });
            }
        }
    }
    out
}

/// Result of [`select_worker`].
#[derive(Debug, Clone)]
pub struct Selection {
    pub chosen: WorkerFound,
    /// Warnings for the log and `tia_server(info)` (e.g. a stale installed worker).
    pub notes: Vec<String>,
}

/// Why no worker could be chosen (the server still starts; worker actions report this).
#[derive(Debug, Clone, PartialEq)]
pub struct DiscoveryError {
    pub message: String,
    pub hint: String,
}

fn list(versions: impl Iterator<Item = TiaVersion>) -> String {
    let v: Vec<&str> = versions.map(|v| v.as_str()).collect();
    if v.is_empty() {
        "none".to_owned()
    } else {
        v.join(", ")
    }
}

/// Hint shown whenever no usable worker exists.
pub const NO_WORKER_HINT: &str = "run `tia-mcp setup` from the unpacked tia-mcp folder (it installs the worker and checks \
     the system), or start tia-mcp with --worker <Worker.Vxx.exe> (or --fake for the test double)";

/// Pick the worker: the requested version, else the highest installed TIA version that has a worker
/// (SPEC 3.3). `installed` is `None` when the registry could not be read; then the highest worker is
/// used. For each version the first entry of `found` wins (installed before portable).
pub fn select_worker(
    found: &[WorkerFound],
    installed: Option<&[TiaVersion]>,
    requested: Option<TiaVersion>,
    searched: &[(WorkerSource, PathBuf)],
) -> Result<Selection, DiscoveryError> {
    let where_ = searched
        .iter()
        .map(|(_, d)| d.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let first = |v: TiaVersion| found.iter().find(|w| w.version == v).cloned();
    let mut versions_with_worker: Vec<TiaVersion> = found.iter().map(|w| w.version).collect();
    versions_with_worker.sort();
    versions_with_worker.dedup();
    let mut notes = Vec::new();
    let chosen = match requested {
        Some(v) => {
            let Some(w) = first(v) else {
                return Err(DiscoveryError {
                    message: format!(
                        "no worker for TIA {v} found (searched {where_}; workers found for: {})",
                        list(versions_with_worker.into_iter())
                    ),
                    hint: NO_WORKER_HINT.to_owned(),
                });
            };
            if let Some(inst) = installed
                && !inst.contains(&v)
            {
                notes.push(format!(
                    "TIA Portal {v} is not installed according to the registry (installed: {}); the worker will report what is missing",
                    list(inst.iter().copied())
                ));
            }
            w
        }
        None => match installed {
            Some([]) => {
                return Err(DiscoveryError {
                    message: "no TIA Portal Openness installation found in the registry".to_owned(),
                    hint: format!(
                        "install TIA Portal (V21) with the Openness option; workers found for: {}",
                        list(versions_with_worker.into_iter())
                    ),
                });
            }
            Some(inst) => {
                let best = inst.iter().rev().find_map(|v| first(*v));
                match best {
                    Some(w) => w,
                    None => {
                        return Err(DiscoveryError {
                            message: format!(
                                "no worker for the installed TIA Portal version(s) {} (workers found for: {}; searched {where_})",
                                list(inst.iter().copied()),
                                list(versions_with_worker.into_iter())
                            ),
                            hint: NO_WORKER_HINT.to_owned(),
                        });
                    }
                }
            }
            None => {
                let Some(w) = versions_with_worker.last().and_then(|v| first(*v)) else {
                    return Err(DiscoveryError {
                        message: format!("no TIA worker found (searched {where_})"),
                        hint: NO_WORKER_HINT.to_owned(),
                    });
                };
                notes.push(format!(
                    "the installed TIA Portal versions could not be read from the registry; using the highest worker ({})",
                    w.version
                ));
                w
            }
        },
    };
    Ok(Selection { chosen, notes })
}

/// Names of the files of the worker folder `dir` whose content differs from (or is missing in)
/// `other` (host exe excluded: it is replaced only on request, ADR-0003).
pub fn differing_files(portable: &Path, installed: &Path, host: &str) -> Vec<String> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(portable) else {
        return out;
    };
    let mut names: Vec<String> = rd
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    for n in names {
        if n.eq_ignore_ascii_case(host) {
            continue;
        }
        if sha256_file(&portable.join(&n)) != sha256_file(&installed.join(&n)) {
            out.push(n);
        }
    }
    out
}

/// Discovery at server start (no `--worker` / `--fake`): the chosen worker, or why none.
pub fn discover(
    probe: &dyn SystemProbe,
    requested: Option<&str>,
    installed_dir: &Path,
    portable_dir: Option<&Path>,
) -> Result<Selection, DiscoveryError> {
    let requested = match requested {
        Some(s) => Some(s.parse::<TiaVersion>().map_err(|e| DiscoveryError {
            message: e.message.clone(),
            hint: "supported versions: V19, V20, V21".to_owned(),
        })?),
        None => None,
    };
    let dirs = search_dirs(installed_dir, portable_dir);
    let found = find_workers(&dirs);
    let installed = installed_versions(probe)
        .ok()
        .map(|v| v.into_iter().map(|i| i.version).collect::<Vec<_>>());
    let mut sel = select_worker(&found, installed.as_deref(), requested, &dirs)?;
    if sel.chosen.source == WorkerSource::Installed
        && let Some(p) = found
            .iter()
            .find(|w| w.version == sel.chosen.version && w.source == WorkerSource::Portable)
    {
        let host = worker_exe_name(p.version);
        let (Some(pd), Some(id)) = (p.exe.parent(), sel.chosen.exe.parent()) else {
            return Ok(sel);
        };
        let diff = differing_files(pd, id, &host);
        if !diff.is_empty() {
            sel.notes.push(format!(
                "the installed worker {} differs from the one shipped next to tia-mcp.exe ({}: {}): run `tia-mcp setup` to update it",
                id.display(),
                pd.display(),
                diff.join(", ")
            ));
        }
    }
    Ok(sel)
}

// ---------------------------------------------------------------------------------------------
// Files: hashes and the AllowList entry format

/// Lowercase hex SHA-256 of a file.
pub fn sha256_file(p: &Path) -> Option<String> {
    let mut f = std::fs::File::open(p).ok()?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Some(hex::encode(h.finalize()))
}

/// Standard Base64 (with padding).
pub fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        s.push(T[(n >> 18) as usize & 63] as char);
        s.push(T[(n >> 12) as usize & 63] as char);
        s.push(if c.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        s.push(if c.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    s
}

/// `yyyy/MM/dd HH:mm:ss.fff` (UTC) of a time, as in the AllowList `DateModified` value.
pub fn allowlist_date(t: SystemTime) -> String {
    let d = t.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = d.as_secs();
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // Civil date from days since 1970-01-01 (H. Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}/{month:02}/{day:02} {:02}:{:02}:{:02}.{:03}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60,
        d.subsec_millis()
    )
}

/// The values an AllowList entry for `exe` must have (`Path`, `DateModified`, `FileHash`).
#[derive(Debug, Clone, PartialEq)]
pub struct AllowEntry {
    pub path: String,
    pub date_modified: String,
    pub file_hash: String,
}

/// Expected AllowList values for an existing file.
pub fn expected_entry(exe: &Path) -> Option<AllowEntry> {
    let mut f = std::fs::File::open(exe).ok()?;
    let mut bytes = Vec::new();
    f.read_to_end(&mut bytes).ok()?;
    let modified = std::fs::metadata(exe).ok()?.modified().ok()?;
    let path = std::path::absolute(exe).ok()?;
    Some(AllowEntry {
        path: path.display().to_string(),
        date_modified: allowlist_date(modified),
        file_hash: base64(&Sha256::digest(&bytes)),
    })
}

/// Parse `reg query <ALLOWLIST_KEY> /s` into entries.
pub fn parse_allowlist(text: &str) -> Vec<AllowEntry> {
    let mut out = Vec::new();
    let mut cur: Option<AllowEntry> = None;
    for line in text.lines() {
        if line.starts_with("HKEY_") {
            if let Some(e) = cur.take()
                && !e.path.is_empty()
            {
                out.push(e);
            }
            cur = Some(AllowEntry {
                path: String::new(),
                date_modified: String::new(),
                file_hash: String::new(),
            });
            continue;
        }
        let Some(e) = cur.as_mut() else { continue };
        let t = line.trim_start();
        if !line.starts_with("    ") || t.is_empty() {
            continue;
        }
        let parts: Vec<&str> = t.splitn(3, "    ").collect();
        if let [name, _ty, data] = parts.as_slice() {
            let data = data.trim().to_owned();
            match name.trim() {
                "Path" => e.path = data,
                "DateModified" => e.date_modified = data,
                "FileHash" => e.file_hash = data,
                _ => {}
            }
        }
    }
    if let Some(e) = cur
        && !e.path.is_empty()
    {
        out.push(e);
    }
    out
}

/// AllowList state of an executable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AllowState {
    /// An entry with the same path, hash and date exists: no approval prompt.
    Allowed,
    /// Entries exist for this path, but for another build (hash or date differ).
    Outdated,
    /// No entry for this path.
    Missing,
    /// The AllowList could not be read.
    Unknown,
}

pub fn allow_state(expected: &AllowEntry, registry: Option<&str>) -> AllowState {
    let Some(text) = registry else {
        return AllowState::Unknown;
    };
    let entries = parse_allowlist(text);
    let same_path: Vec<&AllowEntry> = entries
        .iter()
        .filter(|e| e.path.eq_ignore_ascii_case(&expected.path))
        .collect();
    if same_path
        .iter()
        .any(|e| e.file_hash == expected.file_hash && e.date_modified == expected.date_modified)
    {
        AllowState::Allowed
    } else if same_path.is_empty() {
        AllowState::Missing
    } else {
        AllowState::Outdated
    }
}

// ---------------------------------------------------------------------------------------------
// Default allowed roots

/// The user's profile folder (`USERPROFILE` on Windows, `HOME` elsewhere).
pub fn home_dir() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// Default allowed project roots when no `--allowed-root` is given (ADR-0017): the TIA Portal default
/// project folder `<profile>\Documents\Automation` (Windows only). The data dir and the working-copy
/// folder are always allowed in addition (`Config`).
pub fn default_project_roots(home: Option<&Path>) -> Vec<PathBuf> {
    match home {
        Some(h) if cfg!(windows) => {
            let mut p = h.to_path_buf();
            for s in DEFAULT_PROJECTS_SUBDIR {
                p.push(s);
            }
            vec![p]
        }
        _ => Vec::new(),
    }
}

/// JSON description of a selection for `tia_server(info)`.
pub fn selection_json(sel: &Selection) -> Value {
    json!({
        "discovered": true,
        "tia_version": sel.chosen.version.as_str(),
        "source": sel.chosen.source.as_str(),
        "notes": sel.notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Canned {
        reg: Result<Option<String>, String>,
    }
    impl SystemProbe for Canned {
        fn openness_registry(&self) -> Result<Option<String>, String> {
            self.reg.clone()
        }
        fn allowlist_registry(&self) -> Option<String> {
            None
        }
        fn group_outputs(&self) -> (Option<String>, Option<String>, Option<String>) {
            (None, None, None)
        }
        fn plcsim_advanced(&self) -> Option<PathBuf> {
            None
        }
    }

    const REG_V21: &str = "HKEY_LOCAL_MACHINE\\SOFTWARE\\Siemens\\Automation\\Openness\\21.0\r\n    PortalVersion    REG_SZ    V21\r\n\r\n\
HKEY_LOCAL_MACHINE\\SOFTWARE\\Siemens\\Automation\\Openness\\21.0\\PublicAPI\\21.0.0.0\\net48\r\n    AssemblyVersion    REG_SZ    21.0.0.0\r\n";
    const REG_V19: &str = "HKEY_LOCAL_MACHINE\\SOFTWARE\\Siemens\\Automation\\Openness\\19.0\r\n    (Predefinito)    REG_SZ    \r\n\r\n";

    fn touch(p: &Path, content: &[u8]) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
    }

    fn worker(dir: &Path, v: &str) -> PathBuf {
        let exe = dir.join(v).join(format!("Worker.{v}.exe"));
        touch(&exe, b"host");
        touch(&dir.join(v).join(format!("Tia.Worker.{v}.Handlers.dll")), b"h1");
        exe
    }

    #[test]
    fn installed_versions_from_registry() {
        let v = installed_from_reg(&format!("{REG_V21}{REG_V19}"));
        let vs: Vec<_> = v.iter().map(|i| i.version).collect();
        assert_eq!(vs, [TiaVersion::V19, TiaVersion::V21]);
        assert!(installed_from_reg("").is_empty());
        let probe = Canned { reg: Ok(None) };
        assert!(installed_versions(&probe).unwrap().is_empty());
        let probe = Canned { reg: Err("x".into()) };
        assert!(installed_versions(&probe).is_err());
    }

    #[test]
    fn finds_workers_installed_first() {
        let t = tempfile::tempdir().unwrap();
        let inst = t.path().join("local").join("workers");
        let port = t.path().join("pkg").join("workers");
        worker(&inst, "V21");
        worker(&port, "V21");
        worker(&port, "V19");
        touch(&port.join("V20").join("other.exe"), b"x"); // no Worker.V20.exe: ignored
        let dirs = search_dirs(&inst, Some(&port));
        let found = find_workers(&dirs);
        assert_eq!(found.len(), 3);
        assert_eq!(found[0].source, WorkerSource::Installed);
        assert_eq!(found[0].version, TiaVersion::V21);
        // Highest installed version that has a worker; the installed copy wins.
        let s = select_worker(&found, Some(&[TiaVersion::V19, TiaVersion::V21]), None, &dirs).unwrap();
        assert_eq!(s.chosen.version, TiaVersion::V21);
        assert_eq!(s.chosen.source, WorkerSource::Installed);
        // Only V19 installed: V19 (from the portable folder) although V21 has a worker.
        let s = select_worker(&found, Some(&[TiaVersion::V19]), None, &dirs).unwrap();
        assert_eq!(s.chosen.version, TiaVersion::V19);
        assert_eq!(s.chosen.source, WorkerSource::Portable);
        // Forced version.
        let s = select_worker(&found, Some(&[TiaVersion::V21]), Some(TiaVersion::V19), &dirs).unwrap();
        assert_eq!(s.chosen.version, TiaVersion::V19);
        assert!(
            s.notes.iter().any(|n| n.contains("not installed")),
            "{:?}",
            s.notes
        );
        // Registry unreadable: highest worker with a note.
        let s = select_worker(&found, None, None, &dirs).unwrap();
        assert_eq!(s.chosen.version, TiaVersion::V21);
        assert_eq!(s.notes.len(), 1);
    }

    #[test]
    fn discovery_errors_are_actionable() {
        let t = tempfile::tempdir().unwrap();
        let inst = t.path().join("none");
        let dirs = search_dirs(&inst, None);
        let e = select_worker(&[], Some(&[TiaVersion::V21]), None, &dirs).unwrap_err();
        assert!(e.message.contains("V21") && e.message.contains("none"), "{e:?}");
        assert!(e.hint.contains("tia-mcp setup"));
        let e = select_worker(&[], Some(&[]), None, &dirs).unwrap_err();
        assert!(e.message.contains("no TIA Portal Openness installation"), "{e:?}");
        let e = select_worker(&[], None, Some(TiaVersion::V20), &dirs).unwrap_err();
        assert!(e.message.contains("TIA V20"), "{e:?}");
        let e = select_worker(&[], None, None, &dirs).unwrap_err();
        assert!(e.message.contains("no TIA worker found"), "{e:?}");
        // discover(): bad version string.
        let probe = Canned {
            reg: Ok(Some(REG_V21.into())),
        };
        let e = discover(&probe, Some("V7"), &inst, None).unwrap_err();
        assert!(e.message.contains("unknown TIA version"), "{e:?}");
    }

    #[test]
    fn discover_reports_a_stale_installed_worker() {
        let t = tempfile::tempdir().unwrap();
        let inst = t.path().join("local");
        let port = t.path().join("pkg");
        worker(&inst, "V21");
        worker(&port, "V21");
        let probe = Canned {
            reg: Ok(Some(REG_V21.into())),
        };
        let s = discover(&probe, None, &inst, Some(&port)).unwrap();
        assert_eq!(s.chosen.source, WorkerSource::Installed);
        assert!(s.notes.is_empty(), "{:?}", s.notes);
        // A different host exe alone is not "stale" (kept on purpose, ADR-0003); a handler is.
        touch(&port.join("V21").join("Worker.V21.exe"), b"host2");
        assert!(
            discover(&probe, None, &inst, Some(&port))
                .unwrap()
                .notes
                .is_empty()
        );
        touch(&port.join("V21").join("Tia.Worker.V21.Handlers.dll"), b"h2");
        let s = discover(&probe, None, &inst, Some(&port)).unwrap();
        assert!(s.notes[0].contains("Tia.Worker.V21.Handlers.dll") && s.notes[0].contains("tia-mcp setup"));
        // Only a portable worker: used as is.
        let s = discover(&probe, None, &t.path().join("empty"), Some(&port)).unwrap();
        assert_eq!(s.chosen.source, WorkerSource::Portable);
        let j = selection_json(&s);
        assert_eq!(j["source"], "portable");
        assert_eq!(j["tia_version"], "V21");
    }

    #[test]
    fn base64_and_dates() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        let t = UNIX_EPOCH + Duration::from_millis(1_796_715_053_070); // 2026-12-08 07:30:53.070 UTC
        assert_eq!(allowlist_date(t), "2026/12/08 07:30:53.070");
        assert_eq!(allowlist_date(UNIX_EPOCH), "1970/01/01 00:00:00.000");
        let t = UNIX_EPOCH + Duration::from_secs(951_782_400); // 2000-02-29
        assert_eq!(allowlist_date(t), "2000/02/29 00:00:00.000");
    }

    const ALLOW: &str = "\r\nHKEY_LOCAL_MACHINE\\SOFTWARE\\Siemens\\Automation\\Openness\\AllowList\r\n\r\n\
HKEY_LOCAL_MACHINE\\SOFTWARE\\Siemens\\Automation\\Openness\\AllowList\\Worker.V21.exe\r\n\r\n\
HKEY_LOCAL_MACHINE\\SOFTWARE\\Siemens\\Automation\\Openness\\AllowList\\Worker.V21.exe\\Entry\r\n\
\x20   Path    REG_SZ    C:\\Users\\u\\AppData\\Local\\tia-mcp\\workers\\V21\\Worker.V21.exe\r\n\
\x20   DateModified    REG_SZ    2026/12/08 07:30:53.070\r\n\
\x20   FileHash    REG_SZ    vpcy=\r\n\r\n";

    #[test]
    fn allowlist_state() {
        let e = parse_allowlist(ALLOW);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].file_hash, "vpcy=");
        let mut want = AllowEntry {
            path: r"c:\users\U\AppData\Local\tia-mcp\workers\V21\Worker.V21.exe".into(),
            date_modified: "2026/12/08 07:30:53.070".into(),
            file_hash: "vpcy=".into(),
        };
        assert_eq!(allow_state(&want, Some(ALLOW)), AllowState::Allowed);
        want.file_hash = "other=".into();
        assert_eq!(allow_state(&want, Some(ALLOW)), AllowState::Outdated);
        want.path = r"D:\pkg\workers\V21\Worker.V21.exe".into();
        assert_eq!(allow_state(&want, Some(ALLOW)), AllowState::Missing);
        assert_eq!(allow_state(&want, None), AllowState::Unknown);
    }

    #[test]
    fn expected_entry_of_a_file() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("Worker.V21.exe");
        touch(&p, b"foobar");
        let e = expected_entry(&p).unwrap();
        // Base64 of SHA-256("foobar").
        assert_eq!(e.file_hash, "w6uP8Tcg6K2QR905Rms8iXTlksL6OD1KOWBxTK7wxPI=");
        assert_eq!(e.date_modified.len(), "yyyy/MM/dd HH:mm:ss.fff".len());
        assert!(e.path.ends_with("Worker.V21.exe"));
        assert!(expected_entry(&t.path().join("missing.exe")).is_none());
    }

    #[test]
    fn default_roots() {
        let h = Path::new("C:/Users/u");
        let r = default_project_roots(Some(h));
        if cfg!(windows) {
            assert_eq!(r, [h.join("Documents").join("Automation")]);
        } else {
            assert!(r.is_empty());
        }
        assert!(default_project_roots(None).is_empty());
    }
}
