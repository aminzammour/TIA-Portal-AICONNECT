//! Minimal blocking MCP client over a child's stdio (newline-delimited JSON-RPC). Used by the T2
//! end-to-end tests and by the `e2e` scenario runner.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, bail};
use serde_json::{Value, json};

/// Default per-request timeout.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

/// A running `tia-mcp` child with an initialized MCP session.
pub struct McpClient {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    next_id: u64,
    stderr: Arc<Mutex<String>>,
    pub timeout: Duration,
    /// How long [`McpClient::shutdown`] waits for the server to exit before killing it.
    pub shutdown_timeout: Duration,
    pub verbose: bool,
    pub init_result: Value,
}

impl McpClient {
    /// Spawn `exe args...` with extra env and run initialize + notifications/initialized.
    pub fn start(exe: &Path, args: &[String], env: &[(String, String)]) -> anyhow::Result<McpClient> {
        let mut cmd = tia_supervisor::spawn::command(exe);
        cmd.args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in env {
            cmd.env(k, v);
        }
        let mut child = cmd
            .spawn()
            .with_context(|| format!("starting {}", exe.display()))?;
        let stdout = child.stdout.take().ok_or_else(|| anyhow!("no stdout"))?;
        let stderr = child.stderr.take().ok_or_else(|| anyhow!("no stderr"))?;
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                match line {
                    Ok(l) => {
                        if tx.send(l).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        let log = Arc::new(Mutex::new(String::new()));
        let log2 = log.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                let mut l = log2.lock().unwrap_or_else(|e| e.into_inner());
                if l.len() < 4 * 1024 * 1024 {
                    l.push_str(&line);
                    l.push('\n');
                }
            }
        });
        let stdin = child.stdin.take();
        let mut c = McpClient {
            child,
            stdin,
            lines: rx,
            next_id: 1,
            stderr: log,
            timeout: DEFAULT_TIMEOUT,
            shutdown_timeout: Duration::from_secs(20),
            verbose: false,
            init_result: Value::Null,
        };
        let init = c.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "tia-mcp-e2e", "version": env!("CARGO_PKG_VERSION")},
            }),
        )?;
        c.init_result = init;
        c.notify("notifications/initialized", json!({}))?;
        Ok(c)
    }

    /// Server log so far (stderr).
    pub fn stderr(&self) -> String {
        self.stderr.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn send(&mut self, msg: &Value) -> anyhow::Result<()> {
        let line = serde_json::to_string(msg)?;
        if self.verbose {
            eprintln!(">> {line}");
        }
        let stdin = self.stdin.as_mut().ok_or_else(|| anyhow!("stdin closed"))?;
        stdin.write_all(line.as_bytes())?;
        stdin.write_all(b"\n")?;
        stdin.flush()?;
        Ok(())
    }

    pub fn notify(&mut self, method: &str, params: Value) -> anyhow::Result<()> {
        self.send(&json!({"jsonrpc":"2.0","method":method,"params":params}))
    }

    /// OS process id of the server.
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Whether the server process is still running.
    pub fn is_running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Write one raw line (no validation; adversarial tests).
    pub fn send_raw_line(&mut self, line: &str) -> anyhow::Result<()> {
        let stdin = self.stdin.as_mut().ok_or_else(|| anyhow!("stdin closed"))?;
        stdin.write_all(line.as_bytes())?;
        stdin.write_all(b"\n")?;
        stdin.flush()?;
        Ok(())
    }

    /// Send a request without waiting; returns its id (see [`McpClient::wait_responses`]).
    pub fn start_request(&mut self, method: &str, params: Value) -> anyhow::Result<u64> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))?;
        Ok(id)
    }

    /// The next JSON line the server writes (any message), or an error on timeout / EOF.
    pub fn next_message(&mut self, limit: Duration) -> anyhow::Result<Value> {
        let line = match self.lines.recv_timeout(limit) {
            Ok(l) => l,
            Err(RecvTimeoutError::Timeout) => bail!("timeout waiting for a server message"),
            Err(RecvTimeoutError::Disconnected) => bail!("server closed stdout"),
        };
        serde_json::from_str(&line).with_context(|| {
            format!(
                "server wrote a non-JSON line on stdout: {}",
                line.chars().take(400).collect::<String>()
            )
        })
    }

    /// Wait for the responses to all `ids` (in any order); other messages are ignored.
    pub fn wait_responses(&mut self, ids: &[u64]) -> anyhow::Result<std::collections::BTreeMap<u64, Value>> {
        let mut got = std::collections::BTreeMap::new();
        let deadline = Instant::now() + self.timeout;
        while got.len() < ids.len() {
            let left = deadline.saturating_duration_since(Instant::now());
            let v = self
                .next_message(left)
                .with_context(|| format!("waiting for responses {ids:?}; server log:\n{}", self.stderr()))?;
            if let Some(id) = v.get("id").and_then(Value::as_u64)
                && ids.contains(&id)
            {
                got.insert(id, v);
            }
        }
        Ok(got)
    }

    /// Send a request and return the full JSON-RPC response object (result or error).
    pub fn raw_request(&mut self, method: &str, params: Value) -> anyhow::Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))?;
        let deadline = Instant::now() + self.timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = match self.lines.recv_timeout(left) {
                Ok(l) => l,
                Err(RecvTimeoutError::Timeout) => bail!(
                    "timeout waiting for the response to `{method}` (id {id}); server log:\n{}",
                    self.stderr()
                ),
                Err(RecvTimeoutError::Disconnected) => {
                    bail!(
                        "server closed stdout during `{method}`; server log:\n{}",
                        self.stderr()
                    )
                }
            };
            if self.verbose {
                eprintln!("<< {}", line.chars().take(4000).collect::<String>());
            }
            let v: Value = serde_json::from_str(&line)
                .with_context(|| format!("server wrote a non-JSON line on stdout: {line}"))?;
            if v.get("id").and_then(Value::as_u64) == Some(id) {
                return Ok(v);
            }
            // Notifications and server-initiated requests are ignored.
        }
    }

    /// Send a request and return its `result` (error ⇒ Err).
    pub fn request(&mut self, method: &str, params: Value) -> anyhow::Result<Value> {
        let v = self.raw_request(method, params)?;
        if let Some(e) = v.get("error") {
            bail!("`{method}` failed with JSON-RPC error {e}");
        }
        v.get("result")
            .cloned()
            .ok_or_else(|| anyhow!("response without result: {v}"))
    }

    pub fn list_tools(&mut self) -> anyhow::Result<Vec<Value>> {
        let r = self.request("tools/list", json!({}))?;
        Ok(r["tools"].as_array().cloned().unwrap_or_default())
    }

    /// `tools/call`; returns the raw CallToolResult.
    pub fn call_tool_raw(&mut self, name: &str, args: Value) -> anyhow::Result<Value> {
        self.request("tools/call", json!({"name": name, "arguments": args}))
    }

    /// `tools/call` with a request-level `_meta` object; returns the raw CallToolResult.
    pub fn call_tool_raw_with_meta(&mut self, name: &str, args: Value, meta: Value) -> anyhow::Result<Value> {
        self.request(
            "tools/call",
            json!({"name": name, "arguments": args, "_meta": meta}),
        )
    }

    /// `tools/call`; returns the envelope (structuredContent), checking that the text content and
    /// `isError` agree with it.
    pub fn call(&mut self, name: &str, args: Value) -> anyhow::Result<Value> {
        let r = self.call_tool_raw(name, args)?;
        let env = r
            .get("structuredContent")
            .cloned()
            .ok_or_else(|| anyhow!("tools/call result without structuredContent: {r}"))?;
        let ok = env
            .get("ok")
            .and_then(Value::as_bool)
            .ok_or_else(|| anyhow!("envelope without ok: {env}"))?;
        if r.get("isError").and_then(Value::as_bool) != Some(!ok) {
            bail!("isError does not match envelope.ok: {r}");
        }
        let text = r["content"][0]["text"]
            .as_str()
            .ok_or_else(|| anyhow!("no text content: {r}"))?;
        let parsed: Value = serde_json::from_str(text).context("text content is not JSON")?;
        if parsed != env {
            bail!("text content differs from structuredContent");
        }
        Ok(env)
    }

    /// Wait up to `timeout` for the server to exit on its own (stdin stays open); `None` if it still runs.
    pub fn wait_exit(&mut self, timeout: Duration) -> Option<i32> {
        let deadline = Instant::now() + timeout;
        loop {
            match self.child.try_wait() {
                Ok(Some(s)) => return s.code(),
                Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
                _ => return None,
            }
        }
    }

    /// End the server process at once (no stop, no stop report; its worker sees stdin EOF).
    pub fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.stdin.take();
    }

    /// Close stdin and wait (bounded) for the server to exit; kill it otherwise.
    pub fn shutdown(&mut self) -> Option<i32> {
        self.stdin.take();
        let deadline = Instant::now() + self.shutdown_timeout;
        loop {
            match self.child.try_wait() {
                Ok(Some(s)) => return s.code(),
                Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
                _ => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    return None;
                }
            }
        }
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            self.shutdown();
        }
    }
}
