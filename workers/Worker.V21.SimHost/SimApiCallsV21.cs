#if PLCSIM_ADV_API
using System;
using System.Collections.Generic;
using System.Globalization;
using Newtonsoft.Json.Linq;
using Siemens.Simatic.Simulation.Runtime;
using Tia.Worker.Common;
using Tia.Worker.Handlers;

// PLCSIM Advanced V8.0 runtime API calls (docs/worker-protocol.md section 6.3), in the helper process only. Members
// checked by reflection on the installed Siemens.Simatic.Simulation.Runtime.Api.x64 8.0.0.0 (2026-12-08):
// SimulationRuntimeManager.IsRuntimeManagerAvailable/Version/NetworkMode{get;set}/RegisteredInstanceInfo/
// RegisterInstance([ECPUType,] name)/CreateInterface(name)/Shutdown(); IInstance.Name/ID/CPUType/OperatingState/
// CommunicationInterface/ControllerIP/PowerOn(uint)/PowerOff(uint)/UnregisterInstance()/UpdateTagList()/Read/Write/
// SetIPSuite(uint, SIPSuite4, bool); SIPSuite4(string, string, string); ENetworkMode TCPIPMultipleAdapter=0,
// TCPIPSingleAdapter=1, Softbus=2; ECommunicationInterface None/Softbus/TCPIP; SDataValue;
// SimulationRuntimeException.RuntimeErrorCode; IInstance.StoragePath/CleanupStoragePath()/MemoryReset() (sim.start fresh).
namespace Tia.Worker.SimHost
{
    /// <summary>Every call that touches PLCSIM Advanced API types (JIT-compiled only when the API is installed).</summary>
    internal static class SimApiCalls
    {
        private const uint PowerOffTimeoutMs = 60000;

        /// <summary>Interface IE1 of the instance (EPLCInterface.IE1 = 0) [VERIFY: SetIPSuite takes the same id].</summary>
        private const uint Ie1 = 0;

        private const string DefaultSubnetMask = "255.255.255.0";

        public static SimStatusResult Status(SimState st)
        {
            if (!SimulationRuntimeManager.IsRuntimeManagerAvailable)
                return new SimStatusResult { Available = false, Reason = "the PLCSIM Advanced runtime manager is not available" };
            var v = SimulationRuntimeManager.Version;
            var r = new SimStatusResult
            {
                Available = true,
                ApiVersion = (v >> 16).ToString(CultureInfo.InvariantCulture) + "." + ((v >> 8) & 0xFF).ToString(CultureInfo.InvariantCulture),
                NetworkMode = StableName.Snake(SimulationRuntimeManager.NetworkMode.ToString()),
                NetworkModeToRestore = st.OriginalNetworkMode.HasValue ? StableName.Snake(((ENetworkMode)st.OriginalNetworkMode.Value).ToString()) : null,
            };
            foreach (var info in SimulationRuntimeManager.RegisteredInstanceInfo)
            {
                var inst = TryInterface(info.Name);
                r.Instances.Add(inst != null ? Info(inst, st.Owned) : new SimInstanceInfo { Name = info.Name, Id = info.ID, Owned = st.Owned.Contains(info.Name) });
            }
            r.Instances.Sort((a, b) => string.CompareOrdinal(a.Name, b.Name));
            return r;
        }

        private static IInstance TryInterface(string name)
        {
            foreach (var info in SimulationRuntimeManager.RegisteredInstanceInfo)
            {
                if (!string.Equals(info.Name, name, StringComparison.OrdinalIgnoreCase))
                    continue;
                try
                {
                    return SimulationRuntimeManager.CreateInterface(info.Name);
                }
                catch (SimulationRuntimeException e) when (e.RuntimeErrorCode == ERuntimeErrorCode.DoesNotExist)
                {
                    return null;
                }
            }
            return null;
        }

        private static IInstance RequireInstance(string name) =>
            TryInterface(name) ?? throw new WorkerException(TiaCodes.NotFound, "PLCSIM instance `" + name + "` is not registered",
                "start it with sim.start (tia_plcsim action=start)", new JObject { ["instance"] = name });

