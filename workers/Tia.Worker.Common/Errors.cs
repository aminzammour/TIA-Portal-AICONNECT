using System;
using System.Reflection;
using Newtonsoft.Json;
using Newtonsoft.Json.Linq;

namespace Tia.Worker.Common
{
    /// <summary>A domain failure with a stable <see cref="TiaCodes"/> code. Handlers throw this; the loop maps it.</summary>
    public class WorkerException : Exception
    {
        public string TiaCode { get; }
        public string Hint { get; }
        public bool Retryable { get; }
        public JObject Details { get; }
        public int RpcCode { get; }

        public WorkerException(string tiaCode, string message, string hint = null, JObject details = null,
            bool? retryable = null, int rpcCode = RpcCodes.DomainError, Exception inner = null)
            : base(message, inner)
        {
            if (!TiaCodes.IsKnown(tiaCode))
                throw new ArgumentException("unknown tia_code " + tiaCode, nameof(tiaCode));
            TiaCode = tiaCode;
            Hint = hint;
            Details = details;
            Retryable = retryable ?? TiaCodes.RetryableDefault(tiaCode);
            RpcCode = rpcCode;
        }

        /// <summary>-32602 with <c>VALIDATION_FAILED</c>.</summary>
        public static WorkerException InvalidParams(string message, Exception inner = null) =>
            new WorkerException(TiaCodes.ValidationFailed, message, rpcCode: RpcCodes.InvalidParams, inner: inner);

        /// <summary>-32601 with <c>INTERNAL</c>.</summary>
        public static WorkerException MethodNotFound(string method) =>
            new WorkerException(TiaCodes.Internal, "unknown method: " + method, rpcCode: RpcCodes.MethodNotFound);

        /// <summary>-32600 with <c>INTERNAL</c>.</summary>
        public static WorkerException InvalidRequest(string message) =>
            new WorkerException(TiaCodes.Internal, message, rpcCode: RpcCodes.InvalidRequest);

        /// <summary><c>NOT_FOUND</c> with the missing path in <c>details.path</c> (same text as the fake worker).</summary>
        public static WorkerException NotFound(string path) =>
            new WorkerException(TiaCodes.NotFound, "object `" + path + "` not found", details: new JObject { ["path"] = path });

        /// <summary>-32000 <c>VALIDATION_FAILED</c> (domain validation, not params binding).</summary>
        public static WorkerException Validation(string message, string hint = null, JObject details = null) =>
            new WorkerException(TiaCodes.ValidationFailed, message, hint, details);

        /// <summary>The wrong kind of object was addressed (VALIDATION_FAILED, same text as the fake worker).</summary>
        public static WorkerException WrongKind(string path, string expected, string actual) =>
            Validation("`" + path + "` is a " + actual + ", expected " + expected, null,
                new JObject { ["path"] = path, ["expected"] = expected, ["actual"] = actual });
    }

    /// <summary>
    /// ADR-0026: an Openness call refused because the project is connected online to a PLC. Verified on V21
    /// (docs/verified-facts.md, M5 online): <c>PlcBlock.Export</c> / <c>ExportAsDocuments</c> of FC, FB and instance
    /// DBs throw <c>EngineeringTargetInvocationException</c> "Error when calling method 'Export' of type ..." whose
    /// further text says "This function is not supported in online mode."; tag tables still export. The text is
    /// localized by TIA Portal: the markers below cover the English text (verified) and the usual wording of the other
    /// UI languages (not verified, best effort); handlers that know the PLC also check <c>OnlineProvider.State</c>,
    /// which does not depend on the language. Not a degraded session: the caller goes offline and retries.
    /// </summary>
    public static class OnlineModeFailure
    {
        private static readonly string[] Markers =
        {
            "online mode", "online-modus", "onlinemodus", "modalità online", "modalita online", "mode en ligne",
            "mode online", "modo online", "modo en línea", "modo en linea", "在线模式",
        };

        public const string Hint =
            "ask the user before going offline (someone may be working online with this PLC). Then go offline in TIA Portal " +
            "(select the PLC, then Online > Go offline, or the toolbar button \"Go offline\"), or, when the server runs with " +
            "--mode online and the user agrees, call tia_online(action=go_offline, plc=<PLC>) with a token from " +
            "tia_server(action=issue_token); then repeat the same call. tia-mcp never takes offline on its own a PLC that " +
            "was put online outside it (ADR-0026)";

        /// <summary>Whether <paramref name="e"/> or one of its inner exceptions says "not supported in online mode".</summary>
        public static bool Matches(Exception e)
        {
            for (var x = e; x != null; x = x.InnerException)
            {
                var m = x.Message;
                if (string.IsNullOrEmpty(m))
                    continue;
                var lower = m.ToLowerInvariant();
                foreach (var k in Markers)
                    if (lower.IndexOf(k, StringComparison.Ordinal) >= 0)
                        return true;
            }
            return false;
        }

        /// <summary>The TIA line that names the online mode (first matching line of the exception chain), else null.</summary>
        public static string TiaLine(Exception e)
        {
            for (var x = e; x != null; x = x.InnerException)
            {
                foreach (var line in (x.Message ?? "").Split(new[] { '\r', '\n' }, StringSplitOptions.RemoveEmptyEntries))
                {
                    var lower = line.ToLowerInvariant();
                    foreach (var k in Markers)
                        if (lower.IndexOf(k, StringComparison.Ordinal) >= 0)
                            return line.Trim();
                }
            }
            return null;
        }

