using System;
using System.Linq;
using System.Reflection;
using System.Text;

namespace Tia.Worker.Inspect
{
    /// <summary>
    /// Builds C# XML documentation ids (the <c>&lt;member name="..."&gt;</c> format of the compiler):
    /// <c>T:</c>, <c>P:</c>, <c>M:</c>, <c>E:</c>, <c>F:</c>; nested types joined with '.', generic arity with
    /// a backtick on types and a double backtick on methods, constructors as <c>#ctor</c>, constructed
    /// generic parameters in braces, by-ref as '@', arrays as <c>[]</c> / <c>[0:,0:]</c>, conversion operators
    /// with a <c>~ReturnType</c> suffix.
    /// </summary>
    internal static class XmlDocId
    {
        /// <summary>Name of a type definition as used after <c>T:</c> and before a member name.</summary>
        public static string TypeName(Type t)
        {
            if (t.IsNested)
                return TypeName(t.DeclaringType) + "." + t.Name;
            return string.IsNullOrEmpty(t.Namespace) ? t.Name : t.Namespace + "." + t.Name;
        }

        public static string ForType(Type t) => "T:" + TypeName(t);

        public static string ForField(FieldInfo f) => "F:" + TypeName(f.DeclaringType) + "." + EscapeName(f.Name);

        public static string ForEvent(EventInfo e) => "E:" + TypeName(e.DeclaringType) + "." + EscapeName(e.Name);

        public static string ForProperty(PropertyInfo p)
        {
            var idx = p.GetIndexParameters();
            var sb = new StringBuilder("P:").Append(TypeName(p.DeclaringType)).Append('.').Append(EscapeName(p.Name));
            if (idx.Length > 0)
                sb.Append('(').Append(string.Join(",", idx.Select(x => ParamType(x.ParameterType)))).Append(')');
            return sb.ToString();
        }

        public static string ForMethod(MethodBase m)
        {
            var sb = new StringBuilder("M:").Append(TypeName(m.DeclaringType)).Append('.');
            if (m is ConstructorInfo)
                sb.Append(m.IsStatic ? "#cctor" : "#ctor");
            else
            {
                sb.Append(EscapeName(m.Name));
                if (m.IsGenericMethodDefinition)
                    sb.Append("``").Append(m.GetGenericArguments().Length);
            }
            var ps = m.GetParameters();
            if (ps.Length > 0)
                sb.Append('(').Append(string.Join(",", ps.Select(x => ParamType(x.ParameterType)))).Append(')');
            if (m is MethodInfo mi && (m.Name == "op_Implicit" || m.Name == "op_Explicit"))
                sb.Append('~').Append(ParamType(mi.ReturnType));
            return sb.ToString();
        }

        /// <summary>Explicit interface implementations use '#' instead of '.' in the member name.</summary>
        private static string EscapeName(string name) => name.Replace('.', '#');

        /// <summary>Type reference inside a parameter list.</summary>
        public static string ParamType(Type t)
        {
            if (t.IsByRef)
                return ParamType(t.GetElementType()) + "@";
            if (t.IsPointer)
                return ParamType(t.GetElementType()) + "*";
            if (t.IsArray)
            {
                var rank = t.GetArrayRank();
                var elem = ParamType(t.GetElementType());
                if (rank == 1 && t == t.GetElementType().MakeArrayType())
                    return elem + "[]";
                return elem + "[" + string.Join(",", Enumerable.Repeat("0:", rank)) + "]";
            }
            if (t.IsGenericParameter)
                return (t.DeclaringMethod != null ? "``" : "`") + t.GenericParameterPosition;
            if (t.IsGenericType)
                return GenericRef(t);
            return TypeName(t);
        }

        /// <summary>
        /// Generic type reference: the arity suffix is replaced by the argument list in braces; for nested
        /// generic types the arguments are distributed over the declaring chain (outer arguments first).
        /// </summary>
        private static string GenericRef(Type t)
        {
            var args = t.GetGenericArguments();
            var def = t.IsGenericTypeDefinition ? t : t.GetGenericTypeDefinition();
            var chain = new System.Collections.Generic.List<Type>();
            for (var c = def; c != null; c = c.IsNested ? c.DeclaringType : null)
                chain.Insert(0, c);

            var sb = new StringBuilder();
            if (!string.IsNullOrEmpty(chain[0].Namespace))
                sb.Append(chain[0].Namespace).Append('.');
            var used = 0;
            for (var i = 0; i < chain.Count; i++)
            {
                if (i > 0)
                    sb.Append('.');
                var name = chain[i].Name;
                var tick = name.IndexOf('`');
                var own = 0;
                if (tick >= 0)
                {
                    own = int.Parse(name.Substring(tick + 1), System.Globalization.CultureInfo.InvariantCulture);
                    name = name.Substring(0, tick);
                }
                sb.Append(name);
                if (own > 0)
                {
                    sb.Append('{')
                      .Append(string.Join(",", args.Skip(used).Take(own).Select(ParamType)))
                      .Append('}');
                    used += own;
                }
            }
            return sb.ToString();
        }
    }
}