        private static SimInstanceInfo Info(IInstance i, HashSet<string> owned)
        {
            var info = new SimInstanceInfo { Name = i.Name, Id = i.ID, Owned = owned.Contains(i.Name) };
            try { info.CpuType = i.CPUType.ToString(); } catch (SimulationRuntimeException) { }
            try { info.OperatingState = StableName.Snake(i.OperatingState.ToString()); } catch (SimulationRuntimeException) { }
            try { info.CommunicationInterface = Interface(i.CommunicationInterface); } catch (SimulationRuntimeException) { }
            try
            {
                var ips = i.ControllerIP;
                if (ips != null)
                    info.Ip.AddRange(ips);
            }
            catch (SimulationRuntimeException) { }
            return info;
        }

        /// <summary>Stable strings of ECommunicationInterface: softbus, tcpip, none (protocol contract, not Snake of TCPIP).</summary>
        private static string Interface(ECommunicationInterface ci)
        {
            switch (ci)
            {
                case ECommunicationInterface.Softbus: return SimParams.Softbus;
                case ECommunicationInterface.TCPIP: return SimParams.Tcpip;
                default: return "none";
            }
        }

        private static WorkerException Map(SimulationRuntimeException e, string what) =>
            new WorkerException(TiaCodes.OpennessException,
                "PLCSIM Advanced " + what + " failed: " + e.RuntimeErrorCode + " (" + (int)e.RuntimeErrorCode + ")",
                details: new JObject { ["runtime_error"] = e.RuntimeErrorCode.ToString(), ["runtime_error_code"] = (int)e.RuntimeErrorCode });

        // --------------------------------------------------------------------------------------------
        // Network mode (global PLCSIM Advanced setting: switched only on request, restored afterwards)

        private static bool Fits(ENetworkMode mode, bool tcpip) =>
            tcpip ? mode == ENetworkMode.TCPIPSingleAdapter || mode == ENetworkMode.TCPIPMultipleAdapter : mode == ENetworkMode.Softbus;

        /// <summary>
        /// Before registering a new instance with an explicit communication_interface: switches the global network mode
        /// if it does not fit (softbus -> Softbus, tcpip -> TCPIPSingleAdapter = local TCP/IP through the PLCSIM Virtual
        /// Ethernet Adapter; bindings to real PC adapters are never touched) and remembers the original mode.
        /// </summary>
        private static void EnsureNetworkMode(SimStartParams p, SimState st, WorkerLog log)
        {
            var current = SimulationRuntimeManager.NetworkMode;
            if (Fits(current, p.IsTcpip))
                return;
            var wanted = p.IsTcpip ? ENetworkMode.TCPIPSingleAdapter : ENetworkMode.Softbus;
            try
            {
                SimulationRuntimeManager.NetworkMode = wanted;
            }
            catch (SimulationRuntimeException e) when (e.RuntimeErrorCode == ERuntimeErrorCode.InstanceAlreadyRunning)
            {
                throw WorkerException.Validation(
                    "the PLCSIM Advanced network mode is " + StableName.Snake(current.ToString()) + " and cannot change to " +
                    StableName.Snake(wanted.ToString()) + " while an instance runs",
                    "stop the running PLCSIM Advanced instances first, or start without communication_interface",
                    new JObject { ["network_mode"] = StableName.Snake(current.ToString()), ["runtime_error"] = e.RuntimeErrorCode.ToString() });
            }
            catch (SimulationRuntimeException e)
            {
                throw Map(e, "NetworkMode = " + wanted);
            }
            var now = SimulationRuntimeManager.NetworkMode;
            if (!st.OriginalNetworkMode.HasValue)
                st.OriginalNetworkMode = (int)current;
            log.Info("PLCSIM Advanced network mode " + current + " -> " + now + " (requested " + wanted + "); the original mode " +
                     (ENetworkMode)st.OriginalNetworkMode.Value + " is restored when this helper's last instance is gone");
            if (now != wanted)
                throw new WorkerException(TiaCodes.OpennessException,
                    "PLCSIM Advanced network mode did not change to " + StableName.Snake(wanted.ToString()) + " (still " + StableName.Snake(now.ToString()) + ")",
                    details: new JObject { ["network_mode"] = StableName.Snake(now.ToString()) });
        }

