using System;
using System.Collections.Concurrent;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Text;
using System.Threading;
using Newtonsoft.Json;
using Newtonsoft.Json.Linq;
using Tia.Worker.Common;

namespace Tia.Worker.Handlers
{
    /// <summary>
    /// Client side of the PLCSIM helper process (docs/worker-protocol.md section 6.3.1). Starts the helper exe on first
    /// use, ties it to this worker with the kill-on-close job (<see cref="LaunchedTiaJob.AdoptChild"/>), sends one
    /// JSON-RPC request line at a time and waits for the matching response line. Error responses come back as the same
    /// <see cref="WorkerException"/> (tia_code, hint, details, retryable), so the worker contract is unchanged. The
    /// helper's stderr is forwarded into the worker log. No PLCSIM or Openness type is referenced here.
    /// Thread-safe (one call at a time).
    /// </summary>
    internal sealed class SimHostClient
    {
        private static readonly TimeSpan ExitWait = TimeSpan.FromSeconds(15);

        private readonly string _exe;
        private readonly WorkerLog _log;
        private readonly object _lock = new object();
        private Process _proc;
        private StreamWriter _stdin;
        private BlockingCollection<string> _lines;
        private ulong _nextId;

        public SimHostClient(string exe, WorkerLog log)
        {
            _exe = exe;
            _log = log;
        }

        /// <summary>True while a helper process runs.</summary>
        public bool Running
        {
            get
            {
                lock (_lock)
                    return IsAlive();
            }
        }

        private bool IsAlive()
        {
            try { return _proc != null && !_proc.HasExited; }
            catch (InvalidOperationException) { return false; }
        }

        /// <summary>Sends <paramref name="method"/> and returns the typed result; throws the helper's error as WorkerException.</summary>
        public T Call<T>(string method, object parameters, TimeSpan timeout)
        {
            lock (_lock)
            {
                EnsureStarted();
                var id = ++_nextId;
                var request = new JObject
                {
                    ["jsonrpc"] = "2.0",
                    ["id"] = id,
                    ["method"] = method,
                    ["params"] = parameters == null ? new JObject() : JToken.FromObject(parameters, Dispatcher.ResultSerializer),
                };
                try
                {
                    _stdin.Write(request.ToString(Formatting.None));
                    _stdin.Write('\n');
                    _stdin.Flush();
                }
                catch (IOException e)
                {
                    var code = ExitCode();
                    Reset();
                    throw new WorkerException(TiaCodes.Internal, "the PLCSIM helper is not reachable (" + e.Message + ")" + code,
                        "retry: the next PLCSIM call starts a new helper", retryable: true);
                }
                var response = WaitFor(id, method, timeout);
                var error = response["error"] as JObject;
                if (error != null)
                    throw FromError(error);
                var result = response["result"] ?? new JObject();
                return result.ToObject<T>();
            }
        }

        private JObject WaitFor(ulong id, string method, TimeSpan timeout)
        {
            var sw = Stopwatch.StartNew();
            while (true)
            {
                var left = timeout - sw.Elapsed;
                string line = null;
                bool got;
                try
                {
                    got = left > TimeSpan.Zero && _lines.TryTake(out line, left);
                }
                catch (InvalidOperationException)
                {
                    got = false;
                    line = null;
                }
                if (!got)
                {
                    if (_lines.IsCompleted)
                    {
                        var code = ExitCode();
                        Reset();
                        throw new WorkerException(TiaCodes.Internal, "the PLCSIM helper exited during " + method + code,
                            "see the worker log (lines of Worker.V21.SimHost); the next PLCSIM call starts a new helper", retryable: true);
                    }
                    // The helper is ours and stuck: end it (its job ties it to us anyway) so the next call starts clean.
                    _log.Warn("PLCSIM helper did not answer " + method + " within " + (int)timeout.TotalSeconds + " s; terminating it");
                    Kill();
                    throw new WorkerException(TiaCodes.Timeout, "the PLCSIM helper did not answer " + method + " within " + (int)timeout.TotalSeconds + " s",
                        "check PLCSIM Advanced (license, Simulation Runtime Manager); instances it registered may need to be removed in PLCSIM Advanced",
                        retryable: true);
                }
                JObject msg;
                try
                {
                    msg = JObject.Parse(line);
                }
                catch (JsonException)
                {
                    _log.Warn("PLCSIM helper wrote a non-JSON line on stdout (ignored): " + Truncate(line));
                    continue;
                }
                var rid = msg["id"];
                if (rid == null || rid.Type != JTokenType.Integer || rid.Value<ulong>() != id)
                    continue; // notifications ($/progress) or a late answer to a timed-out request
                return msg;
            }
        }

        private static WorkerException FromError(JObject error)
        {
            var data = error["data"] as JObject;
            var tiaCode = (string)data?["tia_code"] ?? TiaCodes.Internal;
            if (!TiaCodes.IsKnown(tiaCode))
                tiaCode = TiaCodes.Internal;
            var hint = data?["hint"]?.Type == JTokenType.String ? (string)data["hint"] : null;
            var details = data?["details"] as JObject;
            var retryable = data?["retryable"]?.Type == JTokenType.Boolean ? (bool?)data["retryable"].Value<bool>() : null;
            var rpc = error["code"]?.Type == JTokenType.Integer ? error["code"].Value<int>() : RpcCodes.DomainError;
            return new WorkerException(tiaCode, (string)error["message"] ?? tiaCode, hint, details, retryable, rpc);
        }

