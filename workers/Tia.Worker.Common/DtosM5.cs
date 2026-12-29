using System.Collections.Generic;
using System.Text;
using Newtonsoft.Json;
using Newtonsoft.Json.Linq;

namespace Tia.Worker.Common
{
    // M5 (online, PLCSIM Advanced) DTOs for docs/worker-protocol.md section 6.3; mirror
    // crates/tia-protocol/src/online.rs. Same conventions as DtosM1-M3: params are strict (unknown members are
    // rejected by the dispatcher), optional result members are omitted when null. No member carries a password.

    public static class OnlineLimits
    {
        public const string PlcsimPcInterface = "PLCSIM";

        /// <summary>PG/PC interface of TCP/IP PLCSIM Advanced instances (local TCP/IP, verified 2026-12-08).</summary>
        public const string PlcsimVirtualAdapter = "Siemens PLCSIM Virtual Ethernet Adapter";
        public const string ModePnIe = "PN/IE";
        public const int MaxItems = 2000;
        public const int SimMaxTags = 200;
    }

    /// <summary>Enum member name -> stable snake case string (<c>NotReachable</c> -> <c>not_reachable</c>,
    /// <c>TCPIPSingleAdapter</c> -> <c>tcpip_single_adapter</c>).</summary>
    public static class StableName
    {
        public static string Snake(string name)
        {
            if (string.IsNullOrEmpty(name))
                return name;
            var sb = new StringBuilder(name.Length + 8);
            for (var i = 0; i < name.Length; i++)
            {
                var c = name[i];
                if (char.IsUpper(c) && i > 0 && name[i - 1] != '_')
                {
                    var prev = name[i - 1];
                    var next = i + 1 < name.Length ? name[i + 1] : '\0';
                    if (char.IsLower(prev) || char.IsDigit(prev) || (char.IsUpper(prev) && char.IsLower(next)))
                        sb.Append('_');
                }
                sb.Append(char.ToLowerInvariant(c));
            }
            return sb.ToString();
        }
    }

    // ------------------------------------------------------------------------------------------------
    // Target

    /// <summary><c>{kind:"plcsim", instance}</c> | <c>{kind:"device", ip, pn_name, pc_interface}</c>.</summary>
    public sealed class OnlineTarget
    {
        public const string KindPlcsim = "plcsim";
        public const string KindDevice = "device";

        [JsonProperty("kind", Required = Required.Always)]
        public string Kind { get; set; }

        [JsonProperty("instance", NullValueHandling = NullValueHandling.Ignore)]
        public string Instance { get; set; }

        [JsonProperty("ip", NullValueHandling = NullValueHandling.Ignore)]
        public string Ip { get; set; }

        [JsonProperty("pn_name", NullValueHandling = NullValueHandling.Ignore)]
        public string PnName { get; set; }

        [JsonProperty("pc_interface", NullValueHandling = NullValueHandling.Ignore)]
        public string PcInterface { get; set; }

        public bool IsPlcsim => Kind == KindPlcsim;

        public string Canonical =>
            IsPlcsim ? "plcsim:" + Instance : "device:" + Ip + "/" + PnName + "@" + PcInterface;

        public void Validate()
        {
            if (Kind == KindPlcsim)
            {
                if (string.IsNullOrWhiteSpace(Instance))
                    throw WorkerException.InvalidParams("target.instance is required for kind plcsim");
                if (Ip != null || PnName != null || PcInterface != null)
                    throw WorkerException.InvalidParams("a plcsim target takes only `instance`");
            }
            else if (Kind == KindDevice)
            {
                if (string.IsNullOrWhiteSpace(Ip) || string.IsNullOrWhiteSpace(PnName) || string.IsNullOrWhiteSpace(PcInterface))
                    throw WorkerException.InvalidParams("a device target needs `ip`, `pn_name` and `pc_interface`");
                if (Instance != null)
                    throw WorkerException.InvalidParams("a device target does not take `instance`");
            }
            else
            {
                throw WorkerException.InvalidParams("target.kind must be `plcsim` or `device`");
            }
        }
    }

    // ------------------------------------------------------------------------------------------------
    // online.configuration

    public sealed class OnlineConfigParams : IValidatedParams
    {
        [JsonProperty("plc", Required = Required.Always)]
        public string Plc { get; set; }

