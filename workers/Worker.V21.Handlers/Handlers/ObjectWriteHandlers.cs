using System;
using System.Collections;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Text.RegularExpressions;
using Newtonsoft.Json.Linq;
using Siemens.Engineering;
using Tia.Worker.Common;
using Tia.Worker.Handlers.Compat;
using Tia.Worker.Inspect;
using ParameterInfo = Tia.Worker.Common.ParameterInfo;

namespace Tia.Worker.Handlers
{
    /// <summary>
    /// M6 generic object writes (docs/worker-protocol.md section 6.4):
    /// <list type="bullet">
    /// <item><c>object.set_attributes</c>: <c>IEngineeringObject.SetAttribute(name, value)</c> per attribute (name order),
    /// value converted to the attribute's supported type (<c>GetAttributeInfos().SupportedTypes</c>), then read back.
    /// Attributes whose name contains "password" are refused (passwords are never accepted, stored or echoed).</item>
    /// <item><c>object.invoke</c>: a public instance method of the object's public Siemens.Engineering type (or of a
    /// service / composition of it), resolved by .NET reflection on name, argument count, optional signature and
    /// argument convertibility - never the dynamic <c>IEngineeringObject.Invoke</c>, so every call has a member id
    /// (C# XML-doc id, the key of the coverage ledger and policy/method-classes.toml) that the MCP server classifies
    /// before the call. <c>dry_run</c> resolves and converts only.</item>
    /// </list>
    /// </summary>
    internal static class ObjectWriteHandlers
    {
        public static void Register(Guard g, SessionState session)
        {
            g.Register<SetAttributesParams, SetAttributesResult>("object.set_attributes", "object.set_attributes",
                (p, ctx) => SetAttributes(ProjectHandlers.Model(session, ctx), p));
            g.Register<InvokeParams, InvokeResult>("object.invoke", "object.invoke",
                (p, ctx) => Invoke(session, ProjectHandlers.Model(session, ctx), p));
        }

        // --------------------------------------------------------------------------------------------
        // object.set_attributes

        private static SetAttributesResult SetAttributes(ProjectModel m, SetAttributesParams p)
        {
            if (p.Values == null || p.Values.Count == 0)
                throw WorkerException.Validation("values is empty");
            var node = m.Resolve(p.Path);
            if (p.Service != null)
                node = ObjectHandlers.ServiceNode(node, p.Service, p.Path);
            var obj = node.Obj ?? throw WorkerException.Validation("`" + p.Path + "` is a virtual folder without attributes");
            var infos = obj.GetAttributeInfos().ToDictionary(i => i.Name, StringComparer.Ordinal);
            var converted = new List<(string Name, object Value)>();
            foreach (var kv in p.Values)
            {
                if (kv.Key.IndexOf("password", StringComparison.OrdinalIgnoreCase) >= 0)
                    throw WorkerException.Validation("attribute `" + kv.Key + "` holds a password: passwords are never accepted through tia_object",
                        "set protection and passwords in TIA Portal itself");
                if (!infos.TryGetValue(kv.Key, out var info))
                    throw new WorkerException(TiaCodes.NotFound, "attribute `" + kv.Key + "` not found on `" + p.Path + "`",
                        "list attributes with tia_object describe", new JObject { ["path"] = p.Path.ToString(), ["attribute"] = kv.Key });
                if (info.AccessMode != EngineeringAttributeAccessMode.ReadWrite && info.AccessMode != EngineeringAttributeAccessMode.Write)
                    throw new WorkerException(TiaCodes.UnsupportedByApi, "attribute `" + kv.Key + "` of `" + p.Path + "` is read-only",
                        details: new JObject { ["path"] = p.Path.ToString(), ["attribute"] = kv.Key, ["access"] = info.AccessMode.ToString() });
                var types = (info.SupportedTypes ?? Enumerable.Empty<Type>()).ToList();
                if (types.Count == 0)
                    types.Add(typeof(object));
                object value = null;
                string error = null;
                var ok = false;
                foreach (var t in types)
                {
                    if (ArgConverter.TryConvert(m, kv.Value, t, null, out value, out error))
                    {
                        ok = true;
                        break;
                    }
                }
                if (!ok)
                    throw WorkerException.Validation("value for `" + kv.Key + "` cannot be converted to " +
                                                     string.Join("|", types.Select(ObjectHandlers.TypeName)) + ": " + error,
                        null, new JObject { ["attribute"] = kv.Key });
                converted.Add((kv.Key, value));
            }
            var result = new SetAttributesResult { Changed = true };
            if (!p.DryRun)
                foreach (var (name, value) in converted)
                {
                    try
                    {
                        obj.SetAttribute(name, value);
                    }
                    catch (EngineeringException ee)
                    {
                        // Keep the TIA messages (the outer message is only "Error when calling method set_X").
                        var lines = WriteSupport.ExceptionLines(ee);
                        throw new WorkerException(TiaCodes.OpennessException,
                            "setting `" + name + "` of `" + p.Path + "` failed: " + string.Join(" | ", lines.Take(5)),
                            null, new JObject { ["attribute"] = name, ["messages"] = new JArray(lines.Take(50)), ["exception_type"] = ee.GetType().FullName },
                            inner: ee);
                    }
                }
            foreach (var (name, _) in converted)
            {
                try
                {
                    result.Values[name] = ObjectHandlers.Marshal(obj.GetAttribute(name), 0);
                }
                catch (Exception e) when (SessionState.IsOpenness(e))
                {
                    result.Values[name] = JValue.CreateNull();
                }
            }
            return result;
        }

