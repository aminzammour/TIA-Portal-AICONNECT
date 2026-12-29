using System.Collections.Generic;
using Siemens.Engineering;

namespace Tia.Worker.Handlers.Compat
{
    /// <summary>
    /// I/O addresses of a device item (docs/worker-protocol.md section 6.9, <c>hw.list_addresses</c>):
    /// <c>DeviceItem.Addresses</c> walked into plain records. The <c>AddressIoType</c> enum stays inside Compat/: its
    /// members cross as stable strings owned by tia-mcp (SPEC 3.4): <c>input</c>, <c>output</c>, <c>substitute</c>,
    /// <c>diagnosis</c> (flags; <c>None</c> gives an empty list), unknown bits as <c>other:&lt;number&gt;</c>.
    /// </summary>
    internal interface IAddressAccess
    {
        /// <summary>The addresses of <paramref name="deviceItem"/> in API order (empty when it has none).</summary>
        IReadOnlyList<AddressRecord> Addresses(IEngineeringObject deviceItem);

        /// <summary>
        /// The Openness <c>Address</c> object #<paramref name="index"/> of <paramref name="deviceItem"/> (attribute
        /// target of <c>hw.get_attributes</c> / <c>hw.set_attributes</c> with scope <c>address</c>); null when out of range.
        /// </summary>
        IEngineeringObject AddressAt(IEngineeringObject deviceItem, int index, out int count);
    }

    /// <summary>One <c>Address</c>: typed members, the controllers' owning device items, the object itself.</summary>
    internal sealed class AddressRecord
    {
        public List<string> IoType = new List<string>();
        public long? StartAddress;
        public long? Length;
        /// <summary>Owners (device items) of the <c>AddressControllers</c>.</summary>
        public List<IEngineeringObject> Controllers = new List<IEngineeringObject>();
        public IEngineeringObject Object;
    }

    /// <summary>Picks the version's <see cref="IAddressAccess"/> (compile-time, like <see cref="CompatLayer"/>).</summary>
    internal static class AddressAccess
    {
        private static IAddressAccess _current;

        public static IAddressAccess Current => _current ?? (_current = Create());

        private static IAddressAccess Create()
        {
#if TIA_V21
            return new V21.AddressesV21();
#else
#error No Compat/ address implementation for this TIA version yet.
#endif
        }
    }
}
