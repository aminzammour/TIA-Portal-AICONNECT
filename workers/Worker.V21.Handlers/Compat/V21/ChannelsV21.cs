#if TIA_V21
using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using Siemens.Engineering;
using Siemens.Engineering.HW;

// Section 6.10: V21 channels. Members checked against coverage/raw/V21.inventory.json: P:DeviceItem.Channels
// (ChannelComposition), P:Channel.Number (Int32), P:Channel.IoType (ChannelIoType: None = 0, Input = 1, Output = 2,
// Complex = 3; not a flags enum), P:Channel.Type (ChannelType: None = 0, Analog = 1, Digital = 2, Technology = 3).
// The channel parameters are dynamic attributes only (Channel.GetAttributeInfos), never hard-coded here.
namespace Tia.Worker.Handlers.Compat.V21
{
    internal sealed class ChannelsV21 : IChannelAccess
    {
        public IReadOnlyList<ChannelRecord> Channels(IEngineeringObject deviceItem)
        {
            var list = new List<ChannelRecord>();
            if (!(deviceItem is DeviceItem item))
                return list;
            foreach (var c in item.Channels)
            {
                list.Add(new ChannelRecord
                {
                    Object = c,
                    Number = c.Number,
                    IoType = IoTypeOf(c.IoType),
                    Type = TypeOf(c.Type),
                });
            }
            return list;
        }

        public IEngineeringObject ChannelAt(IEngineeringObject deviceItem, int index, out int count)
        {
            count = 0;
            if (!(deviceItem is DeviceItem item))
                return null;
            var all = item.Channels.ToList();
            count = all.Count;
            return index >= 0 && index < all.Count ? all[index] : null;
        }

        private static readonly Dictionary<string, Type> EnumCache = new Dictionary<string, Type>(StringComparer.Ordinal);

        public Type ValueEnum(string attributeName)
        {
            if (string.IsNullOrEmpty(attributeName))
                return null;
            lock (EnumCache)
            {
                if (EnumCache.TryGetValue(attributeName, out var cached))
                    return cached;
                // Public enums of Siemens.Engineering.HW only (same assembly as DeviceItem, V21: Siemens.Engineering.Base).
                var t = typeof(DeviceItem).Assembly.GetType("Siemens.Engineering.HW." + attributeName, false);
                if (t == null || !t.IsEnum || !t.IsPublic)
                    t = null;
                EnumCache[attributeName] = t;
                return t;
            }
        }

        private static string IoTypeOf(ChannelIoType t)
        {
            switch (t)
            {
                case ChannelIoType.None: return "none";
                case ChannelIoType.Input: return "input";
                case ChannelIoType.Output: return "output";
                case ChannelIoType.Complex: return "complex";
                default: return "other:" + Convert.ToInt64(t).ToString(CultureInfo.InvariantCulture);
            }
        }

        private static string TypeOf(ChannelType t)
        {
            switch (t)
            {
                case ChannelType.None: return "none";
                case ChannelType.Analog: return "analog";
                case ChannelType.Digital: return "digital";
                case ChannelType.Technology: return "technology";
                default: return "other:" + Convert.ToInt64(t).ToString(CultureInfo.InvariantCulture);
            }
        }
    }
}
#endif