        // --------------------------------------------------------------------------------------------
        // object.invoke

        /// <summary>Method names that are never invoked generically (dynamic invoke, reflection accessors, UI, scope).</summary>
        private static readonly HashSet<string> Blocked = new HashSet<string>(StringComparer.Ordinal)
        {
            "Invoke", "GetInvocationInfos", "GetType", "GetHashCode", "Equals", "ToString", "Dispose",
            "ShowInEditor", "ShowHwEditor", "ExclusiveAccess", "StartTransaction", "GetEnumerator",
        };

        private static InvokeResult Invoke(SessionState session, ProjectModel m, InvokeParams p)
        {
            if (string.IsNullOrEmpty(p.Method))
                throw WorkerException.Validation("method is empty");
            if (Blocked.Contains(p.Method))
                throw new WorkerException(TiaCodes.UnsupportedByApi, "`" + p.Method + "` is not invoked through the generic layer",
                    p.Method == "ShowInEditor" || p.Method == "ShowHwEditor"
                        ? "use tia_session(action=show_in_editor): it checks that the session has a user interface and opens the nearest showable object"
                        : "use the typed tools (tia_session for project scope); dynamic Invoke and scope calls are excluded",
                    new JObject { ["method"] = p.Method });
            if (p.Service != null && p.Composition != null)
                throw WorkerException.Validation("service and composition are exclusive");
            var node = m.Resolve(p.Path);
            object target = node.Obj ?? throw WorkerException.Validation("`" + p.Path + "` is a virtual folder; invoke on a real object");
            if (p.Service != null)
                target = ObjectHandlers.ServiceNode(node, p.Service, p.Path).Obj;
            else if (p.Composition != null)
                target = CompositionOf(node.Obj, p.Composition, p.Path);

            var args = p.Args ?? new List<JToken>();
            var runtime = target.GetType();
            var candidates = runtime.GetMethods(BindingFlags.Public | BindingFlags.Instance)
                .Where(mi => mi.Name == p.Method && !mi.IsSpecialName)
                .Select(mi => PublicDeclaration(mi, runtime))
                .Where(mi => mi != null && IsSiemens(mi.DeclaringType))
                .GroupBy(mi => XmlDocId.ForMethod(mi), StringComparer.Ordinal)
                .Select(g => g.First())
                .ToList();
            if (candidates.Count == 0 && args.Count == 0)
            {
                // A public property of the Siemens type (navigation properties, composition Count / IsReadOnly, ...):
                // read through the same path; its member id is the P: id (class R in the MCP server). Properties of an
                // internal runtime class are mapped to the same property of a public base type or interface.
                var prop = PublicProperties(runtime)
                    .Where(x => x.Name == p.Method && x.CanRead && x.GetIndexParameters().Length == 0 && IsSiemens(x.DeclaringType))
                    .OrderByDescending(x => Depth(x.DeclaringType))
                    .FirstOrDefault();
                if (prop != null)
                {
                    var pid = XmlDocId.ForProperty(prop);
                    if (p.ExpectMember != null && !string.Equals(p.ExpectMember, pid, StringComparison.Ordinal))
                        throw WorkerException.Validation("the call resolves to `" + pid + "`, not the expected `" + p.ExpectMember + "`",
                            null, new JObject { ["member_id"] = pid, ["expect_member"] = p.ExpectMember });
                    var pr = new InvokeResult { MemberId = pid, Method = prop.Name, ReturnType = ObjectHandlers.TypeName(prop.PropertyType) };
                    if (p.DryRun)
                        return pr;
                    object pv;
                    try
                    {
                        pv = prop.GetValue(target);
                    }
                    catch (TargetInvocationException e) when (e.InnerException != null)
                    {
                        System.Runtime.ExceptionServices.ExceptionDispatchInfo.Capture(e.InnerException).Throw();
                        throw;
                    }
                    pr.Invoked = true;
                    pr.Result = MarshalResult(m, pv);
                    return pr;
                }
            }
            if (candidates.Count == 0)
                throw new WorkerException(TiaCodes.NotFound, "`" + p.Path + "` has no method `" + p.Method + "`" + Where(p),
                    "list methods with tia_object describe", new JObject { ["path"] = p.Path.ToString(), ["method"] = p.Method });
            var generic = candidates.Where(mi => mi.IsGenericMethodDefinition).ToList();
            candidates = candidates.Where(mi => !mi.IsGenericMethodDefinition && mi.GetParameters().Length == args.Count).ToList();
            if (p.Signature != null)
                candidates = candidates.Where(mi => mi.GetParameters().Select(x => ObjectHandlers.TypeName(x.ParameterType))
                    .SequenceEqual(p.Signature, StringComparer.Ordinal)).ToList();
            if (candidates.Count == 0)
                throw WorkerException.Validation("no overload of `" + p.Method + "` takes " + args.Count + " argument(s)" +
                                                 (p.Signature != null ? " with signature (" + string.Join(", ", p.Signature) + ")" : "") +
                                                 (generic.Count > 0 ? "; generic overloads are reached through the service scope" : ""),
                    "see the parameters in tia_object describe", new JObject { ["method"] = p.Method });

            var exports = new List<string>();
            var matches = new List<(System.Reflection.MethodInfo Method, object[] Args)>();
            var errors = new List<string>();
            foreach (var mi in candidates)
            {
                var ps = mi.GetParameters();
                var values = new object[ps.Length];
                var ok = true;
                for (var i = 0; i < ps.Length && ok; i++)
                {
                    if (!ArgConverter.TryConvert(m, args[i], ps[i].ParameterType, session, out values[i], out var err))
                    {
                        ok = false;
                        errors.Add(Signature(mi) + ": argument " + (i + 1) + " (" + ps[i].Name + "): " + err);
                    }
                }
                if (ok)
                    matches.Add((mi, values));
            }
            if (matches.Count == 0)
                throw WorkerException.Validation("the arguments fit no overload of `" + p.Method + "`: " + string.Join("; ", errors.Take(5)),
                    "convert the arguments as documented (enums as names, objects as {\"$path\": ...}, files as {\"$file\"|\"$export\": ...})",
                    new JObject { ["method"] = p.Method, ["errors"] = new JArray(errors.Take(10)) });
            if (matches.Count > 1)
                throw WorkerException.Validation("`" + p.Method + "` is ambiguous for these arguments: " + string.Join(", ", matches.Select(x => Signature(x.Method))),
                    "pass signature with the parameter type names of one overload",
                    new JObject { ["candidates"] = new JArray(matches.Select(x => XmlDocId.ForMethod(x.Method))) });

            var (method, converted) = matches[0];
            var memberId = XmlDocId.ForMethod(method);
            if (p.ExpectMember != null && !string.Equals(p.ExpectMember, memberId, StringComparison.Ordinal))
                throw WorkerException.Validation("the call resolves to `" + memberId + "`, not the expected `" + p.ExpectMember + "`",
                    null, new JObject { ["member_id"] = memberId, ["expect_member"] = p.ExpectMember });
            var result = new InvokeResult
            {
                MemberId = memberId,
                Method = method.Name,
                Parameters = method.GetParameters().Select(x => new ParameterInfo { Name = x.Name, Type = ObjectHandlers.TypeName(x.ParameterType) }).ToList(),
                ReturnType = ObjectHandlers.TypeName(method.ReturnType),
            };
            if (p.DryRun)
                return result;

            // Output files: create the export folder, never overwrite (Openness refuses to).
            for (var i = 0; i < converted.Length; i++)
            {
                if (args[i] is JObject o && o["$export"] != null && converted[i] is FileSystemInfo fsi)
                {
                    if (fsi is FileInfo fi)
                    {
                        Directory.CreateDirectory(fi.DirectoryName);
                        BlockHandlers.DeleteIfExists(fi.FullName);
                    }
                    else if (fsi is DirectoryInfo di)
                    {
                        if (di.Exists)
                            di.Delete(true);
                        di.Create();
                    }
                    exports.Add(fsi.FullName);
                }
            }
            object ret;
            try
            {
                ret = method.Invoke(target, converted);
            }
            catch (TargetInvocationException e) when (e.InnerException is EngineeringException ee)
            {
                // Keep the TIA messages (the outer message is only "Error when calling method ...").
                var lines = WriteSupport.ExceptionLines(ee);
                throw new WorkerException(TiaCodes.OpennessException,
                    "calling " + memberId + " failed: " + string.Join(" | ", lines.Take(5)),
                    details: new JObject { ["member_id"] = memberId, ["messages"] = new JArray(lines.Take(50)), ["exception_type"] = ee.GetType().FullName },
                    inner: ee);
            }
            catch (TargetInvocationException e) when (e.InnerException != null)
            {
                System.Runtime.ExceptionServices.ExceptionDispatchInfo.Capture(e.InnerException).Throw();
                throw;
            }
            result.Invoked = true;
            result.Result = MarshalResult(m, ret);
            if (exports.Count > 0)
            {
                result.Exports = new List<ExportRef>();
                foreach (var f in exports)
                {
                    if (File.Exists(f))
                        result.Exports.Add(BlockHandlers.MakeRef(session, f, MediaType(f)));
                    else if (Directory.Exists(f))
                        foreach (var file in Directory.GetFiles(f, "*", SearchOption.AllDirectories).OrderBy(x => x, CodePointComparer.Instance).Take(50))
                            result.Exports.Add(BlockHandlers.MakeRef(session, file, MediaType(file)));
                }
            }
            return result;
        }

