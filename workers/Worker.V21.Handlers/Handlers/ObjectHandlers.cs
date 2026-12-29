using System;
using System.Collections;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Reflection;
using Newtonsoft.Json.Linq;
using Siemens.Engineering;
using Tia.Worker.Common;
using Tia.Worker.Handlers.Compat;
using MethodInfo = Tia.Worker.Common.MethodInfo;
using ParameterInfo = Tia.Worker.Common.ParameterInfo;

namespace Tia.Worker.Handlers
{
    /// <summary>
    /// object.describe / object.get_attributes / object.list_children over Openness' generic API:
    /// <c>IEngineeringObject.GetAttributeInfos()</c>, <c>GetAttribute(string)</c>, <c>GetCompositionInfos()</c>,
    /// <c>GetComposition(string)</c>, <c>GetInvocationInfos()</c> and <c>IEngineeringServiceProvider.GetServiceInfos()</c>.
    /// Methods additionally include the public instance methods the object's Siemens type declares (.NET
    /// reflection on the proxy type; generic and attribute/service accessors excluded), so typed members such
    /// as <c>Export</c> show up even when they are not generic invocations.
    /// </summary>
    internal static class ObjectHandlers
    {
        public static void Register(Guard g, SessionState session)
        {
            g.Register<ObjectDescribeParams, ObjectDescription>("object.describe", "object.describe", (p, ctx) => Describe(ProjectHandlers.Model(session, ctx), p));
            g.Register<GetAttributesParams, GetAttributesResult>("object.get_attributes", "object.get_attributes", (p, ctx) => GetAttributes(ProjectHandlers.Model(session, ctx), p, session.Log));
            g.Register<ListChildrenParams, ListChildrenResult>("object.list_children", "object.list_children", (p, ctx) => ListChildren(ProjectHandlers.Model(session, ctx), p));
        }

        // --------------------------------------------------------------------------------------------
        // object.describe

        private static ObjectDescription Describe(ProjectModel m, ObjectDescribeParams p)
        {
            var node = m.Resolve(p.Path);
            if (p.Service != null)
                node = ServiceNode(node, p.Service, p.Path);
            var d = new ObjectDescription { Type = node.ProtocolKind };

            var comps = new Dictionary<string, string>(StringComparer.Ordinal);
            foreach (var (name, kind) in ProjectModel.ModelCompositions(node))
                comps[name] = kind;
            if (node.Obj == null)
            {
                d.Children = Sorting.ByKey(comps.Select(kv => new ChildKind { Name = kv.Key, Kind = kv.Value }), c => c.Name);
                return d;
            }
            foreach (var (name, kind) in ProjectModel.GenericCompositions(node))
                if (!comps.ContainsKey(name))
                    comps[name] = kind;
            d.Children = Sorting.ByKey(comps.Select(kv => new ChildKind { Name = kv.Key, Kind = kv.Value }), c => c.Name);

            foreach (var info in node.Obj.GetAttributeInfos())
            {
                var access = Access(info.AccessMode);
                if (access == null)
                    continue;
                d.Attributes.Add(new AttributeInfo { Name = info.Name, Type = SupportedTypes(info.SupportedTypes), Access = access });
            }
            d.Attributes = Sorting.ByKey(d.Attributes, a => a.Name);

            if (node.Obj is IEngineeringServiceProvider sp)
            {
                d.Services = sp.GetServiceInfos()
                    .Select(s => s.Type?.Name)
                    .Where(n => !string.IsNullOrEmpty(n))
                    .Distinct(StringComparer.Ordinal)
                    .OrderBy(n => n, CodePointComparer.Instance)
                    .ToList();
            }

            d.Methods = Methods(node.Obj);
            return d;
        }

        /// <summary>The service <paramref name="service"/> of the object at <paramref name="path"/> as a generic node (M6 scope).</summary>
        internal static Node ServiceNode(Node node, string service, ObjectPath path)
        {
            if (node.Obj == null)
                throw new WorkerException(TiaCodes.NotFound, "`" + path + "` offers no service `" + service + "`",
                    details: new JObject { ["path"] = path.ToString(), ["service"] = service });
            return new Node { Kind = NodeKind.Generic, Obj = HwHandlers.ServiceOf(node.Obj, service, path), Plc = node.Plc };
        }

        private static string Access(EngineeringAttributeAccessMode mode)
        {
            switch (mode)
            {
                case EngineeringAttributeAccessMode.Read: return AttributeAccess.Read;
                case EngineeringAttributeAccessMode.ReadWrite: return AttributeAccess.ReadWrite;
                case EngineeringAttributeAccessMode.Write: return AttributeAccess.Write;
                default: return null;
            }
        }