        public void Validate()
        {
            if (string.IsNullOrWhiteSpace(Plc))
                throw WorkerException.InvalidParams("`plc` must not be empty");
        }
    }

    public sealed class OnlineCpuNode
    {
        [JsonProperty("interface")]
        public ObjectPath Interface { get; set; }

        [JsonProperty("address", NullValueHandling = NullValueHandling.Ignore)]
        public string Address { get; set; }

        [JsonProperty("pn_device_name", NullValueHandling = NullValueHandling.Ignore)]
        public string PnDeviceName { get; set; }
    }

    public sealed class OnlinePcInterface
    {
        [JsonProperty("name")]
        public string Name { get; set; }

        [JsonProperty("number")]
        public int Number { get; set; }

        [JsonProperty("target_interfaces")]
        public List<string> TargetInterfaces { get; set; } = new List<string>();
    }

    public sealed class OnlineMode
    {
        [JsonProperty("name")]
        public string Name { get; set; }

        [JsonProperty("pc_interfaces")]
        public List<OnlinePcInterface> PcInterfaces { get; set; } = new List<OnlinePcInterface>();
    }

    public sealed class OnlineConfigResult
    {
        [JsonProperty("plc")]
        public string Plc { get; set; }

        [JsonProperty("device")]
        public ObjectPath Device { get; set; }

        [JsonProperty("cpu")]
        public ObjectPath Cpu { get; set; }

        [JsonProperty("type_identifier", NullValueHandling = NullValueHandling.Ignore)]
        public string TypeIdentifier { get; set; }

        [JsonProperty("nodes")]
        public List<OnlineCpuNode> Nodes { get; set; } = new List<OnlineCpuNode>();

        [JsonProperty("modes")]
        public List<OnlineMode> Modes { get; set; } = new List<OnlineMode>();

        [JsonProperty("online_state", NullValueHandling = NullValueHandling.Ignore)]
        public string OnlineState { get; set; }

        [JsonProperty("simulation_support", NullValueHandling = NullValueHandling.Ignore)]
        public bool? SimulationSupport { get; set; }

        /// <summary><c>PlcAccessControlConfigurationProvider.PlcAccessControlConfiguration</c> in snake case (user management and
        /// access control of the CPU, S7-1500 FW 3.1+); null when the CPU has no such feature.</summary>
        [JsonProperty("access_control", NullValueHandling = NullValueHandling.Ignore)]
        public string AccessControl { get; set; }
    }

    // ------------------------------------------------------------------------------------------------
    // online.compare

    public sealed class OnlineCompareParams : IValidatedParams
    {
        [JsonProperty("plc", Required = Required.Always)]
        public string Plc { get; set; }

        [JsonProperty("target", Required = Required.Always)]
        public OnlineTarget Target { get; set; }

        /// <summary>Trust the TLS certificate the target presents (explicit confirmation). Not needed for an owned PLCSIM instance.</summary>
        [JsonProperty("trust_certificate")]
        public bool TrustCertificate { get; set; }

        /// <summary>ADR-0023: a password question of TIA is shown to the person at the PC in the tia-mcp dialog.</summary>
        [JsonProperty("interactive_password")]
        public bool InteractivePassword { get; set; }

        public void Validate()
        {
            if (string.IsNullOrWhiteSpace(Plc))
                throw WorkerException.InvalidParams("`plc` must not be empty");
            Target.Validate();
        }
    }

    // ------------------------------------------------------------------------------------------------
    // online.go_online / online.go_offline (ADR-0026)

    public sealed class OnlineGoOnlineParams : IValidatedParams
    {
        [JsonProperty("plc", Required = Required.Always)]
        public string Plc { get; set; }

        [JsonProperty("target", Required = Required.Always)]
        public OnlineTarget Target { get; set; }

        [JsonProperty("trust_certificate")]
        public bool TrustCertificate { get; set; }

        [JsonProperty("interactive_password")]
        public bool InteractivePassword { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }

        public void Validate()
        {
            if (string.IsNullOrWhiteSpace(Plc))
                throw WorkerException.InvalidParams("`plc` must not be empty");
            Target.Validate();
        }
    }

    public sealed class OnlineGoOfflineParams : IValidatedParams
    {
        [JsonProperty("plc", Required = Required.Always)]
        public string Plc { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }

        public void Validate()
        {
            if (string.IsNullOrWhiteSpace(Plc))
                throw WorkerException.InvalidParams("`plc` must not be empty");
        }
    }

    public sealed class OnlineStateChangeResult
    {
        [JsonProperty("plc")]
        public string Plc { get; set; }

        [JsonProperty("previous_state", NullValueHandling = NullValueHandling.Ignore)]
        public string PreviousState { get; set; }

        [JsonProperty("online_state")]
        public string OnlineState { get; set; }

        [JsonProperty("changed")]
        public bool Changed { get; set; }
    }

    public sealed class CompareElement
    {
        [JsonProperty("path")]
        public string Path { get; set; }

        [JsonProperty("state")]
        public string State { get; set; }

        [JsonProperty("left", NullValueHandling = NullValueHandling.Ignore)]
        public string Left { get; set; }

        [JsonProperty("right", NullValueHandling = NullValueHandling.Ignore)]
        public string Right { get; set; }

        [JsonProperty("detail", NullValueHandling = NullValueHandling.Ignore)]
        public string Detail { get; set; }
    }

    public sealed class OnlineCompareResult
    {
        [JsonProperty("state")]
        public string State { get; set; }

        [JsonProperty("identical")]
        public bool Identical { get; set; }

        [JsonProperty("differences")]
        public List<CompareElement> Differences { get; set; } = new List<CompareElement>();

        [JsonProperty("truncated")]
        public bool Truncated { get; set; }
    }

    // ------------------------------------------------------------------------------------------------
    // online.download

    public sealed class OnlineDownloadParams : IValidatedParams
    {
        [JsonProperty("plc", Required = Required.Always)]
        public string Plc { get; set; }

        [JsonProperty("target", Required = Required.Always)]
        public OnlineTarget Target { get; set; }

        [JsonProperty("hardware")]
        public bool Hardware { get; set; } = true;

        [JsonProperty("software")]
        public bool Software { get; set; } = true;

        [JsonProperty("stop_cpu")]
        public bool StopCpu { get; set; }

        [JsonProperty("start_cpu")]
        public bool StartCpu { get; set; } = true;

        /// <summary>Trust the TLS certificate the target presents (explicit confirmation). Not needed for an owned PLCSIM instance.</summary>
        [JsonProperty("trust_certificate")]
        public bool TrustCertificate { get; set; }

        /// <summary>ADR-0023: a password question of TIA is shown to the person at the PC in the tia-mcp dialog.</summary>
        [JsonProperty("interactive_password")]
        public bool InteractivePassword { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }

        public void Validate()
        {
            if (string.IsNullOrWhiteSpace(Plc))
                throw WorkerException.InvalidParams("`plc` must not be empty");
            Target.Validate();
            if (!Hardware && !Software)
                throw WorkerException.Validation("nothing to download: `hardware` and `software` are both false");
        }
    }

    public sealed class DownloadDecision
    {
        [JsonProperty("phase")]
        public string Phase { get; set; }

        [JsonProperty("kind")]
        public string Kind { get; set; }

        [JsonProperty("message", NullValueHandling = NullValueHandling.Ignore)]
        public string Message { get; set; }

        [JsonProperty("decision")]
        public string Decision { get; set; }
    }

    public sealed class DownloadMessage
    {
        [JsonProperty("state")]
        public string State { get; set; }

        [JsonProperty("message")]
        public string Message { get; set; }
    }

    /// <summary>Stable <c>TlsVerification.decision</c> values (crates/tia-protocol/src/online.rs).</summary>
    public static class TlsDecisions
    {
        public const string TrustedOwnedPlcsim = "trusted_owned_plcsim";
        public const string TrustedOnConfirmation = "trusted_on_confirmation";
        public const string ConfirmationRequired = "confirmation_required";
    }

    /// <summary>One certificate of a <c>TlsVerificationConfiguration</c> (<c>Certificates[].Certificate</c>).</summary>
    public sealed class TlsCertificateInfo
    {
        [JsonProperty("subject", NullValueHandling = NullValueHandling.Ignore)]
        public string Subject { get; set; }

        [JsonProperty("issuer", NullValueHandling = NullValueHandling.Ignore)]
        public string Issuer { get; set; }

        [JsonProperty("thumbprint", NullValueHandling = NullValueHandling.Ignore)]
        public string Thumbprint { get; set; }