        private static string Where(InvokeParams p) =>
            p.Service != null ? " (service " + p.Service + ")" : p.Composition != null ? " (composition " + p.Composition + ")" : "";

        private static bool IsPublicType(Type t) => t != null && (t.IsPublic || t.IsNestedPublic);

        /// <summary>Public instance properties declared on public base types and public interfaces of <paramref name="runtime"/>.</summary>
        private static IEnumerable<PropertyInfo> PublicProperties(Type runtime)
        {
            for (var t = runtime; t != null; t = t.BaseType)
                if (IsPublicType(t))
                    foreach (var pi in t.GetProperties(BindingFlags.Public | BindingFlags.Instance | BindingFlags.DeclaredOnly))
                        yield return pi;
            foreach (var i in runtime.GetInterfaces().Where(IsPublicType).OrderBy(x => x.FullName, StringComparer.Ordinal))
                foreach (var pi in i.GetProperties())
                    yield return pi;
        }

        /// <summary>
        /// The declaration of <paramref name="mi"/> on a public type: runtime Openness objects are often internal
        /// <c>*Impl</c> classes, whose own methods carry no ledger id. Order: the method itself (public declaring type),
        /// its base definition, the same signature on a public base class, then on a public interface; null if none.
        /// </summary>
        private static System.Reflection.MethodInfo PublicDeclaration(System.Reflection.MethodInfo mi, Type runtime)
        {
            if (IsPublicType(mi.DeclaringType))
                return mi;
            var b = mi.GetBaseDefinition();
            if (b != null && IsPublicType(b.DeclaringType))
                return b;
            var types = mi.GetParameters().Select(x => x.ParameterType).ToArray();
            for (var t = runtime; t != null; t = t.BaseType)
            {
                if (!IsPublicType(t))
                    continue;
                var m = t.GetMethod(mi.Name, BindingFlags.Public | BindingFlags.Instance | BindingFlags.DeclaredOnly, null, types, null);
                if (m != null)
                    return m;
            }
            foreach (var i in runtime.GetInterfaces().Where(IsPublicType).OrderBy(x => x.FullName, StringComparer.Ordinal))
            {
                var m = i.GetMethod(mi.Name, types);
                if (m != null)
                    return m;
            }
            return null;
        }

