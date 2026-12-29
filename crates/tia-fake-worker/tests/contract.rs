//! Worker contract suite runner (SPEC §7.2): runs every `tests/contract/cases/*.json` against a
//! worker process and reports all failures at once.
//!
//! Depends only on std + serde_json + tia-protocol so the same runner can drive the real C# workers.
//!
//! Environment:
//! - `TIA_CONTRACT_WORKER`: worker command; either a JSON array `["prog","arg",...]` or a plain
//!   program path. Default: the `tia-fake-worker` binary built by cargo. When set, cases marked
//!   `"fake_only": true` are reported as SKIPPED (never as passed).
//! - `TIA_CONTRACT_PROJECT`: project file opened for `requires_project` cases (default
//!   `C:\fixtures\Sample.ap21`). That project must contain the sample objects the cases name
//!   (`PLC_1`, `Program blocks/Motors/FB_Motor`, `Default tag table` with `Start`/`Stop`/`MotorOn`,
//!   `UDT_Motor`, ...).
//! - `TIA_CONTRACT_CASES`: cases directory (default `<repo>/tests/contract/cases`).
//! - `TIA_CONTRACT_TIMEOUT_MS`: per-request timeout (default 30000).
//! - `TIA_CONTRACT_FILTER`: only run cases whose file name contains this text.
//! - `TIA_CONTRACT_DUMP`: when set, print every step's raw result and duration to stderr.
//!
//! Case format: `{ "name", "requires_project": bool, "fake_only"?: bool, "steps": [ { "request":
//! {"method","params"}, "capture"?: {"var": "/json/pointer"}, "expect": { "ok": bool,
//! "error_tia_code"?, "error_rpc_code"?, "result_has_keys"?: [..], "result_equals"?: {..} (subset),
//! "result_not_equals"?: {key: value}, "result_matches"?: {"/ptr": "regex"} (the string at the pointer
//! matches, same regex subset), "result_sorted"?: {"array": "/ptr", "key": "field"},
//! "result_array_contains"?: {"/ptr": [subset, ..]}, "result_len"?: {"/ptr": n},
//! "result_all_in"?: {"array": "/ptr", "key": "field", "allowed": [..]} (the array exists and every
//! element's string `field` is one of `allowed`), "export_file_matches"?: true,
//! "export_file_contains"?: "text" (the exported file, read as UTF-8, contains the text),
//! "file_contains"?: {"path", "text"} (any file, e.g. an earlier export captured as `${VAR}`, contains the text),
//! "error_message_contains"?: "text", "error_message_matches"?: "regex" (tiny std-only subset, see
//! `regex_compile`), "error_details_has_keys"?: [..] } } ], "worker_args"?: ["--fail-import", ..]
//! (fake worker only, so the case must be `fake_only`) }`. A step marked `"fake_only": true` checks a
//! fake detail inside a shared case: it is skipped (not sent) against a real worker. Strings `${VAR}` in params /
//! expectations are replaced by captured values or the built-ins `PROJECT`, `EXPORT_DIR`.
//!
//! Before the steps the runner sends `worker.hello` and `session.configure` (fresh export dir); for
//! `requires_project` cases also `session.launch {ui:false}` and `session.open_project ${PROJECT}`.
//! Each case runs in a fresh worker process, ended with `worker.shutdown`.
#![allow(clippy::disallowed_methods)] // test harness: console children of the console test runner (ADR-0027)

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tia_protocol::{Incoming, Outcome, Request, classify_worker_line, encode_line};

const DEFAULT_PROJECT: &str = r"C:\fixtures\Sample.ap21";

// ---------------------------------------------------------------------------------------------
// Minimal SHA-256 (std only), used to check export files.

fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 64];
        for (i, word) in chunk.chunks(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *x = x.wrapping_add(y);
        }
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}

#[test]
fn sha256_known_vectors() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        sha256_hex(&[b'a'; 1000]),
        "41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3"
    );
}