        /// <summary>Puts the original network mode back (after the last owned instance is gone). Never throws.</summary>
        /// <remarks>
        /// Verified on V21 + PLCSIM Advanced 8.0 (2026-12-08): right after the last TCP/IP instance that TIA Portal had been
        /// online with is unregistered, setting the mode back to Softbus fails for a few seconds with
        /// <c>CommunicationInterfaceNotAvailable</c> (it succeeded about 8 s later). That error is retried every 500 ms for at
        /// most <paramref name="retryMs"/>; a mode still not restored stays pending and is retried by the next sim.status,
        /// sim.stop and at shutdown.
        /// </remarks>
        public static void RestoreNetworkMode(SimState st, WorkerLog log, int retryMs = 30000)
        {
            if (!st.OriginalNetworkMode.HasValue)
                return;
            var original = (ENetworkMode)st.OriginalNetworkMode.Value;
            var watch = System.Diagnostics.Stopwatch.StartNew();
            var attempts = 0;
            while (true)
            {
                attempts++;
                try
                {
                    var current = SimulationRuntimeManager.NetworkMode;
                    if (current != original)
                        SimulationRuntimeManager.NetworkMode = original;
                    var now = SimulationRuntimeManager.NetworkMode;
                    if (now == original)
                    {
                        log.Info("PLCSIM Advanced network mode restored: " + current + " -> " + now +
                                 (attempts > 1 ? " (after " + attempts + " attempts, " + watch.ElapsedMilliseconds + " ms)" : ""));
                        st.OriginalNetworkMode = null;
                    }
                    else
                    {
                        log.Warn("PLCSIM Advanced network mode NOT restored: still " + now + ", original " + original);
                    }
                    return;
                }
                catch (SimulationRuntimeException e)
                {
                    if (e.RuntimeErrorCode == ERuntimeErrorCode.CommunicationInterfaceNotAvailable && watch.ElapsedMilliseconds < retryMs)
                    {
                        System.Threading.Thread.Sleep(500);
                        continue;
                    }
                    log.Warn("PLCSIM Advanced network mode NOT restored to " + original + ": " + e.RuntimeErrorCode +
                             (e.RuntimeErrorCode == ERuntimeErrorCode.InstanceAlreadyRunning ? " (another instance runs)" : "") +
                             " after " + attempts + " attempt(s), " + watch.ElapsedMilliseconds + " ms; retried later");
                    return;
                }
            }
        }

        // --------------------------------------------------------------------------------------------
        // Start / stop