        /// <summary>PLC_ONLINE for <paramref name="operation"/> (e.g. "block export"); <paramref name="plc"/> null when unknown.</summary>
        public static WorkerException Create(string plc, string operation, Exception inner)
        {
            var tia = inner == null ? null : TiaLine(inner);
            var who = plc == null ? "a PLC of the project is" : "PLC `" + plc + "` is";
            var msg = who + " connected online in TIA Portal: " + (operation ?? "this operation") +
                      " is not available in online mode" + (tia != null ? " (TIA Portal: \"" + tia + "\")" : "");
            var details = new JObject { ["online_state"] = "online" };
            if (plc != null)
                details["plc"] = plc;
            if (operation != null)
                details["operation"] = operation;
            return new WorkerException(TiaCodes.PlcOnline, msg, Hint, details, inner: inner);
        }
    }

    /// <summary>
    /// Maps any exception to a JSON-RPC error object (<c>schemas/worker/RpcError.schema.json</c>).
    /// No stack trace ever leaves the worker: it is logged to stderr with an incident id, and the id is
    /// returned in <c>details.incident_id</c>. Common code has no Siemens reference, so Openness exceptions
    /// are recognised by type name (walking the base-type chain).
    /// </summary>
    public static class ErrorMapper
    {
        public static JObject ToRpcError(Exception e, WorkerLog log, string context)
        {
            e = Unwrap(e);
            if (e is WorkerException we)
            {
                var details = we.Details != null ? (JObject)we.Details.DeepClone() : null;
                if (we.InnerException != null)
                {
                    // Keep the cause for diagnosis, but only in the log.
                    var incident = log.Incident(context, we.InnerException);
                    details = details ?? new JObject();
                    details["incident_id"] = incident;
                }
                return Build(we.RpcCode, we.Message, we.TiaCode, we.Hint, we.Retryable, details);
            }
            if (e is JsonException)
                return Build(RpcCodes.InvalidParams, "invalid params: " + e.Message, TiaCodes.ValidationFailed, null, false, null);

            var id = log.Incident(context, e);
            var (code, hint) = Classify(e);
            var d = new JObject { ["incident_id"] = id, ["exception_type"] = e.GetType().FullName };
            var rpc = code == TiaCodes.Internal ? RpcCodes.InternalError : RpcCodes.DomainError;
            return Build(rpc, FirstLine(e.Message), code, hint, TiaCodes.RetryableDefault(code), d);
        }

        public static JObject Build(int rpcCode, string message, string tiaCode, string hint, bool retryable, JObject details)
        {
            return new JObject
            {
                ["code"] = rpcCode,
                ["message"] = string.IsNullOrEmpty(message) ? tiaCode : message,
                ["data"] = new JObject
                {
                    ["tia_code"] = tiaCode,
                    ["hint"] = hint == null ? JValue.CreateNull() : (JToken)hint,
                    ["retryable"] = retryable,
                    ["details"] = details ?? (JToken)JValue.CreateNull(),
                },
            };
        }

        private static Exception Unwrap(Exception e)
        {
            while ((e is TargetInvocationException || e is AggregateException) && e.InnerException != null)
                e = e.InnerException;
            return e;
        }

        /// <summary>Exception type -> (tia_code, hint). Openness types by name (see docs/verified-facts.md).</summary>
        private static (string code, string hint) Classify(Exception e)
        {
            if (e is OperationCanceledException)
                return (TiaCodes.Timeout, "the request was cancelled by the supervisor");
            if (e is TimeoutException)
                return (TiaCodes.Timeout, null);

            for (var t = e.GetType(); t != null; t = t.BaseType)
            {
                switch (t.FullName)
                {
                    case "Siemens.Engineering.EngineeringSecurityException":
                        // Raised when the Openness firewall has not (yet) approved this executable, and also when
                        // the user is not in the 'Siemens TIA Openness' group (verified-facts section 2).
                        return (TiaCodes.AwaitingUserApproval,
                            "approve the TIA Openness access prompt on the desktop or add an AllowList entry " +
                            "(also check that the user is in the local group 'Siemens TIA Openness' and signed out/in after adding)");
                    case "Siemens.Engineering.NonRecoverableException":
                        return (TiaCodes.OpennessException,
                            "TIA Portal reported a non-recoverable error; the session is degraded: call session.disconnect and connect again");
                    case "Siemens.Engineering.EngineeringNotSupportedException":
                        return (TiaCodes.UnsupportedByApi, null);
                    case "Siemens.Engineering.EngineeringObjectDisposedException":
                        return (TiaCodes.OpennessException, "the Openness object was disposed (deleted, project closed or TIA Portal exited); re-read it by path");
                    case "Siemens.Engineering.LicenseNotFoundException":
                    case "Siemens.Engineering.MissingProductsException":
                        return (TiaCodes.OpennessException, "a TIA Portal license or product option required for this operation is missing");
                    case "Siemens.Engineering.EngineeringUserAbortException":
                        return (TiaCodes.OpennessException, "the operation was aborted in TIA Portal");
                }
                if (t.FullName != null && t.FullName.StartsWith("Siemens.Engineering.", StringComparison.Ordinal))
                    return (TiaCodes.OpennessException, null);
            }
            return (TiaCodes.Internal, null);
        }

        private static string FirstLine(string s)
        {
            if (string.IsNullOrEmpty(s)) return s;
            var i = s.IndexOfAny(new[] { '\r', '\n' });
            return i < 0 ? s : s.Substring(0, i);
        }
    }
}
