using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Text;
using System.Xml;
using Newtonsoft.Json;

namespace Tia.Worker.Inspect
{
    /// <summary>
    /// <c>Worker.Inspect.exe --api-dir &lt;dir&gt; --out &lt;file&gt; --tia-version V21 [--generated-at &lt;text&gt;] [--no-xml-check]</c>
    /// Reflects every public type and member of every <c>Siemens.Engineering*.dll</c> in the given folder and writes the
    /// raw inventory (format: crates/tia-coverage/src/inventory.rs). Pure reflection: no TiaPortal instance is created.
    /// Only member ids are compared with the XML doc files; no documentation text is ever read into the output.
    /// </summary>
    internal static class Program
    {
        private const BindingFlags Declared =
            BindingFlags.Public | BindingFlags.Instance | BindingFlags.Static | BindingFlags.DeclaredOnly;

        private sealed class Member
        {
            public string Id, Assembly, Type, Kind, Name, Signature, DeclaringType;
            public bool IsStatic, Obsolete;
        }

        private static string _apiDir;

        /// <summary>Doc-id names of non-public types (only used to explain XML self-check misses).</summary>
        private static readonly HashSet<string> HiddenTypes = new HashSet<string>(StringComparer.Ordinal);

        /// <summary>Doc ids of non-public (protected/internal/private) members of public types.</summary>
        private static readonly HashSet<string> HiddenMembers = new HashSet<string>(StringComparer.Ordinal);

        private static int Main(string[] args)
        {
            string apiDir = null, outFile = null, version = null, generatedAt = null;
            var xmlCheck = true;
            for (var i = 0; i < args.Length; i++)
            {
                string Next() => i + 1 < args.Length ? args[++i] : throw new ArgumentException("missing value for " + args[i]);
                switch (args[i])
                {
                    case "--api-dir": apiDir = Next(); break;
                    case "--out": outFile = Next(); break;
                    case "--tia-version": version = Next(); break;
                    case "--generated-at": generatedAt = Next(); break;
                    case "--no-xml-check": xmlCheck = false; break;
                    default:
                        Console.Error.WriteLine("unknown argument: " + args[i]);
                        return Usage();
                }
            }
            if (apiDir == null || outFile == null || version == null)
                return Usage();
            if (!Directory.Exists(apiDir))
            {
                Console.Error.WriteLine("api dir not found: " + apiDir);
                return 2;
            }
            _apiDir = Path.GetFullPath(apiDir);
            // Must be installed before any Siemens assembly is touched (docs/verified-facts.md section 1).
            AppDomain.CurrentDomain.AssemblyResolve += ResolveFromApiDir;

            // Day precision keeps reruns on the same day byte-identical.
            generatedAt = generatedAt ?? DateTime.UtcNow.ToString("yyyy-MM-dd", System.Globalization.CultureInfo.InvariantCulture);

            var members = new List<Member>();
            var assemblies = new List<(string name, string version, string fileVersion)>();
            var failures = new List<string>();
            var perAssembly = new SortedDictionary<string, int[]>(StringComparer.Ordinal); // types, members

            var files = Directory.GetFiles(_apiDir, "Siemens.Engineering*.dll")
                                 .OrderBy(f => Path.GetFileName(f), StringComparer.Ordinal).ToList();
            foreach (var file in files)
            {
                Assembly asm;
                try { asm = Assembly.LoadFrom(file); }
                catch (Exception e)
                {
                    failures.Add("load " + Path.GetFileName(file) + ": " + e.GetType().Name + ": " + e.Message);
                    continue;
                }
                var an = asm.GetName();
                var fv = FileVersionInfo.GetVersionInfo(file).FileVersion ?? "";
                assemblies.Add((an.Name, an.Version.ToString(), fv));
                var counts = new int[2];
                perAssembly[an.Name] = counts;

                foreach (var t in VisibleTypes(asm, failures).OrderBy(XmlDocId.TypeName, StringComparer.Ordinal))
                {
                    var typeName = XmlDocId.TypeName(t);
                    counts[0]++;
                    members.Add(new Member
                    {
                        Id = XmlDocId.ForType(t), Assembly = an.Name, Type = typeName, Kind = "type",
                        Name = t.Name, Signature = Safe(() => Signature.ForType(t), failures, typeName),
                        DeclaringType = t.IsNested ? XmlDocId.TypeName(t.DeclaringType) : "",
                        IsStatic = t.IsAbstract && t.IsSealed, Obsolete = IsObsolete(t),
                    });
                    if (IsDelegate(t))
                        continue; // Invoke/BeginInvoke/EndInvoke are runtime plumbing, not Openness API.
                    var before = members.Count;
                    AddMembers(t, typeName, an.Name, members, failures);
                    counts[1] += members.Count - before;
                    if (xmlCheck)
                        CollectHiddenMembers(t);
                }
                if (xmlCheck)
                    CollectHiddenTypes(asm);
            }

            // Ids must be unique (validated by tia-coverage); keep the first, report the rest.
            var unique = new List<Member>();
            var seen = new HashSet<string>(StringComparer.Ordinal);
            foreach (var m in members.OrderBy(m => m.Id, StringComparer.Ordinal))
            {
                if (seen.Add(m.Id)) unique.Add(m);
                else failures.Add("duplicate id dropped: " + m.Id);
            }

            WriteInventory(outFile, version, generatedAt, assemblies, unique);

            Console.WriteLine("inventory: " + outFile);
            Console.WriteLine($"assemblies: {assemblies.Count}, members (incl. types): {unique.Count}");
            foreach (var kv in perAssembly)
                Console.WriteLine($"  {kv.Key,-42} types {kv.Value[0],6}  members {kv.Value[1],7}");
            foreach (var kind in unique.GroupBy(m => m.Kind).OrderBy(g => g.Key, StringComparer.Ordinal))
                Console.WriteLine($"  kind {kind.Key,-12} {kind.Count(),7}");
            Console.WriteLine("failures: " + failures.Count);
            foreach (var f in failures.Take(50))
                Console.WriteLine("  " + f);

            if (xmlCheck)
                XmlSelfCheck(_apiDir, new HashSet<string>(unique.Select(m => m.Id), StringComparer.Ordinal));
            return 0;
        }