        public static SimStartResult Start(SimStartParams p, SimState st, WorkerLog log)
        {
            ECPUType? cpu = null;
            if (!string.IsNullOrEmpty(p.CpuType))
            {
                if (!Enum.TryParse(p.CpuType, false, out ECPUType parsed) || !Enum.IsDefined(typeof(ECPUType), parsed) ||
                    p.CpuType.Trim().Length == 0 || char.IsDigit(p.CpuType.Trim()[0]))
                    throw WorkerException.Validation("unknown PLCSIM CPU type `" + p.CpuType + "`",
                        "use an ECPUType member name such as CPU1500_Unspecified or CPU1511");
                cpu = parsed;
            }
            var inst = TryInterface(p.Instance);
            if (inst != null && p.Fresh)
                throw WorkerException.Validation(
                    "fresh needs an instance that this call registers; PLCSIM instance `" + p.Instance +
                    "` is already registered and its memory is never erased",
                    "stop it first (sim.stop, tia_plcsim action=stop), then start it with fresh:true",
                    new JObject { ["instance"] = p.Instance });
            if (inst != null && p.CommunicationInterface != null)
            {
                string has = null;
                try { has = Interface(inst.CommunicationInterface); } catch (SimulationRuntimeException) { }
                if (has != null && has != "none" && has != p.CommunicationInterface)
                    throw WorkerException.Validation("PLCSIM instance `" + p.Instance + "` already exists with communication interface " + has,
                        "stop it first (sim.stop) or start it without communication_interface",
                        new JObject { ["instance"] = p.Instance, ["communication_interface"] = has });
            }
            var created = false;
            if (inst == null)
            {
                if (p.DryRun)
                    return new SimStartResult { Changed = true, Created = true, FreshStorage = p.Fresh, Instance = new SimInstanceInfo { Name = p.Instance, Id = -1, Owned = true, CommunicationInterface = p.CommunicationInterface } };
                if (p.CommunicationInterface != null)
                    EnsureNetworkMode(p, st, log);
                try
                {
                    inst = cpu.HasValue ? SimulationRuntimeManager.RegisterInstance(cpu.Value, p.Instance) : SimulationRuntimeManager.RegisterInstance(p.Instance);
                }
                catch (SimulationRuntimeException e)
                {
                    if (st.Owned.Count == 0)
                        RestoreNetworkMode(st, log);
                    throw Map(e, "RegisterInstance");
                }
                created = true;
                st.Owned.Add(p.Instance);
                if (p.Fresh)
                    CleanStorage(inst, p, st, log);
            }
            var state = inst.OperatingState;
            var off = state == EOperatingState.Off || state == EOperatingState.InvalidOperatingState;
            if (p.DryRun)
                return new SimStartResult { Changed = off, Created = false, Instance = Info(inst, st.Owned) };
            if (off)
            {
                try
                {
                    inst.PowerOn(p.EffectiveTimeoutMs);
                }
                catch (SimulationRuntimeException e)
                {
                    string modeAtFailure = null;
                    try { modeAtFailure = StableName.Snake(SimulationRuntimeManager.NetworkMode.ToString()); } catch (SimulationRuntimeException) { }
                    // Look for the blocking dialog BEFORE cleaning up: unregistering closes the instance process.
                    var titles = e.RuntimeErrorCode == ERuntimeErrorCode.Timeout ? SimDialogs.InstanceWindowTitles() : new List<string>();
                    if (created)
                    {
                        try { inst.UnregisterInstance(); } catch (SimulationRuntimeException) { }
                        st.Owned.Remove(p.Instance);
                        if (st.Owned.Count == 0)
                            RestoreNetworkMode(st, log);
                    }
                    if (titles.Count > 0)
                    {
                        var license = titles.Exists(t => t.IndexOf("License", StringComparison.OrdinalIgnoreCase) >= 0);
                        throw new WorkerException(TiaCodes.TiaDialogBlocked,
                            "PLCSIM Advanced PowerOn of `" + p.Instance + "` timed out while the instance shows the dialog \"" + titles[0] + "\"",
                            license
                                ? "no S7-PLCSIM Advanced license was found: a human must activate one (the Trial License in that dialog, " +
                                  "or a floating license via the Automation License Manager); tia-mcp never clicks the dialog"
                                : "a human must answer the PLCSIM Advanced dialog; tia-mcp never clicks it",
                            new JObject
                            {
                                ["dialog_title"] = titles[0],
                                ["dialog_titles"] = new JArray(titles),
                                ["instance"] = p.Instance,
                                ["unregistered"] = created,
                            },
                            retryable: true);
                    }
                    if (e.RuntimeErrorCode == ERuntimeErrorCode.Timeout)
                        throw new WorkerException(TiaCodes.Timeout, "PLCSIM Advanced PowerOn of `" + p.Instance + "` timed out",
                            "check the PLCSIM Advanced installation and license",
                            new JObject { ["instance"] = p.Instance, ["unregistered"] = created });
                    if (e.RuntimeErrorCode == ERuntimeErrorCode.VirtualSwitchMisconfigured || e.RuntimeErrorCode == ERuntimeErrorCode.InvalidConfiguration)
                        throw new WorkerException(TiaCodes.OpennessException,
                            "PLCSIM Advanced PowerOn of `" + p.Instance + "` failed: " + e.RuntimeErrorCode + " (" + (int)e.RuntimeErrorCode +
                            ") in network mode " + (modeAtFailure ?? "?"),
                            "the PLCSIM Advanced Virtual Switch is not set up for TCP/IP on this PC (its bindings to PC network adapters, " +
                            "listed in details). Changing them needs an administrator (PLCSIM Advanced Control Panel or " +
                            "SetNetInterfaceBindings); tia-mcp never changes PC network settings. Softbus needs none of this",
                            new JObject
                            {
                                ["instance"] = p.Instance,
                                ["unregistered"] = created,
                                ["runtime_error"] = e.RuntimeErrorCode.ToString(),
                                ["runtime_error_code"] = (int)e.RuntimeErrorCode,
                                ["vswitch_bindings"] = Bindings(),
                            });
                    throw Map(e, "PowerOn");
                }
            }
            if (p.Ip != null)
                SetIp(inst, p);
            return new SimStartResult { Changed = off || created || p.Ip != null, Created = created, FreshStorage = created && p.Fresh, Instance = Info(inst, st.Owned) };
        }