        [JsonProperty("serial_number", NullValueHandling = NullValueHandling.Ignore)]
        public string SerialNumber { get; set; }

        [JsonProperty("not_before", NullValueHandling = NullValueHandling.Ignore)]
        public string NotBefore { get; set; }

        [JsonProperty("not_after", NullValueHandling = NullValueHandling.Ignore)]
        public string NotAfter { get; set; }
    }

    /// <summary>The target asked TIA to verify its TLS certificate and how the worker answered.</summary>
    public sealed class TlsVerification
    {
        [JsonProperty("trusted")]
        public bool Trusted { get; set; }

        [JsonProperty("decision")]
        public string Decision { get; set; }

        [JsonProperty("plc_name", NullValueHandling = NullValueHandling.Ignore)]
        public string PlcName { get; set; }

        [JsonProperty("verification_info", NullValueHandling = NullValueHandling.Ignore)]
        public string VerificationInfo { get; set; }

        [JsonProperty("certificates")]
        public List<TlsCertificateInfo> Certificates { get; set; } = new List<TlsCertificateInfo>();
    }

    public sealed class OnlineDownloadResult
    {
        [JsonProperty("downloaded")]
        public bool Downloaded { get; set; }

        [JsonProperty("state")]
        public string State { get; set; }

        [JsonProperty("errors")]
        public uint Errors { get; set; }

        [JsonProperty("warnings")]
        public uint Warnings { get; set; }

        [JsonProperty("messages")]
        public List<DownloadMessage> Messages { get; set; } = new List<DownloadMessage>();

        [JsonProperty("decisions")]
        public List<DownloadDecision> Decisions { get; set; } = new List<DownloadDecision>();

        [JsonProperty("refused", NullValueHandling = NullValueHandling.Ignore)]
        public string Refused { get; set; }

        [JsonProperty("tls_verification", NullValueHandling = NullValueHandling.Ignore)]
        public TlsVerification TlsVerification { get; set; }

        /// <summary>The password question of the download (kind and outcome only, never a value).</summary>
        [JsonProperty("password", NullValueHandling = NullValueHandling.Ignore)]
        public PasswordRequest Password { get; set; }

        /// <summary>The download stopped after TIA had started to load the CPU (ADR-0023 amendment 2026-12-11).</summary>
        [JsonProperty("interrupted", NullValueHandling = NullValueHandling.Ignore)]
        public DownloadInterruption Interrupted { get; set; }

        [JsonProperty("truncated")]
        public bool Truncated { get; set; }
    }

    /// <summary>What a download that stopped half way left on the CPU (crates/tia-protocol/src/online.rs DownloadInterruption).</summary>
    public sealed class DownloadInterruption
    {
        public const string StageLegitimation = "legitimation_during_transfer";
        public const string StageTransfer = "error_during_transfer";
        public const string NotRequested = "not_requested";
        public const string Unknown = "unknown";
        public const string Loaded = "loaded";
        public const string NotLoaded = "not_loaded";

        [JsonProperty("stage")]
        public string Stage { get; set; }

        [JsonProperty("hardware")]
        public string Hardware { get; set; }

        [JsonProperty("software")]
        public string Software { get; set; }

        [JsonProperty("cpu_state", NullValueHandling = NullValueHandling.Ignore)]
        public string CpuState { get; set; }

        [JsonProperty("reason")]
        public string Reason { get; set; }
    }

    // ------------------------------------------------------------------------------------------------
    // Passwords typed by a person (ADR-0023; crates/tia-protocol/src/online.rs)

    /// <summary>Stable <c>PasswordRequest.outcome</c> values and limits.</summary>
    public static class PasswordOutcomes
    {
        public const string Entered = "entered";
        public const string Required = "required";
        public const string Cancelled = "cancelled";
        public const string TimedOut = "timed_out";
        public const string NoDesktop = "no_desktop";
        public const string TooManyAttempts = "too_many_attempts";
        public const string Unsupported = "unsupported";
        /// <summary>Credentials entered, but TIA Portal / the PLC did not accept them (the operation failed).</summary>
        public const string Rejected = "rejected";
        public const int DialogTimeoutSeconds = 300;
        public const int MaxPrompts = 3;
        /// <summary><c>$/progress</c> messages of the request while the dialog is open / after it closed (no secret;
        /// tia-mcp turns them into the "password_prompt" attention of its status channel).</summary>
        public const string ProgressOpen = "password_prompt:open";
        public const string ProgressClosed = "password_prompt:closed";