        private static int Usage()
        {
            Console.Error.WriteLine("usage: Worker.Inspect --api-dir <dir> --out <file> --tia-version <V21|V20|V19> [--generated-at <text>] [--no-xml-check]");
            return 2;
        }

        private static Assembly ResolveFromApiDir(object sender, ResolveEventArgs e)
        {
            var name = new AssemblyName(e.Name).Name;
            if (!name.StartsWith("Siemens.", StringComparison.Ordinal))
                return null;
            var path = Path.Combine(_apiDir, name + ".dll");
            return File.Exists(path) ? Assembly.LoadFrom(path) : null;
        }

        private static IEnumerable<Type> VisibleTypes(Assembly asm, List<string> failures)
        {
            try { return asm.GetExportedTypes(); }
            catch (Exception e)
            {
                failures.Add("GetExportedTypes " + asm.GetName().Name + ": " + e.GetType().Name + " (falling back to GetTypes)");
            }
            try { return asm.GetTypes().Where(t => t.IsVisible).ToArray(); }
            catch (ReflectionTypeLoadException e)
            {
                foreach (var le in e.LoaderExceptions.Where(x => x != null).Select(x => x.Message).Distinct().Take(20))
                    failures.Add("type load " + asm.GetName().Name + ": " + le);
                return e.Types.Where(t => t != null && t.IsVisible).ToArray();
            }
        }