        private static int Depth(Type t)
        {
            var d = 0;
            for (var c = t; c != null; c = c.BaseType)
                d++;
            return d;
        }

        private static bool IsSiemens(Type t) =>
            t?.Namespace != null && (t.Namespace == "Siemens.Engineering" || t.Namespace.StartsWith("Siemens.Engineering.", StringComparison.Ordinal));

        private static string Signature(System.Reflection.MethodInfo mi) =>
            mi.Name + "(" + string.Join(", ", mi.GetParameters().Select(x => ObjectHandlers.TypeName(x.ParameterType))) + ")";

        private static string MediaType(string file)
        {
            switch (Path.GetExtension(file).ToLowerInvariant())
            {
                case ".xml": case ".aml": return "application/xml";
                case ".scl": case ".db": case ".udt": case ".awl": return "text/x-scl";
                case ".zip": case ".zap21": return "application/zip";
                case ".json": return "application/json";
                default: return "application/octet-stream";
            }
        }

        /// <summary>The composition <paramref name="name"/> of an object (<c>GetComposition</c>, else a public property).</summary>
        internal static object CompositionOf(IEngineeringObject obj, string name, ObjectPath path)
        {
            if (obj.GetCompositionInfos().Any(c => c.Name == name))
                return obj.GetComposition(name);
            var prop = obj.GetType().GetProperty(name, BindingFlags.Public | BindingFlags.Instance);
            if (prop != null && prop.GetIndexParameters().Length == 0 && IsSiemens(prop.PropertyType))
                return prop.GetValue(obj);
            throw new WorkerException(TiaCodes.NotFound, "`" + path + "` has no composition `" + name + "`",
                "list compositions with tia_object describe (children)", new JObject { ["path"] = path.ToString(), ["composition"] = name });
        }