        private static string SupportedTypes(IEnumerable<Type> types)
        {
            var names = (types ?? Enumerable.Empty<Type>()).Select(TypeName).Distinct(StringComparer.Ordinal).ToList();
            return names.Count == 0 ? "Object" : string.Join("|", names);
        }

        private static readonly HashSet<string> ExcludedMethods = new HashSet<string>(StringComparer.Ordinal)
        {
            "Equals", "GetHashCode", "ToString", "GetType",
            "GetAttribute", "GetAttributes", "SetAttribute", "SetAttributes", "GetAttributeInfos",
            "GetComposition", "GetCompositionInfos", "GetCreationInfos", "GetInvocationInfos", "Invoke",
            "GetService", "GetServiceInfos",
        };

        private static List<MethodInfo> Methods(IEngineeringObject obj)
        {
            var list = new List<MethodInfo>();
            var seen = new HashSet<string>(StringComparer.Ordinal);
            void Add(MethodInfo mi)
            {
                var key = mi.Name + "(" + string.Join(",", mi.Parameters.Select(x => x.Type)) + ")";
                if (seen.Add(key))
                    list.Add(mi);
            }

            foreach (var inv in obj.GetInvocationInfos())
            {
                Add(new MethodInfo
                {
                    Name = inv.Name,
                    Parameters = (inv.ParameterInfos ?? new List<EngineeringInvocationParameterInfo>())
                        .Select(x => new ParameterInfo { Name = x.Name, Type = TypeName(x.Type) }).ToList(),
                    ReturnType = inv.Type == null ? "Void" : TypeName(inv.Type),
                });
            }

            foreach (var mi in obj.GetType().GetMethods(BindingFlags.Public | BindingFlags.Instance))
            {
                if (mi.IsSpecialName || mi.IsGenericMethodDefinition || ExcludedMethods.Contains(mi.Name))
                    continue;
                var ns = mi.DeclaringType?.Namespace;
                if (ns == null || !ns.StartsWith("Siemens.Engineering", StringComparison.Ordinal))
                    continue;
                Add(new MethodInfo
                {
                    Name = mi.Name,
                    Parameters = mi.GetParameters().Select(x => new ParameterInfo { Name = x.Name, Type = TypeName(x.ParameterType) }).ToList(),
                    ReturnType = TypeName(mi.ReturnType),
                });
            }

            return list
                .OrderBy(x => x.Name, CodePointComparer.Instance)
                .ThenBy(x => x.Parameters.Count)
                .ThenBy(x => string.Join(",", x.Parameters.Select(y => y.Type)), CodePointComparer.Instance)
                .ToList();
        }

        /// <summary>Short C#-like type name: <c>IEnumerable&lt;PlcBlock&gt;</c>, <c>Void</c>, <c>String</c>.</summary>
        internal static string TypeName(Type t)
        {
            if (t == null)
                return "Object";
            if (t.IsGenericType)
            {
                var n = t.Name;
                var tick = n.IndexOf('`');
                if (tick >= 0)
                    n = n.Substring(0, tick);
                return n + "<" + string.Join(", ", t.GetGenericArguments().Select(TypeName)) + ">";
            }
            if (t.IsArray)
                return TypeName(t.GetElementType()) + "[]";
            return t.Name;
        }

        // --------------------------------------------------------------------------------------------
        // object.get_attributes

        /// <summary>
        /// Without <c>names</c>: every readable attribute (read/readwrite) of GetAttributeInfos; attributes whose read
        /// fails are skipped (logged). With <c>names</c>: each must exist (NOT_FOUND otherwise, as the fake).
        /// </summary>
        private static GetAttributesResult GetAttributes(ProjectModel m, GetAttributesParams p, WorkerLog log)
        {
            var node = m.Resolve(p.Path);
            if (p.Service != null)
                node = ServiceNode(node, p.Service, p.Path);
            var result = new GetAttributesResult();
            var obj = node.Obj;
            if (p.Names == null)
            {
                if (obj == null)
                    return result;
                foreach (var info in obj.GetAttributeInfos())
                {
                    if (info.AccessMode != EngineeringAttributeAccessMode.Read && info.AccessMode != EngineeringAttributeAccessMode.ReadWrite)
                        continue;
                    try
                    {
                        result.Values[info.Name] = Marshal(obj.GetAttribute(info.Name), 0);
                    }
                    catch (Exception e) when (SessionState.IsOpenness(e))
                    {
                        log.Warn("GetAttribute(`" + info.Name + "`) on " + node.DiagnosticTypeName + " failed: " + e.Message);
                    }
                }
                return result;
            }
            var known = obj == null
                ? new HashSet<string>(StringComparer.Ordinal)
                : new HashSet<string>(obj.GetAttributeInfos().Select(i => i.Name), StringComparer.Ordinal);
            foreach (var name in p.Names)
            {
                if (obj == null || name == null)
                    throw AttributeNotFound(p.Path, name);
                object value;
                try
                {
                    value = obj.GetAttribute(name);
                }
                catch (Exception e) when (!known.Contains(name) && SessionState.IsOpenness(e))
                {
                    throw AttributeNotFound(p.Path, name);
                }
                result.Values[name] = Marshal(value, 0);
            }
            return result;
        }