        private static void AddMembers(Type t, string typeName, string asm, List<Member> members, List<string> failures)
        {
            Member Make(string id, string kind, string name, string sig, bool isStatic, bool obsolete) => new Member
            {
                Id = id, Assembly = asm, Type = typeName, Kind = kind, Name = name, Signature = sig,
                DeclaringType = typeName, IsStatic = isStatic, Obsolete = obsolete,
            };

            foreach (var c in Try(() => t.GetConstructors(Declared), failures, typeName))
                Try(() => members.Add(Make(XmlDocId.ForMethod(c), "constructor", ".ctor", Signature.ForMethod(c), c.IsStatic, IsObsolete(c))), failures, typeName + "..ctor");
            foreach (var m in Try(() => t.GetMethods(Declared), failures, typeName))
            {
                if (m.IsSpecialName && !m.Name.StartsWith("op_", StringComparison.Ordinal))
                    continue; // property/event accessors are covered by P:/E:
                Try(() => members.Add(Make(XmlDocId.ForMethod(m), "method", m.Name, Signature.ForMethod(m), m.IsStatic, IsObsolete(m))), failures, typeName + "." + m.Name);
            }
            foreach (var p in Try(() => t.GetProperties(Declared), failures, typeName))
                Try(() =>
                {
                    var acc = p.GetGetMethod(false) ?? p.GetSetMethod(false);
                    members.Add(Make(XmlDocId.ForProperty(p), "property", p.Name, Signature.ForProperty(p), acc != null && acc.IsStatic, IsObsolete(p)));
                }, failures, typeName + "." + p.Name);
            foreach (var e in Try(() => t.GetEvents(Declared), failures, typeName))
                Try(() =>
                {
                    var add = e.GetAddMethod(false);
                    members.Add(Make(XmlDocId.ForEvent(e), "event", e.Name, Signature.ForEvent(e), add != null && add.IsStatic, IsObsolete(e)));
                }, failures, typeName + "." + e.Name);
            foreach (var f in Try(() => t.GetFields(Declared), failures, typeName))
            {
                if (f.IsSpecialName)
                    continue; // enum value__
                Try(() => members.Add(Make(XmlDocId.ForField(f), "field", f.Name, Signature.ForField(f), f.IsStatic, IsObsolete(f))), failures, typeName + "." + f.Name);
            }
        }

        private static void CollectHiddenTypes(Assembly asm)
        {
            Type[] all;
            try { all = asm.GetTypes(); }
            catch (ReflectionTypeLoadException e) { all = e.Types.Where(x => x != null).ToArray(); }
            catch (Exception) { return; }
            foreach (var t in all.Where(x => !x.IsVisible))
            {
                try { HiddenTypes.Add(XmlDocId.TypeName(t)); }
                catch (Exception) { /* diagnostics only */ }
            }
        }

        private static void CollectHiddenMembers(Type t)
        {
            const BindingFlags np = BindingFlags.NonPublic | BindingFlags.Instance | BindingFlags.Static | BindingFlags.DeclaredOnly;
            try
            {
                foreach (var m in t.GetMethods(np)) HiddenMembers.Add(XmlDocId.ForMethod(m));
                foreach (var c in t.GetConstructors(np)) HiddenMembers.Add(XmlDocId.ForMethod(c));
                foreach (var p in t.GetProperties(np)) HiddenMembers.Add(XmlDocId.ForProperty(p));
                foreach (var e in t.GetEvents(np)) HiddenMembers.Add(XmlDocId.ForEvent(e));
                foreach (var f in t.GetFields(np)) HiddenMembers.Add(XmlDocId.ForField(f));
            }
            catch (Exception) { /* diagnostics only */ }
        }

        private static bool IsDelegate(Type t) =>
            t.BaseType == typeof(MulticastDelegate) || t.BaseType == typeof(Delegate);

        private static bool IsObsolete(MemberInfo m)
        {
            try { return m.GetCustomAttributesData().Any(a => a.AttributeType.FullName == "System.ObsoleteAttribute"); }
            catch (Exception) { return false; }
        }

        private static T[] Try<T>(Func<T[]> f, List<string> failures, string where)
        {
            try { return f(); }
            catch (Exception e)
            {
                failures.Add("reflect " + where + ": " + e.GetType().Name + ": " + e.Message);
                return new T[0];
            }
        }

