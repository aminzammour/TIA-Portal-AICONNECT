using System;
using System.Globalization;
using System.IO;
using System.Threading;
using Newtonsoft.Json;
using Newtonsoft.Json.Linq;

namespace Tia.Worker.Common
{
    /// <summary>
    /// Line-delimited JSON-RPC 2.0 over stdin/stdout (docs/worker-protocol.md sections 1-2).
    /// <list type="bullet">
    /// <item>A reader thread parses lines; <c>$/cancel</c> is handled immediately, every request is queued on the
    /// single <see cref="OpennessThread"/> (in order, one at a time).</item>
    /// <item>Responses and notifications: one compact JSON object per line, <c>\n</c>, flushed per line; the
    /// caller supplies UTF-8 writers without BOM.</item>
    /// <item><c>worker.shutdown</c>: reply <c>{}</c>, drop queued work, return 0. EOF on stdin: finish queued work,
    /// return 0.</item>
    /// </list>
    /// </summary>
    public sealed class JsonRpcLoop
    {
        public const string ShutdownMethod = "worker.shutdown";
        public const string CancelMethod = "$/cancel";
        public const string ProgressMethod = "$/progress";

        private readonly TextReader _in;
        private readonly TextWriter _out;
        private readonly WorkerLog _log;
        private readonly Dispatcher _dispatcher;
        private readonly object _writeLock = new object();
        private readonly ManualResetEventSlim _stopped = new ManualResetEventSlim(false);
        private volatile bool _shutdown;

        public JsonRpcLoop(TextReader stdin, TextWriter stdout, WorkerLog log, Dispatcher dispatcher)
        {
            _in = stdin;
            _out = stdout;
            _log = log;
            _dispatcher = dispatcher;
        }

        /// <summary>
        /// Runs on the Openness thread after the queued work when stdin closes WITHOUT <c>worker.shutdown</c> (the server
        /// was killed or closed its pipe): the last chance to release what must outlive the worker (ADR-0027 amendment
        /// 2026-12-10: a launched TIA Portal with user interface). Exceptions are logged.
        /// </summary>
        public Action OnEndOfInput { get; set; }

        /// <summary>The Openness thread; available to handlers that need to assert affinity.</summary>
        public OpennessThread Openness { get; private set; }

        /// <summary>Runs until <c>worker.shutdown</c> or EOF. Returns the process exit code.</summary>
        public int Run()
        {
            using (Openness = new OpennessThread(_log))
            {
                var reader = new Thread(ReadLoop) { Name = "stdin-reader", IsBackground = true };
                reader.Start();
                _stopped.Wait();
                // After shutdown the reader may still block in ReadLine; it is a background thread and dies
                // with the process.
                Openness.Join(TimeSpan.FromSeconds(5));
            }
            _log.Info("worker loop finished");
            return 0;
        }

        private void ReadLoop()
        {
            try
            {
                string line;
                var first = true;
                while (!_shutdown && (line = _in.ReadLine()) != null)
                {
                    if (first)
                    {
                        // Tolerate a UTF-8 BOM some writers put at the start of the stream (we never emit one).
                        line = line.TrimStart('﻿');
                        first = false;
                    }
                    if (line.Length == 0 || string.IsNullOrWhiteSpace(line))
                        continue;
                    try
                    {
                        HandleLine(line);
                    }
                    catch (Exception e)
                    {
                        // A malformed message must never stop the loop.
                        WriteError(null, e, "request");
                    }
                }
                if (!_shutdown)
                {
                    _log.Info("stdin closed; finishing queued work");
                    var onEnd = OnEndOfInput;
                    if (onEnd != null)
                    {
                        Openness.Enqueue(null, ct =>
                        {
                            try
                            {
                                onEnd();
                            }
                            catch (Exception e)
                            {
                                _log.Incident("end of input", e);
                            }
                        });
                    }
                    Openness.CompleteAdding();
                    Openness.Join(Timeout.InfiniteTimeSpan);
                }
            }
            catch (Exception e)
            {
                _log.Incident("stdin reader", e);
                Openness.DropQueued();
            }
            finally
            {
                _stopped.Set();
            }
        }