        private static WorkerException AttributeNotFound(ObjectPath path, string name) =>
            new WorkerException(TiaCodes.NotFound, "attribute `" + name + "` not found on `" + path + "`",
                details: new JObject { ["path"] = path.ToString(), ["attribute"] = name });

        private const int MaxDepth = 3;
        private const int MaxItems = 1000;

        /// <summary>
        /// Openness value -> JSON. Enums go through the Compat enum map (stable strings) and fall back to the
        /// member name; DateTime as UTC ISO 8601; MultilingualText as {culture: text}; engineering objects as
        /// {type, name}; collections as arrays (bounded).
        /// </summary>
        internal static JToken Marshal(object v, int depth)
        {
            switch (v)
            {
                case null: return JValue.CreateNull();
                case string s: return s;
                case bool b: return b;
                case byte _: case sbyte _: case short _: case ushort _: case int _: case long _:
                    return Convert.ToInt64(v, CultureInfo.InvariantCulture);
                case uint ui: return (ulong)ui;
                case ulong ul: return ul;
                case float f: return (double)f;
                case double d: return d;
                case decimal dec: return dec;
                case char c: return c.ToString();
                case Enum e:
                    return CompatLayer.Current.Enums.TryToStable(e, out _, out var member) ? member : e.ToString();
                case DateTime dt: return ProjectHandlers.Iso(dt);
                case DateTimeOffset dto: return dto.ToUniversalTime().ToString("o", CultureInfo.InvariantCulture);
                case TimeSpan ts: return ts.ToString("c", CultureInfo.InvariantCulture);
                case Guid g: return g.ToString("D");
                case Version ver: return ver.ToString();
                case CultureInfo ci: return ci.Name;
                case FileSystemInfo fsi: return fsi.FullName;
                case byte[] bytes: return Convert.ToBase64String(bytes);
                case MultilingualText mt: return Multilingual(mt);
                case Language lang: return lang.Culture?.Name;
                case IEngineeringObject eo:
                    return new JObject { ["type"] = eo.GetType().Name, ["name"] = ProjectModel.TryName(eo) };
                case IEnumerable en:
                {
                    var arr = new JArray();
                    if (depth >= MaxDepth)
                        return arr;
                    foreach (var item in en)
                    {
                        if (arr.Count >= MaxItems)
                            break;
                        arr.Add(Marshal(item, depth + 1));
                    }
                    return arr;
                }
                default:
                    return v.ToString();
            }
        }

        private static JObject Multilingual(MultilingualText mt)
        {
            var texts = new SortedDictionary<string, string>(StringComparer.Ordinal);
            foreach (var item in mt.Items)
            {
                var culture = item.Language?.Culture?.Name ?? "";
                var text = item.Text;
                if (!string.IsNullOrEmpty(text))
                    texts[culture] = text;
            }
            var o = new JObject();
            foreach (var kv in texts)
                o[kv.Key] = kv.Value;
            return o;
        }

        // --------------------------------------------------------------------------------------------
        // object.list_children

        /// <summary>
        /// Model children (optionally one model composition); a composition that is not part of the model but
        /// exists in GetCompositionInfos lists its named elements generically; anything else is VALIDATION_FAILED.
        /// </summary>
        private static ListChildrenResult ListChildren(ProjectModel m, ListChildrenParams p)
        {
            var node = m.Resolve(p.Path);
            List<Child> children;
            if (p.Composition == null)
            {
                children = m.Children(node);
            }
            else if (ProjectModel.ModelCompositions(node).Any(c => c.Name == p.Composition))
            {
                children = m.Children(node).Where(c => c.Composition == p.Composition).ToList();
            }
            else if (node.Obj != null && ProjectModel.GenericCompositions(node).Any(c => c.Name == p.Composition))
            {
                children = m.GenericChildren(node, p.Composition);
            }
            else
            {
                throw WorkerException.Validation("`" + p.Path + "` has no composition `" + p.Composition + "`", null,
                    new JObject { ["path"] = p.Path.ToString(), ["composition"] = p.Composition });
            }
            var infos = children.Select(c => new ChildInfo { Path = p.Path.Join(c.Name), Name = c.Name, Type = c.Node.ProtocolKind });
            return new ListChildrenResult { Children = Sorting.ByPath(infos, c => c.Path) };
        }
    }
}
