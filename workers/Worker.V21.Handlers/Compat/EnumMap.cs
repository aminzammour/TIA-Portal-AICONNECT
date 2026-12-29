using System;
using System.Collections.Generic;
using System.Linq;

namespace Tia.Worker.Handlers.Compat
{
    /// <summary>
    /// Enum values cross the protocol as stable strings owned by tia-mcp (SPEC 3.4). The stable enum name and
    /// member strings never change; each version maps them to its own Openness enum members.
    /// </summary>
    internal interface IEnumMap
    {
        /// <summary>Stable enum names (e.g. <c>InputDelayCH0</c>, <c>ProgrammingLanguage</c>), sorted.</summary>
        IReadOnlyList<string> EnumNames { get; }

        /// <summary>Stable member strings of one enum, sorted; empty if unknown.</summary>
        IReadOnlyList<string> Members(string enumName);

        /// <summary>Openness enum value -> (stable enum name, stable member).</summary>
        bool TryToStable(object value, out string enumName, out string member);

        /// <summary>(stable enum name, stable member) -> boxed Openness enum value of this version.</summary>
        bool TryFromStable(string enumName, string member, out object value);

        /// <summary>Stable member of the Openness enum type <paramref name="enumType"/> -> boxed value (generic layer, M6).</summary>
        bool TryFromStable(Type enumType, string member, out object value);
    }

    /// <summary>One stable enum <-> one Openness enum type of the compiled version.</summary>
    internal sealed class EnumTable
    {
        private readonly Dictionary<string, object> _toValue;
        private readonly Dictionary<object, string> _toStable;

        private EnumTable(string name, Type enumType, Dictionary<string, object> toValue)
        {
            Name = name;
            EnumType = enumType;
            _toValue = toValue;
            _toStable = new Dictionary<object, string>();
            // Several members may share a value; the ordinal-first stable name wins (deterministic).
            foreach (var kv in toValue.OrderBy(k => k.Key, StringComparer.Ordinal))
                if (!_toStable.ContainsKey(kv.Value))
                    _toStable[kv.Value] = kv.Key;
            Members = toValue.Keys.OrderBy(k => k, StringComparer.Ordinal).ToArray();
        }

        public string Name { get; }
        public Type EnumType { get; }
        public IReadOnlyList<string> Members { get; }

        public static EnumTable Create<TEnum>(string stableName, Dictionary<string, TEnum> map) where TEnum : struct, Enum =>
            new EnumTable(stableName, typeof(TEnum),
                map.ToDictionary(kv => kv.Key, kv => (object)kv.Value, StringComparer.Ordinal));

        public bool TryToStable(object value, out string member) => _toStable.TryGetValue(value, out member);

        public bool TryFromStable(string member, out object value) => _toValue.TryGetValue(member, out value);
    }

    /// <summary><see cref="IEnumMap"/> over a set of <see cref="EnumTable"/>s.</summary>
    internal sealed class EnumMap : IEnumMap
    {
        private readonly Dictionary<string, EnumTable> _byName;
        private readonly Dictionary<Type, EnumTable> _byType;

        public EnumMap(IEnumerable<EnumTable> tables)
        {
            var list = tables.ToList();
            _byName = list.ToDictionary(t => t.Name, StringComparer.Ordinal);
            _byType = list.ToDictionary(t => t.EnumType);
            EnumNames = _byName.Keys.OrderBy(k => k, StringComparer.Ordinal).ToArray();
        }

        public IReadOnlyList<string> EnumNames { get; }

        public IReadOnlyList<string> Members(string enumName) =>
            _byName.TryGetValue(enumName, out var t) ? t.Members : (IReadOnlyList<string>)Array.Empty<string>();

        public bool TryToStable(object value, out string enumName, out string member)
        {
            enumName = null;
            member = null;
            if (value == null || !_byType.TryGetValue(value.GetType(), out var t))
                return false;
            enumName = t.Name;
            return t.TryToStable(value, out member);
        }

        public bool TryFromStable(string enumName, string member, out object value)
        {
            value = null;
            return enumName != null && member != null && _byName.TryGetValue(enumName, out var t) && t.TryFromStable(member, out value);
        }

        public bool TryFromStable(Type enumType, string member, out object value)
        {
            value = null;
            return enumType != null && member != null && _byType.TryGetValue(enumType, out var t) && t.TryFromStable(member, out value);
        }
    }
}
