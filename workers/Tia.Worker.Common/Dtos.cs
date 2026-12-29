using System.Collections.Generic;
using Newtonsoft.Json;

namespace Tia.Worker.Common
{
    // Hand-written DTOs mirroring crates/tia-protocol (schemas/worker/*.schema.json). Params are read with
    // MissingMemberHandling.Error (= serde deny_unknown_fields); optional result fields are omitted when null
    // (= skip_serializing_if Option::is_none). A contract test must validate them against the schemas.

    /// <summary>Protocol constants.</summary>
    public static class Protocol
    {
        /// <summary><c>tia_protocol::PROTOCOL_VERSION</c>.</summary>
        public const uint Version = 1;
        /// <summary>Maximum line length in either direction (docs/worker-protocol.md section 1).</summary>
        public const int MaxLineChars = 16 * 1024 * 1024;
    }

    /// <summary>
    /// <c>worker.shutdown</c> params (<c>ShutdownParams</c>, ADR-0027). <c>{}</c> keeps the old meaning; with
    /// <c>keep_unsaved</c> a launched TIA Portal whose project has unsaved changes is left running; with <c>keep_ui</c>
    /// (amendment 2026-12-10) a launched TIA Portal WITH user interface is always left running.
    /// </summary>
    public sealed class ShutdownParams
    {
        /// <summary><c>worker.hello.features</c> entry: this worker accepts <c>keep_unsaved</c>.</summary>
        public const string Feature = "shutdown_keep_unsaved";

        /// <summary><c>worker.hello.features</c> entry: this worker accepts <c>keep_ui</c>.</summary>
        public const string FeatureKeepUi = "shutdown_keep_ui";

        [JsonProperty("keep_unsaved")]
        public bool KeepUnsaved { get; set; }

        [JsonProperty("keep_ui")]
        public bool KeepUi { get; set; }
    }

    /// <summary><c>EmptyParams</c> (<c>{}</c>, no members allowed).</summary>
    public sealed class EmptyParams
    {
    }

    /// <summary><c>EmptyResult</c> (<c>{}</c>).</summary>
    public sealed class EmptyResult
    {
        public static readonly EmptyResult Instance = new EmptyResult();
    }

    /// <summary><c>worker.hello</c> params (<c>HelloParams.schema.json</c>).</summary>
    public sealed class HelloParams
    {
        [JsonProperty("protocol_version", Required = Required.Always)]
        public uint ProtocolVersion { get; set; }

        /// <summary><c>tia-mcp/&lt;semver&gt;</c>.</summary>
        [JsonProperty("client", Required = Required.Always)]
        public string Client { get; set; }
    }

    /// <summary>Capability status strings (<c>CapabilityStatus</c>).</summary>
    public static class CapabilityStatus
    {
        public const string Supported = "supported";
        public const string Unsupported = "unsupported";
        public const string Unknown = "unknown";
    }

    /// <summary>One entry of the capability matrix (<c>Capability</c>).</summary>
    public sealed class Capability
    {
        [JsonProperty("status", Required = Required.Always)]
        public string Status { get; set; }

        [JsonProperty("reason", NullValueHandling = NullValueHandling.Ignore)]
        public string Reason { get; set; }

        /// <summary>Minimum TIA version supporting the feature, e.g. <c>V21.1</c>.</summary>
        [JsonProperty("min_version", NullValueHandling = NullValueHandling.Ignore)]
        public string MinVersion { get; set; }

        public static Capability Supported() => new Capability { Status = CapabilityStatus.Supported };

        public static Capability Unsupported(string reason, string minVersion = null) =>
            new Capability { Status = CapabilityStatus.Unsupported, Reason = reason, MinVersion = minVersion };

        public static Capability Unknown(string reason) => new Capability { Status = CapabilityStatus.Unknown, Reason = reason };
    }

    /// <summary><c>worker.hello</c> result (<c>HelloResult.schema.json</c>).</summary>
    public sealed class HelloResult
    {
        [JsonProperty("protocol_version")]
        public uint ProtocolVersion { get; set; }

        /// <summary><c>Worker.V21</c>, ...</summary>
        [JsonProperty("worker")]
        public string Worker { get; set; }

        /// <summary>Version of the handlers DLL (the part that changes often, ADR-0003).</summary>
        [JsonProperty("worker_version")]
        public string WorkerVersion { get; set; }

        /// <summary>Version of the stable host exe (ADR-0003). Extra field; HelloResult allows additional properties.</summary>
        [JsonProperty("host_version", NullValueHandling = NullValueHandling.Ignore)]
        public string HostVersion { get; set; }

        [JsonProperty("tia_version")]
        public string TiaVersion { get; set; }