        /// <summary>
        /// sim.start fresh, right after this call registered the instance (still Off): PLCSIM Advanced keeps program and
        /// retentive data per instance name in its storage folder across registrations; CleanupStoragePath() empties it
        /// so the CPU powers on without the program of an earlier run. On failure the new instance is unregistered again.
        /// </summary>
        private static void CleanStorage(IInstance inst, SimStartParams p, SimState st, WorkerLog log)
        {
            string path = null;
            try { path = inst.StoragePath; } catch (SimulationRuntimeException) { }
            try
            {
                inst.CleanupStoragePath();
                log.Info("PLCSIM instance `" + p.Instance + "`: storage cleaned before PowerOn (fresh) at " + (path ?? "?"));
            }
            catch (SimulationRuntimeException e)
            {
                try { inst.UnregisterInstance(); } catch (SimulationRuntimeException) { }
                st.Owned.Remove(p.Instance);
                if (st.Owned.Count == 0)
                    RestoreNetworkMode(st, log);
                throw Map(e, "CleanupStoragePath");
            }
        }

        /// <summary>PC network adapters as the runtime manager lists them (read only): name, description, vSwitch binding.</summary>
        private static JArray Bindings()
        {
            var list = new JArray();
            try
            {
                foreach (var n in SimulationRuntimeManager.NetInterfaces)
                    list.Add(new JObject
                    {
                        ["name"] = n.interfaceName,
                        ["description"] = n.interfaceDescription,
                        ["vswitch_binding"] = n.vSwitchBindingEnabled,
                        ["connected"] = n.isConnected,
                    });
            }
            catch (SimulationRuntimeException)
            {
                // not available
            }
            return list;
        }

        private static void SetIp(IInstance inst, SimStartParams p)
        {
            string has = null;
            try { has = Interface(inst.CommunicationInterface); } catch (SimulationRuntimeException) { }
            if (has != SimParams.Tcpip)
                throw WorkerException.Validation("`ip` needs an instance with communication interface tcpip; `" + p.Instance + "` has " + (has ?? "unknown"),
                    details: new JObject { ["instance"] = p.Instance, ["communication_interface"] = has });
            try
            {
                inst.SetIPSuite(Ie1, new SIPSuite4(p.Ip, p.SubnetMask ?? DefaultSubnetMask, "0.0.0.0"), false);
            }
            catch (SimulationRuntimeException e)
            {
                throw Map(e, "SetIPSuite(" + p.Ip + ")");
            }
        }

        public static bool Stop(SimStopParams p, SimState st)
        {
            var inst = TryInterface(p.Instance);
            if (inst == null)
            {
                st.Owned.Remove(p.Instance);
                throw new WorkerException(TiaCodes.NotFound, "PLCSIM instance `" + p.Instance + "` is not registered (any more)",
                    details: new JObject { ["instance"] = p.Instance });
            }
            if (p.DryRun)
                return true;
            PowerOffAndUnregister(inst);
            st.Owned.Remove(p.Instance);
            return true;
        }

