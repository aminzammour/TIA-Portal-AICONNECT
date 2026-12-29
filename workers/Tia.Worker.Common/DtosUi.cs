using Newtonsoft.Json;

namespace Tia.Worker.Common
{
    // ui.show_in_editor (docs/worker-protocol.md section 6.5, crates/tia-protocol/src/editor.rs, ADR-0018).
    // Enum values cross as stable strings (HwViews, ShownKinds).

    /// <summary><c>ui.show_in_editor</c> params: <c>{path?, view?}</c>.</summary>
    public sealed class ShowInEditorParams
    {
        [JsonProperty("path")]
        public ObjectPath Path { get; set; }

        /// <summary>One of <see cref="HwViews"/>.</summary>
        [JsonProperty("view")]
        public string View { get; set; }

        /// <summary>Bring the TIA Portal window to the foreground after opening (default true; Win32 on the TIA
        /// process window, Openness has no member for it).</summary>
        [JsonProperty("focus")]
        public bool? Focus { get; set; }
    }

    /// <summary>Foreground state of the TIA Portal window around <c>ui.show_in_editor</c> (measured with
    /// GetForegroundWindow: the foreground window belongs to the TIA Portal process of the session).</summary>
    public sealed class ShowForeground
    {
        /// <summary>The caller asked to bring TIA Portal to the front.</summary>
        [JsonProperty("requested")]
        public bool Requested { get; set; }

        /// <summary>TIA Portal was in the foreground before the Openness call.</summary>
        [JsonProperty("before")]
        public bool Before { get; set; }

        /// <summary>TIA Portal was in the foreground after the Openness call alone (before any Win32 step).</summary>
        [JsonProperty("after_show")]
        public bool AfterShow { get; set; }

        /// <summary>TIA Portal is in the foreground at the end.</summary>
        [JsonProperty("focused")]
        public bool Focused { get; set; }

        /// <summary>What brought it to the front: <c>already</c>, <c>set_foreground</c>, <c>attach_thread_input</c>.</summary>
        [JsonProperty("method", NullValueHandling = NullValueHandling.Ignore)]
        public string Method { get; set; }

        /// <summary>Why it is not in the front (Windows refused, no window, ...).</summary>
        [JsonProperty("reason", NullValueHandling = NullValueHandling.Ignore)]
        public string Reason { get; set; }
    }

    public sealed class ShowInEditorResult
    {
        [JsonProperty("shown", NullValueHandling = NullValueHandling.Ignore)]
        public ObjectPath Shown { get; set; }

        /// <summary>One of <see cref="ShownKinds"/>.</summary>
        [JsonProperty("kind")]
        public string Kind { get; set; }

        [JsonProperty("view", NullValueHandling = NullValueHandling.Ignore)]
        public string View { get; set; }

        /// <summary>TIA Portal is the foreground window after the call (absent when the TIA process is not known).</summary>
        [JsonProperty("focused", NullValueHandling = NullValueHandling.Ignore)]
        public bool? Focused { get; set; }

        [JsonProperty("foreground", NullValueHandling = NullValueHandling.Ignore)]
        public ShowForeground Foreground { get; set; }
    }

    /// <summary>Stable strings of <c>Siemens.Engineering.HW.View</c> (Device, Network, Topology).</summary>
    public static class HwViews
    {
        public const string Device = "device";
        public const string Network = "network";
        public const string Topology = "topology";
    }

    public static class ShownKinds
    {
        public const string Block = "block";
        public const string TagTable = "tag_table";
        public const string PlcType = "plc_type";
        public const string WatchTable = "watch_table";
        public const string ForceTable = "force_table";
        public const string Device = "device";
        public const string HwEditor = "hw_editor";
    }
}