        [JsonProperty("tia_build", NullValueHandling = NullValueHandling.Ignore)]
        public string TiaBuild { get; set; }

        [JsonProperty("pid")]
        public uint Pid { get; set; }

        [JsonProperty("capabilities")]
        public SortedDictionary<string, Capability> Capabilities { get; set; }

        /// <summary>Protocol features beyond the method table (<c>ui_probe</c>: <c>$/probe_ui</c>, AC-021).</summary>
        [JsonProperty("features", NullValueHandling = NullValueHandling.Ignore)]
        public List<string> Features { get; set; }
    }

    /// <summary>Per-session timeout overrides (<c>SessionTimeouts</c>).</summary>
    public sealed class SessionTimeouts
    {
        [JsonProperty("default_ms", Required = Required.Always)]
        public ulong DefaultMs { get; set; }

        [JsonProperty("long_ms", Required = Required.Always)]
        public ulong LongMs { get; set; }
    }

    /// <summary><c>session.configure</c> params (<c>ConfigureParams.schema.json</c>).</summary>
    public sealed class ConfigureParams
    {
        /// <summary>Absolute filesystem path of the per-session export folder.</summary>
        [JsonProperty("export_dir", Required = Required.Always)]
        public string ExportDir { get; set; }

        [JsonProperty("timeouts")]
        public SessionTimeouts Timeouts { get; set; }

        /// <summary>ADR-0020: wrap transactional write methods in ExclusiveAccess + Transaction (edit strategy direct).</summary>
        [JsonProperty("transactions")]
        public bool? Transactions { get; set; }
    }

    /// <summary><c>SessionMode</c> strings.</summary>
    public static class SessionMode
    {
        public const string Launched = "launched";
        public const string Attached = "attached";
        public const string None = "none";
    }

    /// <summary><c>DisconnectClose</c> strings: how a disconnect ended the TIA Portal connection.</summary>
    public static class DisconnectClose
    {
        /// <summary>Launched by this worker; it exited within the grace period.</summary>
        public const string Clean = "clean";
        /// <summary>Launched with UI; Dispose does not end a UI instance (V21), so its main window was asked to close and it exited.</summary>
        public const string WindowClosed = "window_closed";
        /// <summary>Launched by this worker; still running after the grace period, so it was terminated.</summary>
        public const string Forced = "forced";
        /// <summary>Launched by this worker; still running and terminating it failed.</summary>
        public const string Failed = "failed";
        /// <summary>Attached: only detached, left running.</summary>
        public const string Detached = "detached";
        /// <summary>The process had already exited.</summary>
        public const string Exited = "exited";
        /// <summary>worker.shutdown with keep_unsaved: launched, its project has unsaved changes, left running (ADR-0027).</summary>
        public const string KeptOpen = "kept_open";
    }

    /// <summary><c>session.close_project</c> result (<c>CloseProjectResult</c>); <c>{}</c> when this call closed the project.</summary>
    public sealed class CloseProjectResult
    {
        /// <summary>The project had already been closed in TIA Portal (not through tia-mcp); nothing was closed.</summary>
        [JsonProperty("already_closed", DefaultValueHandling = DefaultValueHandling.Ignore)]
        public bool AlreadyClosed { get; set; }

        [JsonProperty("note", NullValueHandling = NullValueHandling.Ignore)]
        public string Note { get; set; }
    }

    /// <summary><c>session.disconnect</c> result (<c>DisconnectResult</c>); <c>{}</c> when not connected.</summary>
    public sealed class DisconnectResult
    {
        [JsonProperty("closed", NullValueHandling = NullValueHandling.Ignore)]
        public string Closed { get; set; }

        [JsonProperty("tia_pid", NullValueHandling = NullValueHandling.Ignore)]
        public uint? TiaPid { get; set; }

        /// <summary>ADR-0027: a launched TIA Portal without user interface had unsaved changes and was closed: they are lost.</summary>
        [JsonProperty("unsaved_lost", DefaultValueHandling = DefaultValueHandling.Ignore)]
        public bool UnsavedLost { get; set; }

        /// <summary>closed = kept_open: the project of the instance left running had unsaved changes (amendment 2026-12-10).</summary>
        [JsonProperty("unsaved_changes", DefaultValueHandling = DefaultValueHandling.Ignore)]
        public bool UnsavedChanges { get; set; }

        /// <summary>
        /// <c>Project.IsModified</c> could not be read (e.g. the project object was disposed because the person or another
        /// client closed it): whether there were unsaved changes is unknown. The action stays conservative (treated as
        /// changed), but <see cref="UnsavedChanges"/> is then left false and <see cref="UnsavedLost"/> is a guess.
        /// </summary>
        [JsonProperty("unsaved_unknown", DefaultValueHandling = DefaultValueHandling.Ignore)]
        public bool UnsavedUnknown { get; set; }
    }