        private void EnsureStarted()
        {
            if (IsAlive())
                return;
            Reset();
            if (!File.Exists(_exe))
                throw new WorkerException(TiaCodes.UnsupportedOnVersion, "PLCSIM helper not found: " + _exe,
                    "install the worker with scripts/install-worker.ps1 (it installs Worker.V21.SimHost.exe next to Worker.V21.exe)");
            var utf8 = new UTF8Encoding(false);
            var psi = new ProcessStartInfo(_exe)
            {
                UseShellExecute = false,
                CreateNoWindow = true,
                RedirectStandardInput = true,
                RedirectStandardOutput = true,
                RedirectStandardError = true,
                StandardOutputEncoding = utf8,
                StandardErrorEncoding = utf8,
                WorkingDirectory = Path.GetDirectoryName(_exe) ?? Environment.CurrentDirectory,
            };
            Process p;
            try
            {
                p = Process.Start(psi);
            }
            catch (Exception e) when (e is Win32Exception || e is InvalidOperationException || e is IOException)
            {
                throw new WorkerException(TiaCodes.Internal, "cannot start the PLCSIM helper " + _exe + ": " + e.Message);
            }
            if (p == null)
                throw new WorkerException(TiaCodes.Internal, "cannot start the PLCSIM helper " + _exe);
            LaunchedTiaJob.AdoptChild(p, "PLCSIM helper", _log);
            _proc = p;
            _stdin = new StreamWriter(p.StandardInput.BaseStream, utf8) { AutoFlush = false, NewLine = "\n" };
            var lines = new BlockingCollection<string>();
            _lines = lines;
            var stdout = p.StandardOutput;
            var stderr = p.StandardError;
            new Thread(() =>
            {
                try
                {
                    string l;
                    while ((l = stdout.ReadLine()) != null)
                        lines.Add(l);
                }
                catch (Exception e) when (e is IOException || e is ObjectDisposedException || e is InvalidOperationException)
                {
                    // pipe closed
                }
                finally
                {
                    lines.CompleteAdding();
                }
            }) { Name = "simhost-stdout", IsBackground = true }.Start();
            new Thread(() =>
            {
                try
                {
                    string l;
                    while ((l = stderr.ReadLine()) != null)
                        _log.Forward(l);
                }
                catch (Exception e) when (e is IOException || e is ObjectDisposedException || e is InvalidOperationException)
                {
                    // pipe closed
                }
            }) { Name = "simhost-stderr", IsBackground = true }.Start();
            _log.Info("PLCSIM helper started: pid " + p.Id + " (" + _exe + ")");
        }

        /// <summary>
        /// worker.shutdown to the helper (it stops and unregisters its own instances, restores the network mode and shuts
        /// the runtime API down before it answers), then waits for it to exit; terminates it if it does not. Never throws.
        /// </summary>
        public void Shutdown(TimeSpan timeout)
        {
            lock (_lock)
            {
                if (!IsAlive())
                {
                    Reset();
                    return;
                }
                try
                {
                    var id = ++_nextId;
                    _stdin.Write(new JObject { ["jsonrpc"] = "2.0", ["id"] = id, ["method"] = JsonRpcLoop.ShutdownMethod, ["params"] = new JObject() }.ToString(Formatting.None));
                    _stdin.Write('\n');
                    _stdin.Flush();
                    WaitFor(id, JsonRpcLoop.ShutdownMethod, timeout);
                    _stdin.Close();
                    if (!_proc.WaitForExit((int)ExitWait.TotalMilliseconds))
                    {
                        _log.Warn("PLCSIM helper did not exit after worker.shutdown; terminating it");
                        Kill();
                    }
                    else
                    {
                        _log.Info("PLCSIM helper exited (code " + _proc.ExitCode + ")");
                    }
                }
                catch (Exception e) when (e is WorkerException || e is IOException || e is InvalidOperationException)
                {
                    _log.Warn("PLCSIM helper shutdown: " + e.Message);
                    Kill();
                }
                Reset();
            }
        }

        private string ExitCode()
        {
            try
            {
                if (_proc != null && _proc.WaitForExit(2000))
                    return " (exit code " + _proc.ExitCode + ")";
            }
            catch (SystemException)
            {
                // unknown
            }
            return "";
        }

        private void Kill()
        {
            try
            {
                if (_proc != null && !_proc.HasExited)
                {
                    _proc.Kill();
                    _proc.WaitForExit(10000);
                }
            }
            catch (Exception e) when (e is InvalidOperationException || e is Win32Exception || e is NotSupportedException)
            {
                _log.Warn("terminating the PLCSIM helper failed: " + e.Message);
            }
            Reset();
        }

        private void Reset()
        {
            try { _stdin?.Dispose(); } catch (Exception e) when (e is IOException || e is ObjectDisposedException) { }
            try { _proc?.Dispose(); } catch (InvalidOperationException) { }
            _stdin = null;
            _proc = null;
            _lines = null;
        }

        private static string Truncate(string s) => s.Length > 200 ? s.Substring(0, 200) + "..." : s;
    }
}