        private static JToken MarshalResult(ProjectModel m, object ret)
        {
            if (ret is IEngineeringObject eo)
            {
                var o = new JObject { ["type"] = eo.GetType().Name, ["name"] = ProjectModel.TryName(eo) };
                var path = m.PathOf(eo);
                if (path != null)
                    o["path"] = path.ToString();
                else
                    AddScalars(o, eo);
                return o;
            }
            if (ret is IEnumerable en && !(ret is string))
            {
                var arr = new JArray();
                foreach (var item in en)
                {
                    if (arr.Count >= 1000)
                        break;
                    arr.Add(MarshalResult(m, item));
                }
                return arr;
            }
            return ObjectHandlers.Marshal(ret, 1);
        }

        /// <summary>
        /// Result objects without a project path (e.g. <c>DocumentExportResult</c>, transfer results): up to 20 public
        /// scalar properties (string, primitive, enum, Version, DateTime) so that a state or a message count is visible;
        /// a property that throws is skipped.
        /// </summary>
        private static void AddScalars(JObject o, object eo)
        {
            var n = 0;
            foreach (var pi in PublicProperties(eo.GetType()).OrderBy(x => x.Name, StringComparer.Ordinal))
            {
                if (n >= 20)
                    break;
                var t = pi.PropertyType;
                if (pi.GetIndexParameters().Length > 0 || o[pi.Name] != null || o[pi.Name.ToLowerInvariant()] != null)
                    continue;
                if (!(t == typeof(string) || t.IsPrimitive || t.IsEnum || t == typeof(Version) || t == typeof(DateTime)))
                    continue;
                try
                {
                    o[pi.Name] = ObjectHandlers.Marshal(pi.GetValue(eo, null), 0);
                    n++;
                }
                catch (Exception e) when (e is TargetInvocationException || SessionState.IsOpenness(e)) { }
            }
        }
    }