        private static void PowerOffAndUnregister(IInstance inst)
        {
            try
            {
                var s = inst.OperatingState;
                if (s != EOperatingState.Off && s != EOperatingState.InvalidOperatingState)
                    inst.PowerOff(PowerOffTimeoutMs);
            }
            catch (SimulationRuntimeException e) when (e.RuntimeErrorCode == ERuntimeErrorCode.InvalidOperatingState)
            {
                // already off
            }
            try
            {
                inst.UnregisterInstance();
            }
            catch (SimulationRuntimeException e)
            {
                throw Map(e, "UnregisterInstance");
            }
        }

        public static void Shutdown(SimState st, WorkerLog log)
        {
            foreach (var name in new List<string>(st.Owned))
            {
                try
                {
                    var inst = TryInterface(name);
                    if (inst != null)
                        PowerOffAndUnregister(inst);
                    st.Owned.Remove(name);
                    log.Info("PLCSIM instance `" + name + "` stopped and unregistered at shutdown");
                }
                catch (Exception e) when (e is SimulationRuntimeException || e is WorkerException)
                {
                    log.Warn("stopping PLCSIM instance `" + name + "` at shutdown failed: " + e.Message);
                }
            }
            RestoreNetworkMode(st, log);
            // An API left initialized crashed its host process at exit (AccessViolation, verified 2026-12-08).
            SimulationRuntimeManager.Shutdown();
            log.Info("PLCSIM Advanced runtime API shut down");
        }

        // --------------------------------------------------------------------------------------------
        // Tags

        private static string TypeName(EPrimitiveDataType t) => t.ToString().ToLowerInvariant();

        private static IInstance ForTags(string name)
        {
            var inst = RequireInstance(name);
            try
            {
                inst.UpdateTagList();
            }
            catch (SimulationRuntimeException e)
            {
                throw Map(e, "UpdateTagList");
            }
            return inst;
        }

        private static SDataValue ReadOne(IInstance inst, string tag)
        {
            try
            {
                return inst.Read(tag);
            }
            catch (SimulationRuntimeException e) when (e.RuntimeErrorCode == ERuntimeErrorCode.SignalNameDoesNotExist ||
                                                       e.RuntimeErrorCode == ERuntimeErrorCode.DoesNotExist)
            {
                throw new WorkerException(TiaCodes.NotFound, "tag `" + tag + "` does not exist in the PLCSIM instance",
                    "names as in the PLC tag table / DB (e.g. Start, \"DB_1\".Value); download the project first",
                    new JObject { ["tag"] = tag });
            }
            catch (SimulationRuntimeException e)
            {
                throw Map(e, "Read(" + tag + ")");
            }
        }

        private static JToken ToJson(SDataValue v)
        {
            switch (v.Type)
            {
                case EPrimitiveDataType.Bool: return v.Bool;
                case EPrimitiveDataType.Int8: return v.Int8;
                case EPrimitiveDataType.Int16: return v.Int16;
                case EPrimitiveDataType.Int32: return v.Int32;
                case EPrimitiveDataType.Int64: return v.Int64;
                case EPrimitiveDataType.UInt8: return v.UInt8;
                case EPrimitiveDataType.UInt16: return v.UInt16;
                case EPrimitiveDataType.UInt32: return v.UInt32;
                case EPrimitiveDataType.UInt64: return v.UInt64;
                case EPrimitiveDataType.Float: return v.Float;
                case EPrimitiveDataType.Double: return v.Double;
                case EPrimitiveDataType.Char: return ((char)(byte)v.Char).ToString();
                case EPrimitiveDataType.WChar: return v.WChar.ToString();
                default: return JValue.CreateNull();
            }
        }