        /// <summary>The error code of an outcome that is not <c>entered</c> (null for entered).</summary>
        public static string ErrorCode(string outcome)
        {
            if (outcome == Entered)
                return null;
            return outcome == Cancelled || outcome == TimedOut ? TiaCodes.PasswordCancelled : TiaCodes.PasswordRequired;
        }
    }

    /// <summary>A password question of TIA Portal and how it was answered. Never carries a password value.</summary>
    public sealed class PasswordRequest
    {
        [JsonProperty("kind")]
        public string Kind { get; set; }

        [JsonProperty("phase")]
        public string Phase { get; set; }

        [JsonProperty("outcome")]
        public string Outcome { get; set; }

        [JsonProperty("prompts")]
        public uint Prompts { get; set; }

        /// <summary>User credentials only: the user type the person chose (<see cref="UserTypes"/>). Never the user name.</summary>
        [JsonProperty("user_type", NullValueHandling = NullValueHandling.Ignore)]
        public string UserType { get; set; }

        /// <summary>User credentials only: the user types the PLC offered.</summary>
        [JsonProperty("offered")]
        public List<string> Offered { get; set; } = new List<string>();

        public bool ShouldSerializeOffered() => Offered != null && Offered.Count > 0;
    }

    /// <summary>Stable names of <c>Online.Configurations.UserType</c> (snake case; crates/tia-protocol USER_TYPE_*). No Siemens type
    /// here: this file is linked into tools without Siemens references; the mapping lives in Compat/V21/OnlineV21.cs.</summary>
    public static class UserTypes
    {
        public const string Kind = "OnlineAuthenticationConfiguration";
        public const string None = "none";
        public const string Anonymous = "anonymous_user";
        public const string Global = "global_user";
        public const string Project = "project_user";
        public const string SingleSignOn = "single_sign_on_user";
        public const string PasswordOnly = "password_only";

        /// <summary>Types that need a user name.</summary>
        public static bool NeedsName(string t) => t == Global || t == Project;

        /// <summary>Types that need a password.</summary>
        public static bool NeedsPassword(string t) => t == Global || t == Project || t == PasswordOnly;

        /// <summary>Types tia-mcp can answer (single sign-on is never answered).</summary>
        public static bool Supported(string t) => t == None || t == Anonymous || NeedsPassword(t);
    }

    /// <summary><c>hw.protect_plc_configuration</c> params.</summary>
    public sealed class HwProtectPlcConfigParams : IValidatedParams
    {
        public const string ScopeConfidential = "confidential";
        public const string ScopeAll = "all";

        [JsonProperty("path", Required = Required.Always)]
        public ObjectPath Path { get; set; }

        [JsonProperty("scope")]
        public string Scope { get; set; } = ScopeConfidential;

        [JsonProperty("interactive_password")]
        public bool InteractivePassword { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }

        public void Validate()
        {
            if (Scope != ScopeConfidential && Scope != ScopeAll)
                throw WorkerException.InvalidParams("`scope` must be `confidential` or `all`");
        }
    }

    /// <summary><c>hw.protect_plc_configuration</c> result.</summary>
    public sealed class HwProtectPlcConfigResult
    {
        [JsonProperty("changed")]
        public bool Changed { get; set; }

        [JsonProperty("path")]
        public ObjectPath Path { get; set; }

        [JsonProperty("before", NullValueHandling = NullValueHandling.Ignore)]
        public string Before { get; set; }

        [JsonProperty("after", NullValueHandling = NullValueHandling.Ignore)]
        public string After { get; set; }

        [JsonProperty("password", NullValueHandling = NullValueHandling.Ignore)]
        public PasswordRequest Password { get; set; }
    }

    // ------------------------------------------------------------------------------------------------
    // sim.*

    public sealed class SimInstanceInfo
    {
        [JsonProperty("name")]
        public string Name { get; set; }

        [JsonProperty("id")]
        public int Id { get; set; }

        [JsonProperty("cpu_type", NullValueHandling = NullValueHandling.Ignore)]
        public string CpuType { get; set; }