        private static void Try(Action a, List<string> failures, string where)
        {
            try { a(); }
            catch (Exception e) { failures.Add("reflect " + where + ": " + e.GetType().Name + ": " + e.Message); }
        }

        private static string Safe(Func<string> f, List<string> failures, string where)
        {
            try { return f(); }
            catch (Exception e)
            {
                failures.Add("signature " + where + ": " + e.GetType().Name);
                return "";
            }
        }

        /// <summary>
        /// Pretty top level, one compact member object per line: small, deterministic, diff-friendly.
        /// Field names follow crates/tia-coverage/src/inventory.rs.
        /// </summary>
        private static void WriteInventory(string outFile, string version, string generatedAt,
            List<(string name, string version, string fileVersion)> assemblies, List<Member> members)
        {
            var dir = Path.GetDirectoryName(Path.GetFullPath(outFile));
            if (!string.IsNullOrEmpty(dir))
                Directory.CreateDirectory(dir);
            using (var w = new StreamWriter(outFile, false, new UTF8Encoding(false)) { NewLine = "\n" })
            {
                w.WriteLine("{");
                w.WriteLine("  \"tia_version\": " + JsonConvert.ToString(version) + ",");
                w.WriteLine("  \"generated_at\": " + JsonConvert.ToString(generatedAt) + ",");
                w.WriteLine("  \"generator\": \"Worker.Inspect\",");
                w.WriteLine("  \"assemblies\": [");
                for (var i = 0; i < assemblies.Count; i++)
                {
                    var a = assemblies[i];
                    w.WriteLine("    {\"name\":" + JsonConvert.ToString(a.name) + ",\"version\":" + JsonConvert.ToString(a.version) +
                                ",\"file_version\":" + JsonConvert.ToString(a.fileVersion) + "}" + (i + 1 < assemblies.Count ? "," : ""));
                }
                w.WriteLine("  ],");
                w.WriteLine("  \"members\": [");
                for (var i = 0; i < members.Count; i++)
                {
                    var m = members[i];
                    var sb = new StringBuilder("    {");
                    sb.Append("\"id\":").Append(JsonConvert.ToString(m.Id));
                    sb.Append(",\"assembly\":").Append(JsonConvert.ToString(m.Assembly));
                    sb.Append(",\"type\":").Append(JsonConvert.ToString(m.Type));
                    sb.Append(",\"kind\":").Append(JsonConvert.ToString(m.Kind));
                    sb.Append(",\"name\":").Append(JsonConvert.ToString(m.Name));
                    sb.Append(",\"signature\":").Append(JsonConvert.ToString(m.Signature));
                    sb.Append(",\"declaring_type\":").Append(JsonConvert.ToString(m.DeclaringType));
                    sb.Append(",\"is_static\":").Append(m.IsStatic ? "true" : "false");
                    sb.Append(",\"obsolete\":").Append(m.Obsolete ? "true" : "false");
                    sb.Append('}');
                    if (i + 1 < members.Count) sb.Append(',');
                    w.WriteLine(sb.ToString());
                }
                w.WriteLine("  ]");
                w.WriteLine("}");
            }
        }

