using System;
using System.Collections.Generic;
using System.Linq;

namespace Tia.Worker.Common
{
    /// <summary>
    /// Stable error codes carried in <c>error.data.tia_code</c> (docs/worker-protocol.md section 2,
    /// schemas/worker/ErrorData.schema.json). Exactly these 20 strings; never add one without changing
    /// <c>crates/tia-protocol</c> first.
    /// </summary>
    public static class TiaCodes
    {
        public const string NotConnected = "NOT_CONNECTED";
        public const string NoProjectOpen = "NO_PROJECT_OPEN";
        public const string NotFound = "NOT_FOUND";
        public const string AlreadyExists = "ALREADY_EXISTS";
        public const string UnsupportedOnVersion = "UNSUPPORTED_ON_VERSION";
        public const string UnsupportedByApi = "UNSUPPORTED_BY_API";
        public const string PermissionMode = "PERMISSION_MODE";
        public const string ConfirmationRequired = "CONFIRMATION_REQUIRED";
        public const string PlanStale = "PLAN_STALE";
        public const string CompileFailed = "COMPILE_FAILED";
        public const string ImportFailed = "IMPORT_FAILED";
        public const string ValidationFailed = "VALIDATION_FAILED";
        public const string OpennessException = "OPENNESS_EXCEPTION";
        public const string AwaitingUserApproval = "AWAITING_USER_APPROVAL";
        public const string TiaDialogBlocked = "TIA_DIALOG_BLOCKED";
        public const string Timeout = "TIMEOUT";
        public const string Internal = "INTERNAL";
        /// <summary>The target asks for a PLC password and none was entered (ADR-0023).</summary>
        public const string PasswordRequired = "PASSWORD_REQUIRED";
        /// <summary>The person cancelled the tia-mcp password dialog, or it timed out (ADR-0023).</summary>
        public const string PasswordCancelled = "PASSWORD_CANCELLED";
        /// <summary>The project is online with the PLC and the operation is not available in online mode (ADR-0026).</summary>
        public const string PlcOnline = "PLC_ONLINE";

        /// <summary>All codes in protocol order.</summary>
        public static readonly IReadOnlyList<string> All = new[]
        {
            NotConnected, NoProjectOpen, NotFound, AlreadyExists, UnsupportedOnVersion, UnsupportedByApi,
            PermissionMode, ConfirmationRequired, PlanStale, CompileFailed, ImportFailed, ValidationFailed,
            OpennessException, AwaitingUserApproval, TiaDialogBlocked, Timeout, Internal, PasswordRequired, PasswordCancelled, PlcOnline,
        };

        private static readonly HashSet<string> Retryable = new HashSet<string>(StringComparer.Ordinal)
        {
            NotConnected, AwaitingUserApproval, TiaDialogBlocked, Timeout, PlcOnline,
        };

        /// <summary>Default <c>retryable</c> flag; mirrors <c>ErrorCode::retryable_default</c> in tia-protocol.</summary>
        public static bool RetryableDefault(string code) => Retryable.Contains(code);

        public static bool IsKnown(string code) => All.Contains(code, StringComparer.Ordinal);
    }

    /// <summary>JSON-RPC 2.0 numeric error codes (docs/worker-protocol.md section 2).</summary>
    public static class RpcCodes
    {
        public const int ParseError = -32700;
        public const int InvalidRequest = -32600;
        public const int MethodNotFound = -32601;
        public const int InvalidParams = -32602;
        public const int InternalError = -32603;
        /// <summary>Every domain error; the meaning is in <c>data.tia_code</c>.</summary>
        public const int DomainError = -32000;
    }
}
