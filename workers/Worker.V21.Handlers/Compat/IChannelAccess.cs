using System;
using System.Collections.Generic;
using Siemens.Engineering;

namespace Tia.Worker.Handlers.Compat
{
    /// <summary>
    /// Channels of a device item (docs/worker-protocol.md section 6.10, <c>hw.list_channels</c>): <c>DeviceItem.Channels</c>
    /// walked into plain records. The <c>ChannelIoType</c> / <c>ChannelType</c> enums stay inside Compat/: their members
    /// cross as stable strings owned by tia-mcp (SPEC 3.4): io_type <c>none</c>, <c>input</c>, <c>output</c>,
    /// <c>complex</c>; type <c>none</c>, <c>analog</c>, <c>digital</c>, <c>technology</c>; an unknown value as
    /// <c>other:&lt;number&gt;</c>. The channel parameters themselves are dynamic attributes (<c>GetAttributeInfos</c>):
    /// never hard-coded.
    /// </summary>
    internal interface IChannelAccess
    {
        /// <summary>The channels of <paramref name="deviceItem"/> in API order (empty when it has none).</summary>
        IReadOnlyList<ChannelRecord> Channels(IEngineeringObject deviceItem);

        /// <summary>
        /// The Openness <c>Channel</c> object #<paramref name="index"/> of <paramref name="deviceItem"/> (attribute target of
        /// <c>hw.get_attributes</c> / <c>hw.set_attributes</c> with scope <c>channel</c>); null when out of range.
        /// </summary>
        IEngineeringObject ChannelAt(IEngineeringObject deviceItem, int index, out int count);

        /// <summary>
        /// The public enum that lists the possible values of channel attribute <paramref name="attributeName"/>, or null.
        /// T3 2026-12-14 (V21): channel parameters such as <c>OperatingRange</c> are <c>UInt64</c> codes; the enum of the
        /// same name in the HW namespace is documented as "Possible values for property &lt;name&gt;" and its member values
        /// are those codes (e.g. 16 = <c>Value4To20mA</c>).
        /// </summary>
        Type ValueEnum(string attributeName);
    }

    /// <summary>One <c>Channel</c>: typed members and the object itself.</summary>
    internal sealed class ChannelRecord
    {
        public long? Number;
        public string IoType;
        public string Type;
        public IEngineeringObject Object;
    }

    /// <summary>Picks the version's <see cref="IChannelAccess"/> (compile-time, like <see cref="CompatLayer"/>).</summary>
    internal static class ChannelAccess
    {
        private static IChannelAccess _current;

        public static IChannelAccess Current => _current ?? (_current = Create());

        private static IChannelAccess Create()
        {
#if TIA_V21
            return new V21.ChannelsV21();
#else
#error No Compat/ channel implementation for this TIA version yet.
#endif
        }
    }
}