    /// <summary>
    /// JSON -> .NET argument conversion for the generic layer (section 6.4): scalars, enums (stable string or member
    /// name, flags as "A, B"), engineering objects as <c>{"$path": ...}</c>, input files as <c>{"$file": abs}</c>,
    /// output files as <c>{"$export": name}</c> (session export folder), Version / Guid / TimeSpan / DateTime /
    /// CultureInfo from strings, lists and arrays of convertible elements. <c>SecureString</c> is always refused.
    /// </summary>
    internal static class ArgConverter
    {
        private static readonly Regex ExportName = new Regex(@"^[A-Za-z0-9_][A-Za-z0-9_.\-]{0,119}$", RegexOptions.CultureInvariant);

        public static bool TryConvert(ProjectModel m, JToken v, Type t, SessionState session, out object value, out string error)
        {
            value = null;
            error = null;
            try
            {
                return Convert(m, v, t, session, out value, out error);
            }
            catch (WorkerException)
            {
                throw;
            }
            catch (Exception e) when (e is FormatException || e is OverflowException || e is ArgumentException || e is InvalidCastException ||
                                      e is Newtonsoft.Json.JsonException)
            {
                error = e.Message;
                return false;
            }
        }

        private static bool Fail(string msg, out object value, out string error)
        {
            value = null;
            error = msg;
            return false;
        }