    /// <summary>Currently open project (<c>ProjectInfo</c>).</summary>
    public sealed class ProjectInfo
    {
        [JsonProperty("name")]
        public string Name { get; set; }

        [JsonProperty("path")]
        public string Path { get; set; }

        [JsonProperty("modified")]
        public bool Modified { get; set; }

        /// <summary>Culture of the project editing language (ADR-0030), null when unreadable.</summary>
        [JsonProperty("editing_culture", NullValueHandling = NullValueHandling.Ignore)]
        public string EditingCulture { get; set; }
    }

    /// <summary>Result of <c>session.status</c> and the session-changing methods (<c>SessionStatus.schema.json</c>).</summary>
    public sealed class SessionStatus
    {
        [JsonProperty("connected")]
        public bool Connected { get; set; }

        [JsonProperty("mode")]
        public string Mode { get; set; } = SessionMode.None;

        [JsonProperty("tia_pid", NullValueHandling = NullValueHandling.Ignore)]
        public uint? TiaPid { get; set; }

        [JsonProperty("ui", NullValueHandling = NullValueHandling.Ignore)]
        public bool? Ui { get; set; }

        [JsonProperty("project", NullValueHandling = NullValueHandling.Ignore)]
        public ProjectInfo Project { get; set; }

        /// <summary>
        /// Extra field (the schema allows additional properties): present and true after a non-recoverable
        /// Openness failure or an Openness call that failed inside TIA (EngineeringTargetInvocationException).
        /// </summary>
        [JsonProperty("degraded", NullValueHandling = NullValueHandling.Ignore)]
        public bool? Degraded { get; set; }

        [JsonProperty("degraded_reason", NullValueHandling = NullValueHandling.Ignore)]
        public string DegradedReason { get; set; }

        /// <summary>true: the TIA Portal process of the session exited (the session is gone; launch / attach connect again
        /// without disconnect); false: the connection was lost but the process runs. Absent while connected (ADR-0019
        /// amendment 2026-12-14).</summary>
        [JsonProperty("tia_exited", NullValueHandling = NullValueHandling.Ignore)]
        public bool? TiaExited { get; set; }

        /// <summary>Path of the project closed in TIA Portal (not through tia-mcp) since the last open / close.</summary>
        [JsonProperty("project_closed_in_tia", NullValueHandling = NullValueHandling.Ignore)]
        public string ProjectClosedInTia { get; set; }

        /// <summary>Write transactions of this worker (ADR-0020).</summary>
        [JsonProperty("transactions", NullValueHandling = NullValueHandling.Ignore)]
        public TransactionStats Transactions { get; set; }
    }

    /// <summary><c>$/cancel</c> params (<c>CancelParams.schema.json</c>).</summary>
    public sealed class CancelParams
    {
        [JsonProperty("id", Required = Required.Always)]
        public ulong Id { get; set; }
    }

    /// <summary><c>$/progress</c> params (<c>ProgressParams.schema.json</c>).</summary>
    public sealed class ProgressParams
    {
        [JsonProperty("id")]
        public ulong Id { get; set; }

        [JsonProperty("message")]
        public string Message { get; set; }

        [JsonProperty("fraction")]
        public double? Fraction { get; set; }
    }
}

namespace Tia.Worker.Common
{
    /// <summary><c>TransactionOutcome</c> strings (ADR-0020).</summary>
    public static class TransactionOutcomes
    {
        public const string Committed = "committed";
        public const string RolledBack = "rolled_back";
        public const string RetriedWithoutTransaction = "retried_without_transaction";
        public const string NotTransactional = "not_transactional";
    }

    /// <summary>One write call and its transaction (<c>TransactionRecord</c>).</summary>
    public sealed class TransactionRecord
    {
        [JsonProperty("method")]
        public string Method { get; set; }

        [JsonProperty("label")]
        public string Label { get; set; }

        [JsonProperty("outcome")]
        public string Outcome { get; set; }
    }

    /// <summary><c>session.status.transactions</c> (<c>TransactionStats</c>).</summary>
    public sealed class TransactionStats
    {
        [JsonProperty("enabled")]
        public bool Enabled { get; set; }

        [JsonProperty("committed")]
        public ulong Committed { get; set; }

        [JsonProperty("rolled_back")]
        public ulong RolledBack { get; set; }

        [JsonProperty("retried_without_transaction")]
        public ulong RetriedWithoutTransaction { get; set; }

        [JsonProperty("not_transactional")]
        public ulong NotTransactional { get; set; }

        [JsonProperty("last", NullValueHandling = NullValueHandling.Ignore)]
        public TransactionRecord Last { get; set; }
    }
}