// ---------------------------------------------------------------------------------------------
// Worker process

struct WorkerProc {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
    next_id: u64,
    timeout: Duration,
}

fn worker_command() -> (Vec<String>, bool) {
    match std::env::var("TIA_CONTRACT_WORKER") {
        Ok(v) if !v.trim().is_empty() => {
            let argv = serde_json::from_str::<Vec<String>>(&v).unwrap_or_else(|_| vec![v.clone()]);
            (argv, true)
        }
        _ => (vec![env!("CARGO_BIN_EXE_tia-fake-worker").to_owned()], false),
    }
}

impl WorkerProc {
    fn spawn(argv: &[String], timeout: Duration) -> Result<Self, String> {
        let mut child = Command::new(&argv[0])
            .args(&argv[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot spawn worker {argv:?}: {e}"))?;
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(WorkerProc {
            child,
            stdin,
            lines: rx,
            next_id: 1,
            timeout,
        })
    }

    /// Send a request; return `Ok(result)` / `Err(error object as JSON)`.
    fn call(&mut self, method: &str, params: &Value) -> Result<Result<Value, Value>, String> {
        let id = self.next_id;
        self.next_id += 1;
        let req = Request::new(id, method, params).map_err(|e| e.to_string())?;
        let line = encode_line(&req).map_err(|e| e.to_string())?;
        self.stdin
            .write_all(line.as_bytes())
            .and_then(|()| self.stdin.flush())
            .map_err(|e| format!("write to worker failed: {e}"))?;
        let deadline = Instant::now() + self.timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = match self.lines.recv_timeout(left) {
                Ok(l) => l,
                Err(RecvTimeoutError::Timeout) => return Err(format!("`{method}` timed out")),
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(format!("worker closed stdout during `{method}`"));
                }
            };
            match classify_worker_line(&line) {
                Ok(Incoming::Notification(_)) => continue,
                Ok(Incoming::Response(r)) if r.id == Some(id) => {
                    return Ok(match r.outcome {
                        Outcome::Result(v) => Ok(v),
                        Outcome::Error(e) => Err(serde_json::to_value(e).map_err(|e| e.to_string())?),
                    });
                }
                Ok(Incoming::Response(r)) => {
                    return Err(format!("response id {:?} does not match request id {id}", r.id));
                }
                Err(e) => return Err(format!("worker wrote an invalid line ({e}): {line}")),
            }
        }
    }