        public static SimReadTagsResult Read(SimReadTagsParams p)
        {
            var inst = ForTags(p.Instance);
            var r = new SimReadTagsResult();
            foreach (var n in p.Names)
            {
                var v = ReadOne(inst, n);
                r.Values.Add(new SimTagValue { Name = n, DataType = TypeName(v.Type), Value = ToJson(v) });
            }
            return r;
        }

        public static SimWriteTagsResult Write(SimWriteTagsParams p)
        {
            var inst = ForTags(p.Instance);
            var planned = new List<(string Name, SDataValue Value)>();
            foreach (var w in p.Values)
            {
                var current = ReadOne(inst, w.Name);
                planned.Add((w.Name, Convert(current, w)));
            }
            var r = new SimWriteTagsResult { Changed = true };
            foreach (var (name, value) in planned)
            {
                if (!p.DryRun)
                {
                    try
                    {
                        inst.Write(name, value);
                    }
                    catch (SimulationRuntimeException e)
                    {
                        throw Map(e, "Write(" + name + ")");
                    }
                }
                r.Written.Add(new SimTagValue { Name = name, DataType = TypeName(value.Type), Value = ToJson(value) });
            }
            return r;
        }

        /// <summary>JSON value -> SDataValue of the tag's primitive type (VALIDATION_FAILED if it does not fit).</summary>
        private static SDataValue Convert(SDataValue current, SimTagWrite w)
        {
            var v = new SDataValue { Type = current.Type };
            var j = w.Value;
            try
            {
                switch (current.Type)
                {
                    case EPrimitiveDataType.Bool:
                        if (j.Type != JTokenType.Boolean)
                            throw new FormatException("expected true or false");
                        v.Bool = j.Value<bool>();
                        break;
                    case EPrimitiveDataType.Int8: v.Int8 = checked((sbyte)Int(j)); break;
                    case EPrimitiveDataType.Int16: v.Int16 = checked((short)Int(j)); break;
                    case EPrimitiveDataType.Int32: v.Int32 = checked((int)Int(j)); break;
                    case EPrimitiveDataType.Int64: v.Int64 = Int(j); break;
                    case EPrimitiveDataType.UInt8: v.UInt8 = checked((byte)Int(j)); break;
                    case EPrimitiveDataType.UInt16: v.UInt16 = checked((ushort)Int(j)); break;
                    case EPrimitiveDataType.UInt32: v.UInt32 = checked((uint)Int(j)); break;
                    case EPrimitiveDataType.UInt64: v.UInt64 = checked((ulong)Int(j)); break;
                    case EPrimitiveDataType.Float: v.Float = (float)Real(j); break;
                    case EPrimitiveDataType.Double: v.Double = Real(j); break;
                    case EPrimitiveDataType.Char: v.Char = checked((sbyte)OneChar(j)); break;
                    case EPrimitiveDataType.WChar: v.WChar = OneChar(j); break;
                    default:
                        throw new FormatException("tags of type " + current.Type + " cannot be written by value");
                }
            }
            catch (Exception e) when (e is FormatException || e is OverflowException || e is InvalidCastException)
            {
                throw WorkerException.Validation("value for `" + w.Name + "` does not fit its type " + TypeName(current.Type) + ": " + e.Message,
                    details: new JObject { ["tag"] = w.Name, ["data_type"] = TypeName(current.Type) });
            }
            return v;
        }

        private static long Int(JToken j)
        {
            if (j.Type == JTokenType.Integer)
                return j.Value<long>();
            if (j.Type == JTokenType.Boolean)
                return j.Value<bool>() ? 1 : 0;
            throw new FormatException("expected an integer");
        }

        private static double Real(JToken j)
        {
            if (j.Type == JTokenType.Integer || j.Type == JTokenType.Float)
                return j.Value<double>();
            throw new FormatException("expected a number");
        }

        private static char OneChar(JToken j)
        {
            var s = j.Type == JTokenType.String ? j.Value<string>() : null;
            if (s == null || s.Length != 1)
                throw new FormatException("expected a one-character string");
            return s[0];
        }
    }
}
#endif