        [JsonProperty("operating_state", NullValueHandling = NullValueHandling.Ignore)]
        public string OperatingState { get; set; }

        [JsonProperty("communication_interface", NullValueHandling = NullValueHandling.Ignore)]
        public string CommunicationInterface { get; set; }

        [JsonProperty("ip")]
        public List<string> Ip { get; set; } = new List<string>();

        public bool ShouldSerializeIp() => Ip != null && Ip.Count > 0;

        [JsonProperty("owned")]
        public bool Owned { get; set; }
    }

    public sealed class SimStatusResult
    {
        [JsonProperty("available")]
        public bool Available { get; set; }

        [JsonProperty("reason", NullValueHandling = NullValueHandling.Ignore)]
        public string Reason { get; set; }

        [JsonProperty("api_version", NullValueHandling = NullValueHandling.Ignore)]
        public string ApiVersion { get; set; }

        [JsonProperty("network_mode", NullValueHandling = NullValueHandling.Ignore)]
        public string NetworkMode { get; set; }

        /// <summary>Set while this worker has switched the global network mode: the mode it restores afterwards.</summary>
        [JsonProperty("network_mode_to_restore", NullValueHandling = NullValueHandling.Ignore)]
        public string NetworkModeToRestore { get; set; }

        [JsonProperty("instances")]
        public List<SimInstanceInfo> Instances { get; set; } = new List<SimInstanceInfo>();
    }

    public sealed class SimStartParams : IValidatedParams
    {
        public const uint DefaultTimeoutS = 120;

        [JsonProperty("instance", Required = Required.Always)]
        public string Instance { get; set; }

        [JsonProperty("cpu_type")]
        public string CpuType { get; set; }

        [JsonProperty("timeout_s")]
        public uint? TimeoutS { get; set; }

        /// <summary>
        /// <c>softbus</c> or <c>tcpip</c> (local TCP/IP through the Siemens PLCSIM Virtual Ethernet Adapter); null keeps
        /// the current global PLCSIM Advanced network mode. A switch is undone when the helper's last instance is gone.
        /// </summary>
        [JsonProperty("communication_interface")]
        public string CommunicationInterface { get; set; }

        /// <summary>tcpip only: IPv4 address set on the instance's interface IE1 after power-on (not retentive).</summary>
        [JsonProperty("ip")]
        public string Ip { get; set; }

        /// <summary>tcpip only, with <c>ip</c>: subnet mask (default 255.255.255.0).</summary>
        [JsonProperty("subnet_mask")]
        public string SubnetMask { get; set; }

        /// <summary>
        /// Start from empty memory: only for an instance this call registers, IInstance.CleanupStoragePath() runs before
        /// PowerOn (PLCSIM Advanced keeps program and retentive data per instance name across registrations). Refused for
        /// an instance that is already registered: its memory is never erased.
        /// </summary>
        [JsonProperty("fresh", DefaultValueHandling = DefaultValueHandling.Ignore)]
        public bool Fresh { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }

        [JsonIgnore]
        public uint EffectiveTimeoutMs => System.Math.Min(System.Math.Max(TimeoutS ?? DefaultTimeoutS, 10u), 600u) * 1000u;

        [JsonIgnore]
        public bool IsTcpip => CommunicationInterface == SimParams.Tcpip;

        public void Validate()
        {
            SimParams.CheckInstance(Instance);
            if (CommunicationInterface != null && CommunicationInterface != SimParams.Softbus && CommunicationInterface != SimParams.Tcpip)
                throw WorkerException.InvalidParams("`communication_interface` must be `softbus` or `tcpip`");
            if ((Ip != null || SubnetMask != null) && !IsTcpip)
                throw WorkerException.InvalidParams("`ip` and `subnet_mask` need communication_interface `tcpip`");
            if (SubnetMask != null && Ip == null)
                throw WorkerException.InvalidParams("`subnet_mask` needs `ip`");
            if (Ip != null && !SimParams.IsIpv4(Ip))
                throw WorkerException.InvalidParams("`ip` must be an IPv4 address (a.b.c.d)");
            if (SubnetMask != null && !SimParams.IsIpv4(SubnetMask))
                throw WorkerException.InvalidParams("`subnet_mask` must be an IPv4 mask (a.b.c.d)");
        }
    }

