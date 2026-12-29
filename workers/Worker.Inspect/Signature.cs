using System;
using System.Linq;
using System.Reflection;

namespace Tia.Worker.Inspect
{
    /// <summary>Short, human-readable signatures for the inventory (<c>Void Export(FileInfo)</c>).</summary>
    internal static class Signature
    {
        public static string Short(Type t)
        {
            if (t.IsByRef)
                return Short(t.GetElementType()) + "&";
            if (t.IsPointer)
                return Short(t.GetElementType()) + "*";
            if (t.IsArray)
                return Short(t.GetElementType()) + "[" + new string(',', t.GetArrayRank() - 1) + "]";
            if (t.IsGenericParameter)
                return t.Name;
            var name = t.Name;
            var tick = name.IndexOf('`');
            if (tick >= 0)
                name = name.Substring(0, tick);
            if (t.IsNested && !t.IsGenericParameter)
                name = ShortDeclaring(t.DeclaringType) + "." + name;
            if (t.IsGenericType)
            {
                // Only the type's own arguments (not the ones inherited from a generic declaring type).
                var all = t.GetGenericArguments();
                var outer = t.IsNested ? t.DeclaringType.GetGenericArguments().Length : 0;
                var own = all.Skip(outer).ToArray();
                if (own.Length > 0)
                    name += "<" + string.Join(", ", own.Select(Short)) + ">";
            }
            return name;
        }

        private static string ShortDeclaring(Type t)
        {
            var name = t.Name;
            var tick = name.IndexOf('`');
            if (tick >= 0)
                name = name.Substring(0, tick);
            return t.IsNested ? ShortDeclaring(t.DeclaringType) + "." + name : name;
        }

        private static string Params(ParameterInfo[] ps) =>
            string.Join(", ", ps.Select(p =>
            {
                var prefix = p.ParameterType.IsByRef ? (p.IsOut ? "out " : "ref ") : "";
                var type = p.ParameterType.IsByRef ? p.ParameterType.GetElementType() : p.ParameterType;
                var parms = p.GetCustomAttributesData().Any(a => a.AttributeType.FullName == "System.ParamArrayAttribute") ? "params " : "";
                return parms + prefix + Short(type);
            }));

        public static string ForMethod(MethodBase m)
        {
            var stat = m.IsStatic ? "static " : "";
            if (m is ConstructorInfo)
                return stat + ".ctor(" + Params(m.GetParameters()) + ")";
            var mi = (MethodInfo)m;
            var gen = mi.IsGenericMethodDefinition
                ? "<" + string.Join(", ", mi.GetGenericArguments().Select(a => a.Name)) + ">"
                : "";
            return stat + Short(mi.ReturnType) + " " + m.Name + gen + "(" + Params(m.GetParameters()) + ")";
        }

        public static string ForProperty(PropertyInfo p)
        {
            var getter = p.GetGetMethod(false);
            var setter = p.GetSetMethod(false);
            var any = getter ?? setter;
            var stat = any != null && any.IsStatic ? "static " : "";
            var idx = p.GetIndexParameters();
            var name = idx.Length > 0 ? "this[" + Params(idx) + "]" : p.Name;
            var acc = (getter != null ? " get;" : "") + (setter != null ? " set;" : "");
            return stat + Short(p.PropertyType) + " " + name + " {" + acc + " }";
        }

        public static string ForEvent(EventInfo e)
        {
            var add = e.GetAddMethod(false);
            var stat = add != null && add.IsStatic ? "static " : "";
            return stat + "event " + Short(e.EventHandlerType) + " " + e.Name;
        }

        public static string ForField(FieldInfo f)
        {
            if (f.IsLiteral)
            {
                object raw;
                try { raw = f.GetRawConstantValue(); }
                catch (Exception) { raw = null; }
                var val = raw == null ? "null" : Convert.ToString(raw, System.Globalization.CultureInfo.InvariantCulture);
                return (f.DeclaringType.IsEnum ? "" : "const " + Short(f.FieldType) + " ") + f.Name + " = " + val;
            }
            var mods = (f.IsStatic ? "static " : "") + (f.IsInitOnly ? "readonly " : "");
            return mods + Short(f.FieldType) + " " + f.Name;
        }

        public static string ForType(Type t)
        {
            string kind;
            if (t.IsInterface) kind = "interface";
            else if (t.IsEnum) kind = "enum";
            else if (t.IsValueType) kind = "struct";
            else if (typeof(Delegate).IsAssignableFrom(t) && t != typeof(Delegate) && t != typeof(MulticastDelegate)) kind = "delegate";
            else if (t.IsAbstract && t.IsSealed) kind = "static class";
            else if (t.IsAbstract) kind = "abstract class";
            else if (t.IsSealed) kind = "sealed class";
            else kind = "class";

            var bases = new System.Collections.Generic.List<string>();
            if (t.IsEnum)
                bases.Add(Short(Enum.GetUnderlyingType(t)));
            else if (t.BaseType != null && t.BaseType != typeof(object) && t.BaseType != typeof(ValueType)
                     && kind != "delegate")
                bases.Add(Short(t.BaseType));
            if (!t.IsEnum && kind != "delegate")
            {
                Type[] ifaces;
                try { ifaces = t.GetInterfaces(); }
                catch (Exception) { ifaces = Type.EmptyTypes; }
                // Only interfaces the type introduces itself, sorted for determinism.
                var inherited = t.BaseType == null ? Type.EmptyTypes : SafeInterfaces(t.BaseType);
                bases.AddRange(ifaces.Except(inherited).Select(Short).OrderBy(s => s, StringComparer.Ordinal));
            }
            var name = Short(t);
            return kind + " " + name + (bases.Count > 0 ? " : " + string.Join(", ", bases) : "");
        }

        private static Type[] SafeInterfaces(Type t)
        {
            try { return t.GetInterfaces(); }
            catch (Exception) { return Type.EmptyTypes; }
        }
    }
}