    /// `worker.shutdown`, then wait for the exit (kill only this worker after 10 s). Returns how the
    /// worker ended, e.g. `shutdown closed=clean`, `shutdown failed: ...; worker killed`.
    fn finish(mut self) -> String {
        let mut how = match self.call("worker.shutdown", &json!({})) {
            Ok(Ok(v)) => format!(
                "shutdown closed={}",
                v.get("closed").and_then(Value::as_str).unwrap_or("none")
            ),
            Ok(Err(e)) => format!("shutdown error {e}"),
            Err(e) => format!("shutdown failed: {e}"),
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Ok(Some(status)) = self.child.try_wait() {
                if !status.success() {
                    how.push_str(&format!("; worker exit {status}"));
                }
                return how;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        // Only the worker process we spawned is killed, never a TIA Portal instance.
        let _ = self.child.kill();
        let _ = self.child.wait();
        how.push_str("; worker killed");
        how
    }
}

/// Image name of the TIA Portal process (`tasklist` row).
const TIA_IMAGE: &str = "Siemens.Automation.Portal.exe";

/// Whether a TIA Portal process with this pid runs (Windows `tasklist`; the image name is checked,
/// so a pid reused by another process does not count). Non-Windows: never.
fn tia_running(pid: u64) -> bool {
    if !cfg!(windows) {
        return false;
    }
    let Ok(out) = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return false;
    };
    tasklist_has_tia(&String::from_utf8_lossy(&out.stdout), pid)
}

/// True if a `tasklist /FO CSV /NH` row has this pid and the TIA Portal image.
fn tasklist_has_tia(text: &str, pid: u64) -> bool {
    let want = pid.to_string();
    text.lines().any(|l| {
        let f: Vec<&str> = l.trim().split("\",\"").map(|x| x.trim_matches('"')).collect();
        f.len() >= 2 && f[1] == want && f[0].eq_ignore_ascii_case(TIA_IMAGE)
    })
}

/// How long a TIA launched by a case may still run after the case's worker exited (real worker).
const TIA_EXIT_GRACE: Duration = Duration::from_secs(45);

// ---------------------------------------------------------------------------------------------
// Tiny regex (std only) for `error_message_matches`: literals, `.`, `\d`, `\w`, `\s`, `\<char>`,
// quantifiers `*`, `+`, `?`, `{n}`, `{n,m}`, anchors `^` / `$`. Unanchored search otherwise.

#[derive(Debug, Clone, Copy)]
enum Atom {
    Any,
    Digit,
    Word,
    Space,
    Lit(char),
}

impl Atom {
    fn matches(self, c: char) -> bool {
        match self {
            Atom::Any => true,
            Atom::Digit => c.is_ascii_digit(),
            Atom::Word => c.is_alphanumeric() || c == '_',
            Atom::Space => c.is_whitespace(),
            Atom::Lit(l) => l == c,
        }
    }
}

/// (anchored at start, pieces `(atom, min, max)`, anchored at end).
type Compiled = (bool, Vec<(Atom, usize, usize)>, bool);

fn regex_compile(pattern: &str) -> Result<Compiled, String> {
    let mut chars: Vec<char> = pattern.chars().collect();
    let start = chars.first() == Some(&'^');
    if start {
        chars.remove(0);
    }
    let end = chars.last() == Some(&'$') && !(chars.len() >= 2 && chars[chars.len() - 2] == '\\');
    if end {
        chars.pop();
    }
    let mut pieces = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let atom = match chars[i] {
            '.' => Atom::Any,
            '\\' => {
                i += 1;
                match chars.get(i) {
                    Some('d') => Atom::Digit,
                    Some('w') => Atom::Word,
                    Some('s') => Atom::Space,
                    Some(&c) => Atom::Lit(c),
                    None => return Err("trailing backslash".into()),
                }
            }
            c @ ('*' | '+' | '?' | '{') => return Err(format!("quantifier `{c}` without atom")),
            c => Atom::Lit(c),
        };
        i += 1;
        let (min, max) = match chars.get(i) {
            Some('*') => (0, usize::MAX),
            Some('+') => (1, usize::MAX),
            Some('?') => (0, 1),
            Some('{') => {
                let close = chars[i..].iter().position(|&c| c == '}').ok_or("unclosed `{`")?;
                let body: String = chars[i + 1..i + close].iter().collect();
                i += close;
                let num = |s: &str| s.trim().parse::<usize>().map_err(|e| e.to_string());
                match body.split_once(',') {
                    Some((a, b)) => (num(a)?, num(b)?),
                    None => (num(&body)?, num(&body)?),
                }
            }
            _ => {
                pieces.push((atom, 1, 1));
                continue;
            }
        };
        i += 1;
        pieces.push((atom, min, max));
    }
    Ok((start, pieces, end))
}

fn regex_here(pieces: &[(Atom, usize, usize)], s: &[char], end: bool) -> bool {
    let Some(&(atom, min, max)) = pieces.first() else {
        return !end || s.is_empty();
    };
    let mut n = 0;
    while n < max && n < s.len() && atom.matches(s[n]) {
        n += 1;
    }
    (min..=n)
        .rev()
        .any(|k| k >= min && regex_here(&pieces[1..], &s[k..], end))
}