        private void HandleLine(string line)
        {
            if (line.Length > Protocol.MaxLineChars)
            {
                WriteError(null, WorkerException.InvalidRequest("line exceeds 16 MiB; large payloads go through files"), "request");
                return;
            }
            JObject msg;
            try
            {
                using (var jr = new JsonTextReader(new StringReader(line)) { DateParseHandling = DateParseHandling.None })
                    msg = JObject.Load(jr);
            }
            catch (JsonException e)
            {
                WriteRaw(ErrorResponse(null, ErrorMapper.Build(RpcCodes.ParseError, "parse error: " + e.Message, TiaCodes.Internal, null, false, null)));
                return;
            }

            var method = (msg["method"] as JValue)?.Value as string;
            var idToken = msg["id"];
            var hasId = idToken != null && idToken.Type != JTokenType.Null;
            ulong id = 0;
            if (hasId && !TryReadId(idToken, out id))
            {
                WriteError(null, WorkerException.InvalidRequest("id must be an unsigned integer"), "request");
                return;
            }
            if ((string)msg["jsonrpc"] != "2.0" || method == null)
            {
                WriteError(hasId ? id : (ulong?)null, WorkerException.InvalidRequest("not a JSON-RPC 2.0 request"), "request");
                return;
            }

            if (!hasId)
            {
                HandleNotification(method, msg["params"]);
                return;
            }

            if (method == UiProbe.Method)
            {
                // Out of band, on this reader thread: the Openness thread may be the one a dialog blocks (AC-021).
                try
                {
                    WriteRaw(new JObject { ["jsonrpc"] = "2.0", ["id"] = id, ["result"] = UiProbe.Probe() });
                }
                catch (Exception e)
                {
                    WriteError(id, e, method);
                }
                return;
            }

            var paramsToken = msg["params"];
            var queued = Openness.Enqueue(id, token => Execute(id, method, paramsToken, token));
            if (!queued)
                _log.Warn("request " + id.ToString(CultureInfo.InvariantCulture) + " (" + method + ") ignored: worker is shutting down");
        }

        private void HandleNotification(string method, JToken raw)
        {
            if (method == CancelMethod)
            {
                try
                {
                    var p = raw?.ToObject<CancelParams>(Dispatcher.ParamsSerializer);
                    if (p == null)
                        throw new JsonSerializationException("missing params");
                    var found = Openness.Cancel(p.Id);
                    _log.Info("$/cancel " + p.Id.ToString(CultureInfo.InvariantCulture) + (found ? "" : " (not pending)"));
                }
                catch (Exception e) when (e is JsonException || e is ArgumentException || e is InvalidCastException)
                {
                    _log.Warn("ignoring malformed $/cancel: " + e.Message);
                }
                return;
            }
            _log.Warn("ignoring unknown notification " + method);
        }

        /// <summary>Runs on the Openness thread.</summary>
        private void Execute(ulong id, string method, JToken rawParams, CancellationToken token)
        {
            var ctx = new RequestContext(id, method, token, Notify);
            JToken result;
            try
            {
                result = _dispatcher.Invoke(method, rawParams, ctx);
            }
            catch (Exception e)
            {
                WriteError(id, e, method);
                return;
            }
            var response = new JObject { ["jsonrpc"] = "2.0", ["id"] = id, ["result"] = result };
            WriteRaw(response);
            if (method == ShutdownMethod)
            {
                // Reply first, then stop: queued work is dropped, the reader stops, Run() returns 0.
                _shutdown = true;
                Openness.DropQueued();
                _log.Info("worker.shutdown acknowledged");
                _stopped.Set();
            }
        }

        private void Notify(ProgressParams p)
        {
            WriteRaw(new JObject
            {
                ["jsonrpc"] = "2.0",
                ["method"] = ProgressMethod,
                ["params"] = JToken.FromObject(p, Dispatcher.ResultSerializer),
            });
        }

        private void WriteError(ulong? id, Exception e, string context)
        {
            WriteRaw(ErrorResponse(id, ErrorMapper.ToRpcError(e, _log, context)));
        }

        private static JObject ErrorResponse(ulong? id, JObject error) => new JObject
        {
            ["jsonrpc"] = "2.0",
            ["id"] = id.HasValue ? (JToken)id.Value : JValue.CreateNull(),
            ["error"] = error,
        };

        private void WriteRaw(JObject message)
        {
            // Compact serialization escapes control characters, so a message is always exactly one line.
            var text = message.ToString(Formatting.None);
            if (text.Length > Protocol.MaxLineChars)
            {
                var id = message["id"];
                var err = ErrorMapper.Build(RpcCodes.DomainError, "response exceeds 16 MiB; use an export reference",
                    TiaCodes.Internal, "large payloads must be written to the session export folder", false, null);
                text = new JObject { ["jsonrpc"] = "2.0", ["id"] = id?.DeepClone() ?? JValue.CreateNull(), ["error"] = err }.ToString(Formatting.None);
            }
            lock (_writeLock)
            {
                _out.Write(text);
                _out.Write('\n');
                _out.Flush();
            }
        }

        private static bool TryReadId(JToken token, out ulong id)
        {
            id = 0;
            if (token.Type != JTokenType.Integer)
                return false;
            try
            {
                id = token.Value<ulong>();
                return true;
            }
            catch (Exception e) when (e is OverflowException || e is FormatException || e is InvalidCastException)
            {
                return false;
            }
        }
    }
}