    public sealed class SimStartResult
    {
        [JsonProperty("changed")]
        public bool Changed { get; set; }

        [JsonProperty("created")]
        public bool Created { get; set; }

        /// <summary>fresh was honoured: the storage of the newly registered instance was cleaned before PowerOn.</summary>
        [JsonProperty("fresh_storage", DefaultValueHandling = DefaultValueHandling.Ignore)]
        public bool FreshStorage { get; set; }

        [JsonProperty("instance")]
        public SimInstanceInfo Instance { get; set; }
    }

    public sealed class SimStopParams : IValidatedParams
    {
        [JsonProperty("instance", Required = Required.Always)]
        public string Instance { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }

        public void Validate() => SimParams.CheckInstance(Instance);
    }

    public sealed class SimReadTagsParams : IValidatedParams
    {
        [JsonProperty("instance", Required = Required.Always)]
        public string Instance { get; set; }

        [JsonProperty("names", Required = Required.Always)]
        public List<string> Names { get; set; }

        public void Validate()
        {
            SimParams.CheckInstance(Instance);
            if (Names == null || Names.Count == 0 || Names.Count > OnlineLimits.SimMaxTags)
                throw WorkerException.InvalidParams("`names` must list 1 to " + OnlineLimits.SimMaxTags + " tags");
            foreach (var n in Names)
                if (string.IsNullOrWhiteSpace(n))
                    throw WorkerException.InvalidParams("tag names must not be empty");
        }
    }

    public sealed class SimTagValue
    {
        [JsonProperty("name")]
        public string Name { get; set; }

        [JsonProperty("data_type")]
        public string DataType { get; set; }

        [JsonProperty("value")]
        public JToken Value { get; set; }
    }

    public sealed class SimReadTagsResult
    {
        [JsonProperty("values")]
        public List<SimTagValue> Values { get; set; } = new List<SimTagValue>();
    }

    public sealed class SimTagWrite
    {
        [JsonProperty("name", Required = Required.Always)]
        public string Name { get; set; }

        [JsonProperty("value", Required = Required.AllowNull)]
        public JToken Value { get; set; }
    }

    public sealed class SimWriteTagsParams : IValidatedParams
    {
        [JsonProperty("instance", Required = Required.Always)]
        public string Instance { get; set; }

        [JsonProperty("values", Required = Required.Always)]
        public List<SimTagWrite> Values { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }

        public void Validate()
        {
            SimParams.CheckInstance(Instance);
            if (Values == null || Values.Count == 0 || Values.Count > OnlineLimits.SimMaxTags)
                throw WorkerException.InvalidParams("`values` must list 1 to " + OnlineLimits.SimMaxTags + " tags");
            foreach (var v in Values)
            {
                if (string.IsNullOrWhiteSpace(v.Name))
                    throw WorkerException.InvalidParams("tag names must not be empty");
                if (v.Value == null || !(v.Value.Type == JTokenType.Boolean || v.Value.Type == JTokenType.Integer ||
                                         v.Value.Type == JTokenType.Float || v.Value.Type == JTokenType.String))
                    throw WorkerException.InvalidParams("the value of `" + v.Name + "` must be a bool, number or string");
            }
        }
    }

    public sealed class SimWriteTagsResult
    {
        [JsonProperty("changed")]
        public bool Changed { get; set; }

        [JsonProperty("written")]
        public List<SimTagValue> Written { get; set; } = new List<SimTagValue>();
    }

    internal static class SimParams
    {
        public const string Softbus = "softbus";
        public const string Tcpip = "tcpip";

        /// <summary>Dotted quad, four decimal octets 0..255.</summary>
        public static bool IsIpv4(string s)
        {
            var parts = s.Split('.');
            if (parts.Length != 4)
                return false;
            foreach (var part in parts)
            {
                if (part.Length == 0 || part.Length > 3)
                    return false;
                foreach (var c in part)
                    if (c < '0' || c > '9')
                        return false;
                if (int.Parse(part, System.Globalization.CultureInfo.InvariantCulture) > 255)
                    return false;
            }
            return true;
        }

        public static void CheckInstance(string instance)
        {
            if (string.IsNullOrWhiteSpace(instance) || instance.Length > 64)
                throw WorkerException.InvalidParams("`instance` must be a name of 1 to 64 characters");
        }
    }
}