fn regex_search(pattern: &str, text: &str) -> Result<bool, String> {
    let (start, pieces, end) = regex_compile(pattern)?;
    let s: Vec<char> = text.chars().collect();
    Ok(if start {
        regex_here(&pieces, &s, end)
    } else {
        (0..=s.len()).any(|i| regex_here(&pieces, &s[i..], end))
    })
}

#[test]
fn tiny_regex() {
    let m = |p: &str, t: &str| regex_search(p, t).unwrap();
    assert!(m(r"Row \d+:", "failed: Row 000005: Syntax error"));
    assert!(m(r"Row \d{6}: Syntax", "x Row 000012: Syntax error"));
    assert!(!m(r"Row \d{6}:", "Row 12: x"));
    assert!(m(r"^gen.*\.scl", "generating T.scl"));
    assert!(!m(r"^Row", "x Row 1"));
    assert!(m(r"error$", "Syntax error"));
    assert!(!m(r"error$", "error here"));
    assert!(m(r"a?b+c*", "xbbz"));
    assert!(regex_search("+a", "a").is_err());
}

// ---------------------------------------------------------------------------------------------
// Expectations

fn substitute(v: &Value, vars: &BTreeMap<String, Value>) -> Value {
    match v {
        Value::String(s) => {
            if let Some(name) = s.strip_prefix("${").and_then(|r| r.strip_suffix('}'))
                && let Some(val) = vars.get(name)
            {
                return val.clone();
            }
            let mut out = s.clone();
            for (k, val) in vars {
                let pat = format!("${{{k}}}");
                if out.contains(&pat) {
                    let text = val.as_str().map_or_else(|| val.to_string(), str::to_owned);
                    out = out.replace(&pat, &text);
                }
            }
            Value::String(out)
        }
        Value::Array(a) => Value::Array(a.iter().map(|x| substitute(x, vars)).collect()),
        Value::Object(o) => Value::Object(o.iter().map(|(k, x)| (k.clone(), substitute(x, vars))).collect()),
        other => other.clone(),
    }
}

/// `actual` contains `expected`: objects by subset of keys, arrays element-wise with equal length.
fn subset_match(expected: &Value, actual: &Value) -> bool {
    match (expected, actual) {
        (Value::Object(e), Value::Object(a)) => e
            .iter()
            .all(|(k, ev)| a.get(k).is_some_and(|av| subset_match(ev, av))),
        (Value::Array(e), Value::Array(a)) => {
            e.len() == a.len() && e.iter().zip(a).all(|(x, y)| subset_match(x, y))
        }
        (e, a) => e == a,
    }
}

