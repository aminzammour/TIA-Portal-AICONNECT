#if TIA_V21
using System;
using System.Collections.Generic;
using System.Linq;
using Siemens.Engineering;
using Siemens.Engineering.HW;

// Section 6.9: V21 I/O addresses. Members checked against coverage/raw/V21.inventory.json: P:DeviceItem.Addresses
// (AddressComposition), P:Address.StartAddress / Length (Int32, get/set), P:Address.IoType (AddressIoType),
// P:Address.AddressControllers (AddressControllerAssociation of HW.Features.AddressController, a DeviceItemFeature),
// F:AddressIoType.None/Input/Output/Substitute/Diagnosis. Further address properties (process image, ...) are
// dynamic attributes only (GetAttributeInfos), never hard-coded here.
namespace Tia.Worker.Handlers.Compat.V21
{
    internal sealed class AddressesV21 : IAddressAccess
    {
        private static readonly (AddressIoType Flag, string Stable)[] IoTypes =
        {
            (AddressIoType.Input, "input"),
            (AddressIoType.Output, "output"),
            (AddressIoType.Substitute, "substitute"),
            (AddressIoType.Diagnosis, "diagnosis"),
        };

        public IReadOnlyList<AddressRecord> Addresses(IEngineeringObject deviceItem)
        {
            var list = new List<AddressRecord>();
            if (!(deviceItem is DeviceItem item))
                return list;
            foreach (var a in item.Addresses)
            {
                var r = new AddressRecord { Object = a };
                r.IoType = IoTypeOf(a.IoType);
                r.StartAddress = a.StartAddress;
                r.Length = a.Length;
                foreach (var c in a.AddressControllers)
                {
                    // AddressController is a DeviceItemFeature: its parent is the owning device item.
                    if ((c as IEngineeringInstance)?.Parent is IEngineeringObject owner)
                        r.Controllers.Add(owner);
                }
                list.Add(r);
            }
            return list;
        }

        public IEngineeringObject AddressAt(IEngineeringObject deviceItem, int index, out int count)
        {
            count = 0;
            if (!(deviceItem is DeviceItem item))
                return null;
            var all = item.Addresses.ToList();
            count = all.Count;
            return index >= 0 && index < all.Count ? all[index] : null;
        }

        private static List<string> IoTypeOf(AddressIoType t)
        {
            var bits = Convert.ToInt64(t);
            var list = new List<string>();
            foreach (var (flag, stable) in IoTypes)
            {
                var f = Convert.ToInt64(flag);
                if ((bits & f) == f && f != 0)
                {
                    list.Add(stable);
                    bits &= ~f;
                }
            }
            list.Sort(StringComparer.Ordinal);
            if (bits != 0)
                list.Add("other:" + bits);
            return list;
        }
    }
}
#endif