        private static bool Convert(ProjectModel m, JToken v, Type t, SessionState session, out object value, out string error)
        {
            value = null;
            error = null;
            if (t.IsByRef)
                return Fail("by-ref parameters are not supported", out value, out error);
            if (t.FullName == "System.Security.SecureString")
                return Fail("credentials (SecureString) are never accepted through tia_object", out value, out error);
            var nullable = Nullable.GetUnderlyingType(t);
            if (v == null || v.Type == JTokenType.Null)
            {
                if (t.IsValueType && nullable == null)
                    return Fail("null for a value type " + ObjectHandlers.TypeName(t), out value, out error);
                return true;
            }
            if (nullable != null)
                t = nullable;

            if (v is JObject o)
            {
                if (o["$path"] != null && o.Count == 1)
                {
                    var path = ObjectPath.Parse((string)o["$path"]);
                    var node = m.Resolve(path);
                    if (node.Obj == null || !t.IsInstanceOfType(node.Obj))
                        return Fail("`" + path + "` is a " + node.ProtocolKind + ", not a " + ObjectHandlers.TypeName(t), out value, out error);
                    value = node.Obj;
                    return true;
                }
                if (o["$file"] != null && o.Count == 1)
                {
                    var f = (string)o["$file"];
                    if (!SessionHandlers.IsAbsolute(f))
                        return Fail("$file must be an absolute path", out value, out error);
                    if (t == typeof(FileInfo)) { value = new FileInfo(f); return true; }
                    if (t == typeof(DirectoryInfo)) { value = new DirectoryInfo(f); return true; }
                    if (t == typeof(string)) { value = f; return true; }
                    return Fail("$file needs a FileInfo / DirectoryInfo parameter", out value, out error);
                }
                if (o["$export_ref"] != null && o.Count == 1)
                {
                    // An export of this session as input: the file itself, or its folder for a DirectoryInfo
                    // parameter (e.g. SIMATIC SD documents written by ExportAsDocuments).
                    var id = (string)o["$export_ref"];
                    if (session == null)
                        return Fail("$export_ref is only allowed for invoke arguments", out value, out error);
                    var file = id == null ? null : session.ExportPath(id);
                    if (file == null)
                        return Fail("export `" + id + "` is unknown in this session", out value, out error);
                    if (t == typeof(FileInfo)) { value = new FileInfo(file); return true; }
                    if (t == typeof(DirectoryInfo)) { value = new DirectoryInfo(Path.GetDirectoryName(file)); return true; }
                    if (t == typeof(string)) { value = file; return true; }
                    return Fail("$export_ref needs a FileInfo / DirectoryInfo / String parameter", out value, out error);
                }
                if (o["$export"] != null && o.Count == 1)
                {
                    var name = (string)o["$export"];
                    if (name == null || !ExportName.IsMatch(name) || name.Contains(".."))
                        return Fail("$export must be a plain file name", out value, out error);
                    if (session == null)
                        return Fail("$export is only allowed for invoke arguments", out value, out error);
                    var dir = Path.Combine(session.RequireExportDir(), "invoke");
                    var stem = BlockHandlers.UniqueExportStem(session, Path.GetFileNameWithoutExtension(name));
                    var full = Path.Combine(dir, stem + Path.GetExtension(name));
                    if (t == typeof(FileInfo)) { value = new FileInfo(full); return true; }
                    if (t == typeof(DirectoryInfo)) { value = new DirectoryInfo(Path.Combine(dir, stem)); return true; }
                    return Fail("$export needs a FileInfo / DirectoryInfo parameter", out value, out error);
                }
                return Fail("objects are only accepted as {\"$path\"}, {\"$file\"}, {\"$export\"} or {\"$export_ref\"}", out value, out error);
            }

            if (t == typeof(object))
            {
                value = ((JValue)v).Value;
                if (value is long l && l >= int.MinValue && l <= int.MaxValue)
                    value = (int)l;
                return true;
            }
            if (t == typeof(string))
            {
                if (v.Type != JTokenType.String)
                    return Fail("expected a string", out value, out error);
                value = (string)v;
                return true;
            }
            if (t == typeof(bool))
            {
                if (v.Type != JTokenType.Boolean)
                    return Fail("expected a boolean", out value, out error);
                value = (bool)v;
                return true;
            }
            if (t.IsEnum)
            {
                if (v.Type != JTokenType.String)
                    return Fail("expected an enum name of " + t.Name, out value, out error);
                var s = (string)v;
                if (CompatLayer.Current.Enums.TryFromStable(t, s, out var e))
                {
                    value = e;
                    return true;
                }
                var names = s.Split(',').Select(x => x.Trim()).ToList();
                if (names.Any(n => !Enum.GetNames(t).Contains(n, StringComparer.Ordinal)))
                    return Fail("`" + s + "` is not a member of " + t.Name + " (" + string.Join(", ", Enum.GetNames(t).Take(20)) + ")", out value, out error);
                value = Enum.Parse(t, s, false);
                return true;
            }
            if (t.IsPrimitive || t == typeof(decimal))
            {
                if (v.Type != JTokenType.Integer && v.Type != JTokenType.Float)
                    return Fail("expected a number", out value, out error);
                value = v.ToObject(t);
                return true;
            }
            if (v.Type == JTokenType.String)
            {
                var s = (string)v;
                if (t == typeof(Version)) { value = Version.Parse(s); return true; }
                if (t == typeof(Guid)) { value = Guid.Parse(s); return true; }
                if (t == typeof(TimeSpan)) { value = TimeSpan.Parse(s, CultureInfo.InvariantCulture); return true; }
                if (t == typeof(DateTime)) { value = DateTime.Parse(s, CultureInfo.InvariantCulture, DateTimeStyles.AdjustToUniversal | DateTimeStyles.AssumeUniversal); return true; }
                if (t == typeof(CultureInfo)) { value = CultureInfo.GetCultureInfo(s); return true; }
                if (t == typeof(FileInfo) || t == typeof(DirectoryInfo))
                    return Fail("files are passed as {\"$file\": <absolute path>} or {\"$export\": <name>}", out value, out error);
            }
            if (v is JArray arr)
            {
                Type elem = null;
                if (t.IsArray)
                    elem = t.GetElementType();
                else if (t.IsGenericType)
                {
                    var def = t.GetGenericTypeDefinition();
                    if (def == typeof(IEnumerable<>) || def == typeof(IList<>) || def == typeof(List<>) || def == typeof(ICollection<>) ||
                        def == typeof(IReadOnlyList<>) || def == typeof(IReadOnlyCollection<>))
                        elem = t.GetGenericArguments()[0];
                }
                if (elem == null)
                    return Fail("an array cannot be converted to " + ObjectHandlers.TypeName(t), out value, out error);
                var list = (IList)Activator.CreateInstance(typeof(List<>).MakeGenericType(elem));
                for (var i = 0; i < arr.Count; i++)
                {
                    if (!Convert(m, arr[i], elem, session, out var item, out var err))
                        return Fail("element " + i + ": " + err, out value, out error);
                    list.Add(item);
                }
                if (t.IsArray)
                {
                    var a = Array.CreateInstance(elem, list.Count);
                    list.CopyTo(a, 0);
                    value = a;
                }
                else
                    value = list;
                return true;
            }
            return Fail("cannot convert " + v.Type + " to " + ObjectHandlers.TypeName(t), out value, out error);
        }
    }
}