fn check_expect(expect: &Value, outcome: &Result<Value, Value>, errors: &mut Vec<String>) {
    let want_ok = expect.get("ok").and_then(Value::as_bool).unwrap_or(true);
    match (want_ok, outcome) {
        (true, Err(e)) => {
            errors.push(format!("expected success, got error {e}"));
            return;
        }
        (false, Ok(r)) => {
            errors.push(format!("expected an error, got result {r}"));
            return;
        }
        _ => {}
    }
    if let Err(e) = outcome {
        if let Some(code) = expect.get("error_tia_code")
            && e.pointer("/data/tia_code") != Some(code)
        {
            errors.push(format!("expected tia_code {code}, got error {e}"));
        }
        let message = e.get("message").and_then(Value::as_str).unwrap_or("");
        if let Some(sub) = expect.get("error_message_contains").and_then(Value::as_str)
            && !message.contains(sub)
        {
            errors.push(format!("error message does not contain `{sub}`: {e}"));
        }
        if let Some(re) = expect.get("error_message_matches").and_then(Value::as_str) {
            match regex_search(re, message) {
                Ok(true) => {}
                Ok(false) => errors.push(format!("error message does not match /{re}/: {e}")),
                Err(why) => errors.push(format!("bad pattern /{re}/: {why}")),
            }
        }
        if let Some(keys) = expect.get("error_details_has_keys").and_then(Value::as_array) {
            for k in keys.iter().filter_map(Value::as_str) {
                if e.pointer("/data/details").and_then(|d| d.get(k)).is_none() {
                    errors.push(format!("error details lack key `{k}`: {e}"));
                }
            }
        }
        if let Some(code) = expect.get("error_rpc_code")
            && e.get("code") != Some(code)
        {
            errors.push(format!("expected JSON-RPC code {code}, got error {e}"));
        }
        return;
    }
    let Ok(result) = outcome else { return };
    if let Some(keys) = expect.get("result_has_keys").and_then(Value::as_array) {
        for k in keys.iter().filter_map(Value::as_str) {
            if result.get(k).is_none() {
                errors.push(format!("result lacks key `{k}`: {result}"));
            }
        }
    }
    if let Some(sub) = expect.get("result_equals")
        && !subset_match(sub, result)
    {
        errors.push(format!("result does not match {sub}: {result}"));
    }
    if let Some(ne) = expect.get("result_not_equals").and_then(Value::as_object) {
        for (k, v) in ne {
            if result.get(k) == Some(v) {
                errors.push(format!("result `{k}` should differ from {v}"));
            }
        }
    }
    if let Some(spec) = expect.get("result_sorted") {
        let ptr = spec.get("array").and_then(Value::as_str).unwrap_or("");
        let key = spec.get("key").and_then(Value::as_str).unwrap_or("path");
        match result.pointer(ptr).and_then(Value::as_array) {
            Some(items) => {
                let keys: Vec<&str> = items
                    .iter()
                    .map(|i| i.get(key).and_then(Value::as_str).unwrap_or(""))
                    .collect();
                if keys.windows(2).any(|w| w[0] > w[1]) {
                    errors.push(format!("`{ptr}` is not sorted by `{key}`: {keys:?}"));
                }
            }
            None => errors.push(format!("result has no array at `{ptr}`")),
        }
    }
    if let Some(map) = expect.get("result_array_contains").and_then(Value::as_object) {
        for (ptr, wanted) in map {
            let Some(items) = result.pointer(ptr).and_then(Value::as_array) else {
                errors.push(format!("result has no array at `{ptr}`"));
                continue;
            };
            for w in wanted.as_array().into_iter().flatten() {
                if !items.iter().any(|i| subset_match(w, i)) {
                    errors.push(format!("`{ptr}` has no element matching {w}"));
                }
            }
        }
    }
    if let Some(spec) = expect.get("result_all_in") {
        let ptr = spec.get("array").and_then(Value::as_str).unwrap_or("");
        let key = spec.get("key").and_then(Value::as_str).unwrap_or("kind");
        let allowed: Vec<&str> = spec
            .get("allowed")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        match result.pointer(ptr).and_then(Value::as_array) {
            Some(items) => {
                for i in items {
                    let v = i.get(key).and_then(Value::as_str);
                    if !v.is_some_and(|v| allowed.contains(&v)) {
                        errors.push(format!(
                            "`{ptr}` element has `{key}` = {v:?}, not in the allowed set: {i}"
                        ));
                    }
                }
            }
            None => errors.push(format!("result has no array at `{ptr}`")),
        }
    }
    if let Some(map) = expect.get("result_matches").and_then(Value::as_object) {
        for (ptr, re) in map {
            let re = re.as_str().unwrap_or_default();
            match result.pointer(ptr).and_then(Value::as_str) {
                Some(text) => match regex_search(re, text) {
                    Ok(true) => {}
                    Ok(false) => errors.push(format!("`{ptr}` = {text:?} does not match /{re}/")),
                    Err(why) => errors.push(format!("bad pattern /{re}/: {why}")),
                },
                None => errors.push(format!("result has no string at `{ptr}`")),
            }
        }
    }
    if let Some(map) = expect.get("result_len").and_then(Value::as_object) {
        for (ptr, n) in map {
            let len = result.pointer(ptr).and_then(Value::as_array).map(Vec::len);
            if len.map(|l| l as u64) != n.as_u64() {
                errors.push(format!("`{ptr}` has length {len:?}, expected {n}"));
            }
        }
    }
    if expect.get("export_file_matches").and_then(Value::as_bool) == Some(true) {
        let path = result.get("path").and_then(Value::as_str).unwrap_or("");
        match std::fs::read(path) {
            Ok(bytes) => {
                if result.get("bytes").and_then(Value::as_u64) != Some(bytes.len() as u64) {
                    errors.push(format!(
                        "export `{path}` has {} bytes, result says {}",
                        bytes.len(),
                        result["bytes"]
                    ));
                }
                let sha = sha256_hex(&bytes);
                if result.get("sha256").and_then(Value::as_str) != Some(sha.as_str()) {
                    errors.push(format!(
                        "export `{path}` sha256 is {sha}, result says {}",
                        result["sha256"]
                    ));
                }
            }
            Err(e) => errors.push(format!("cannot read export file `{path}`: {e}")),
        }
    }
    if let Some(needle) = expect.get("export_file_contains").and_then(Value::as_str) {
        let path = result.get("path").and_then(Value::as_str).unwrap_or("");
        match std::fs::read(path) {
            Ok(bytes) => {
                if !String::from_utf8_lossy(&bytes).contains(needle) {
                    errors.push(format!("export `{path}` does not contain `{needle}`"));
                }
            }
            Err(e) => errors.push(format!("cannot read export file `{path}`: {e}")),
        }
    }
    if let Some(fc) = expect.get("file_contains").and_then(Value::as_object) {
        let path = fc.get("path").and_then(Value::as_str).unwrap_or("");
        let needle = fc.get("text").and_then(Value::as_str).unwrap_or("");
        match std::fs::read(path) {
            Ok(bytes) => {
                if !String::from_utf8_lossy(&bytes).contains(needle) {
                    errors.push(format!("file `{path}` does not contain `{needle}`"));
                }
            }
            Err(e) => errors.push(format!("cannot read file `{path}`: {e}")),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Runner

enum CaseOutcome {
    Pass,
    Skipped(String),
    Fail(Vec<String>),
}

fn fresh_export_dir(case: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let safe: String = case
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let dir = std::env::temp_dir().join(format!("tia-contract-{}-{safe}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create export dir");
    dir
}

fn run_case(case: &Value, file: &str, argv: &[String], real: bool, timeout: Duration) -> CaseOutcome {
    if real && case.get("fake_only").and_then(Value::as_bool) == Some(true) {
        return CaseOutcome::Skipped("fake_only case against a real worker".into());
    }
    let export_dir = fresh_export_dir(file);
    let project = std::env::var("TIA_CONTRACT_PROJECT").unwrap_or_else(|_| DEFAULT_PROJECT.to_owned());
    let mut vars = BTreeMap::new();
    vars.insert("PROJECT".to_owned(), json!(project));
    vars.insert("EXPORT_DIR".to_owned(), json!(export_dir.to_string_lossy()));

    // Extra fault flags (fake worker only; such cases must be `fake_only`).
    let mut argv = argv.to_vec();
    if let Some(extra) = case.get("worker_args").and_then(Value::as_array) {
        if real {
            return CaseOutcome::Fail(vec!["`worker_args` needs `fake_only: true`".into()]);
        }
        argv.extend(extra.iter().filter_map(Value::as_str).map(str::to_owned));
    }
    let mut w = match WorkerProc::spawn(&argv, timeout) {
        Ok(w) => w,
        Err(e) => return CaseOutcome::Fail(vec![e]),
    };
    let mut failures = Vec::new();
    let mut preamble = vec![
        (
            "worker.hello",
            json!({"protocol_version": 1, "client": "tia-contract/0.1.0"}),
        ),
        (
            "session.configure",
            json!({"export_dir": export_dir.to_string_lossy()}),
        ),
    ];
    if case.get("requires_project").and_then(Value::as_bool) == Some(true) {
        preamble.push(("session.launch", json!({"ui": false})));
        preamble.push(("session.open_project", json!({"path": project})));
    }
    // TIA instances launched by this case and how its sessions ended (diagnostics + exit check).
    let mut launched: Vec<u64> = Vec::new();
    // TIA_CONTRACT_DUMP=1: print every step's raw result and time (first look at a new method on T3).
    let dump = std::env::var_os("TIA_CONTRACT_DUMP").is_some();
    let mut endings: Vec<String> = Vec::new();
    for (method, params) in &preamble {
        match w.call(method, params) {
            Ok(Ok(r)) => note_session(method, &r, &mut launched, &mut endings),
            Ok(Err(e)) => failures.push(format!("preamble `{method}` failed: {e}")),
            Err(e) => failures.push(format!("preamble `{method}`: {e}")),
        }
    }
    if failures.is_empty() {
        let steps = case
            .get("steps")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for (i, step) in steps.iter().enumerate() {
            // Fake-only steps (fake details of a shared case) are skipped against a real worker.
            if real && step.get("fake_only").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let method = step
                .pointer("/request/method")
                .and_then(Value::as_str)
                .unwrap_or("");
            let params = substitute(step.pointer("/request/params").unwrap_or(&json!({})), &vars);
            let started = std::time::Instant::now();
            let outcome = match w.call(method, &params) {
                Ok(o) => o,
                Err(e) => {
                    failures.push(format!("step {i} `{method}`: {e}"));
                    break;
                }
            };
            if dump {
                let body = match &outcome {
                    Ok(r) => r.to_string(),
                    Err(e) => format!("error {e}"),
                };
                eprintln!(
                    "DUMP {file} step {i} `{method}` {} ms: {}",
                    started.elapsed().as_millis(),
                    body.chars().take(20_000).collect::<String>()
                );
            }
            if let Ok(r) = &outcome {
                note_session(method, r, &mut launched, &mut endings);
            }
            let expect = substitute(step.get("expect").unwrap_or(&json!({})), &vars);
            let mut errs = Vec::new();
            check_expect(&expect, &outcome, &mut errs);
            failures.extend(errs.into_iter().map(|e| format!("step {i} `{method}`: {e}")));
            if let (Some(cap), Ok(result)) = (step.get("capture").and_then(Value::as_object), &outcome) {
                for (var, ptr) in cap {
                    match ptr.as_str().and_then(|p| result.pointer(p)) {
                        Some(v) => {
                            vars.insert(var.clone(), v.clone());
                        }
                        None => {
                            failures.push(format!("step {i} `{method}`: cannot capture `{var}` at {ptr}"))
                        }
                    }
                }
            }
        }
    }
    endings.push(w.finish());
    let _ = std::fs::remove_dir_all(&export_dir);
    let ended = endings.join(", ");
    if launched.is_empty() {
        eprintln!("case {file}: tia_pid=none {ended}");
    }
    for pid in &launched {
        eprintln!("case {file}: tia_pid={pid} {ended}");
        if real {
            let start = Instant::now();
            while tia_running(*pid) && start.elapsed() < TIA_EXIT_GRACE {
                std::thread::sleep(Duration::from_millis(500));
            }
            if tia_running(*pid) {
                eprintln!(
                    "case {file}: tia_pid={pid} STILL RUNNING {} s after the worker exited",
                    TIA_EXIT_GRACE.as_secs()
                );
                failures.push(format!(
                    "launched TIA Portal pid {pid} still running {} s after the worker exited ({ended})",
                    TIA_EXIT_GRACE.as_secs()
                ));
            }
        }
    }
    if failures.is_empty() {
        CaseOutcome::Pass
    } else {
        CaseOutcome::Fail(failures)
    }
}

fn cases_dir() -> PathBuf {
    std::env::var_os("TIA_CONTRACT_CASES")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/contract/cases"))
}

#[test]
fn contract_suite() {
    let dir = cases_dir();
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("cannot read cases dir {}: {e}", dir.display()))
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    files.sort();
    let filter = std::env::var("TIA_CONTRACT_FILTER").unwrap_or_default();
    let (argv, real) = worker_command();
    let timeout = Duration::from_millis(
        std::env::var("TIA_CONTRACT_TIMEOUT_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(30_000),
    );
    assert!(
        !filter.is_empty() || files.len() >= 15,
        "expected at least 15 contract cases in {}, found {}",
        dir.display(),
        files.len()
    );
    let (mut pass, mut skipped, mut report) = (0, 0, Vec::new());
    for f in &files {
        let file = f.file_name().unwrap().to_string_lossy().into_owned();
        if !file.contains(&filter) {
            continue;
        }
        let text = std::fs::read_to_string(f).unwrap();
        let case: Value = match serde_json::from_str(&text) {
            Ok(c) => c,
            Err(e) => {
                report.push(format!("{file}: invalid JSON: {e}"));
                continue;
            }
        };
        let name = case
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(&file)
            .to_owned();
        match run_case(&case, &file, &argv, real, timeout) {
            CaseOutcome::Pass => pass += 1,
            CaseOutcome::Skipped(why) => {
                skipped += 1;
                eprintln!("SKIPPED {file} ({name}): {why}");
            }
            CaseOutcome::Fail(errs) => {
                for e in errs {
                    report.push(format!("{file} ({name}): {e}"));
                }
            }
        }
    }
    eprintln!(
        "contract suite against {argv:?}: {pass} passed, {skipped} skipped, {} failure(s)",
        report.len()
    );
    assert!(report.is_empty(), "contract failures:\n{}", report.join("\n"));
}

/// Records the pid of a successful `session.launch` and the `closed` of a `session.disconnect`.
fn note_session(method: &str, result: &Value, launched: &mut Vec<u64>, endings: &mut Vec<String>) {
    match method {
        "session.launch" => {
            if let Some(pid) = result.get("tia_pid").and_then(Value::as_u64) {
                launched.push(pid);
            }
        }
        "session.disconnect" => endings.push(format!(
            "disconnect closed={}",
            result.get("closed").and_then(Value::as_str).unwrap_or("none")
        )),
        _ => {}
    }
}

#[test]
fn tasklist_rows_need_pid_and_tia_image() {
    let row = "\"Siemens.Automation.Portal.exe\",\"10824\",\"Console\",\"1\",\"812.004 K\"\r\n";
    assert!(tasklist_has_tia(row, 10824));
    assert!(!tasklist_has_tia(row, 1082));
    // T3 run 20261208-132958-t3e: the pid of an exited TIA was reused by svchost.
    let reused = "\"svchost.exe\",\"10824\",\"Services\",\"0\",\"56.692 K\"\r\n";
    assert!(!tasklist_has_tia(reused, 10824));
    assert!(!tasklist_has_tia(
        "Informazioni: nessuna attivita in esecuzione.\r\n",
        10824
    ));
}

#[test]
fn session_endings_are_recorded() {
    let (mut l, mut e) = (Vec::new(), Vec::new());
    note_session(
        "session.launch",
        &json!({"tia_pid": 7, "mode": "launched"}),
        &mut l,
        &mut e,
    );
    note_session("session.attach", &json!({"tia_pid": 8}), &mut l, &mut e);
    note_session(
        "session.disconnect",
        &json!({"closed": "forced", "tia_pid": 7}),
        &mut l,
        &mut e,
    );
    note_session("session.disconnect", &json!({}), &mut l, &mut e);
    assert_eq!(l, [7]);
    assert_eq!(e, ["disconnect closed=forced", "disconnect closed=none"]);
}