        /// <summary>
        /// Compares the reflected ids with the <c>member name</c> ids of the IntelliSense XML files next to the
        /// assemblies. Only the name attribute is read; documentation text is ignored.
        /// </summary>
        private static void XmlSelfCheck(string apiDir, HashSet<string> ours)
        {
            var xmlIds = new HashSet<string>(StringComparer.Ordinal);
            foreach (var xml in Directory.GetFiles(apiDir, "Siemens.Engineering*.xml").OrderBy(x => x, StringComparer.Ordinal))
            {
                using (var r = XmlReader.Create(xml, new XmlReaderSettings { DtdProcessing = DtdProcessing.Prohibit, XmlResolver = null }))
                {
                    while (r.Read())
                        if (r.NodeType == XmlNodeType.Element && r.Name == "member")
                        {
                            var n = r.GetAttribute("name");
                            if (!string.IsNullOrEmpty(n)) xmlIds.Add(n);
                        }
                }
            }
            if (xmlIds.Count == 0)
            {
                Console.WriteLine("xml self-check: no XML doc files found");
                return;
            }
            // Explicit interface implementations (name contains '#' other than #ctor/#cctor) are private methods;
            // they are reachable through the interface member, which is inventoried on the interface.
            bool IsExplicitImpl(string id) => id.StartsWith("M:", StringComparison.Ordinal) || id.StartsWith("P:", StringComparison.Ordinal) || id.StartsWith("E:", StringComparison.Ordinal)
                ? NameOf(id).Replace("#ctor", "").Replace("#cctor", "").Contains("#")
                : false;

            var inXml = xmlIds.Count(ours.Contains);
            var publicXml = xmlIds.Where(id => !IsExplicitImpl(id)).ToList();
            var inPublicXml = publicXml.Count(ours.Contains);
            var oursInXml = ours.Count(xmlIds.Contains);
            Console.WriteLine($"xml self-check: xml ids {xmlIds.Count}, explicit-interface-impl ids {xmlIds.Count - publicXml.Count}");
            Console.WriteLine($"  xml ids found in inventory (all):              {inXml}/{xmlIds.Count} = {Pct(inXml, xmlIds.Count)}");
            Console.WriteLine($"  xml ids found in inventory (w/o explicit impl): {inPublicXml}/{publicXml.Count} = {Pct(inPublicXml, publicXml.Count)}");
            Console.WriteLine($"  inventory ids documented in xml:              {oursInXml}/{ours.Count} = {Pct(oursInXml, ours.Count)}");
            var missing = publicXml.Where(id => !ours.Contains(id)).ToList();
            bool OnHiddenType(string id)
            {
                var body = id.Substring(2);
                var paren = body.IndexOf('(');
                if (paren >= 0) body = body.Substring(0, paren);
                if (id.StartsWith("T:", StringComparison.Ordinal)) return HiddenTypes.Contains(body);
                var dot = body.LastIndexOf('.');
                return dot > 0 && HiddenTypes.Contains(body.Substring(0, dot));
            }
            var onHidden = missing.Where(OnHiddenType).ToList();
            var hiddenMember = missing.Where(id => !OnHiddenType(id) && HiddenMembers.Contains(id)).ToList();
            var unexplained = missing.Except(onHidden).Except(hiddenMember).OrderBy(x => x, StringComparer.Ordinal).ToList();
            var publicApi = publicXml.Count - onHidden.Count - hiddenMember.Count;
            Console.WriteLine($"  missing (w/o explicit impl): {missing.Count} = non-public types and their members {onHidden.Count}"
                              + $" + non-public members of public types {hiddenMember.Count} + unexplained {unexplained.Count}");
            Console.WriteLine($"  xml ids of public API found in inventory:      {inPublicXml}/{publicApi} = {Pct(inPublicXml, publicApi)}");
            Console.WriteLine("  unexplained xml ids missing from inventory (max 25):");
            foreach (var id in unexplained.Take(25))
                Console.WriteLine("    " + id);
            Console.WriteLine("  sample inventory ids not in xml:");
            foreach (var id in ours.Where(id => !xmlIds.Contains(id)).OrderBy(x => x, StringComparer.Ordinal).Take(25))
                Console.WriteLine("    " + id);
        }

        private static string NameOf(string id)
        {
            var paren = id.IndexOf('(');
            var head = paren >= 0 ? id.Substring(0, paren) : id;
            var dot = head.LastIndexOf('.');
            return dot >= 0 ? head.Substring(dot + 1) : head;
        }

        private static string Pct(int a, int b) =>
            b == 0 ? "n/a" : (100.0 * a / b).ToString("0.00", System.Globalization.CultureInfo.InvariantCulture) + " %";
    }
}
