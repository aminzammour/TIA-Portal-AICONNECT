using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using Siemens.Engineering;
using Siemens.Engineering.HW;
using Siemens.Engineering.HW.Features;
using Tia.Worker.Common;
using Tia.Worker.Handlers.Compat;

namespace Tia.Worker.Handlers
{
    /// <summary>
    /// M5 online and PLCSIM Advanced methods (docs/worker-protocol.md section 6.3). Policy (mode online, tokens, the
    /// target allowlist, the compile before a download) is the server's job; these handlers resolve the PLC's CPU
    /// device item and its configured addresses and delegate every version-sensitive call to Compat/
    /// (<see cref="IOnlineAccess"/>, <see cref="ISimRuntime"/>). sim.* need neither TIA Portal nor a project.
    /// </summary>
    internal static class OnlineHandlers
    {
        public static void Register(Guard g, SessionState session)
        {
            ProjectModel M(RequestContext ctx) => ProjectHandlers.Model(session, ctx);
            g.Register<OnlineConfigParams, OnlineConfigResult>("online.configuration", "online.download", (p, ctx) => Configuration(M(ctx), session, p));
            g.Register<OnlineCompareParams, OnlineCompareResult>("online.compare", "online.compare", (p, ctx) =>
            {
                var cpu = Resolve(M(ctx), p.Plc, out var entry, out var nodes);
                return CompatLayer.Current.Online.Compare(entry.Software, cpu, p.Target, Addresses(nodes), PlcsimInstance(p.Target, session), p.TrustCertificate,
                    p.InteractivePassword);
            });
            g.Register<OnlineDownloadParams, OnlineDownloadResult>("online.download", "online.download", (p, ctx) =>
            {
                var cpu = Resolve(M(ctx), p.Plc, out _, out var nodes);
                var before = SafeState(cpu, session);
                var r = CompatLayer.Current.Online.Download(cpu, p, Addresses(nodes), PlcsimInstance(p.Target, session));
                // ADR-0023 amendment 2026-12-11: a download stopped half way says in which state it left the CPU (PLCSIM: the
                // instance's operating state; a device: unknown, Openness has no operating-state read).
                if (r.Interrupted != null)
                {
                    r.Interrupted.CpuState = PlcsimInstance(p.Target, session)?.OperatingState;
                    session.Log.Warn("online.download `" + p.Plc + "` interrupted after the transfer had started (" + r.Interrupted.Stage +
                                     "): hardware " + r.Interrupted.Hardware + ", software " + r.Interrupted.Software + ", CPU state " +
                                     (r.Interrupted.CpuState ?? "unknown"));
                }
                // ADR-0026: the online state before and after a download is logged (T4 V21 + PLCSIM Advanced, 2026-12-10:
                // the project was already offline after the download, so no GoOffline was needed).
                session.Log.Info("online.download `" + p.Plc + "`: online state before `" + (before ?? "?") + "`, after `" +
                                 (SafeState(cpu, session) ?? "?") + "`, decisions " + r.Decisions.Count);
                return r;
            });
            // ADR-0026: typed go online / go offline (class D on the server: token; allowlisted target for go_online).
            g.Register<OnlineGoOnlineParams, OnlineStateChangeResult>("online.go_online", "online.compare", (p, ctx) =>
            {
                var cpu = Resolve(M(ctx), p.Plc, out var entry, out var nodes);
                if (p.DryRun)
                    return Unchanged(p.Plc, cpu, session);
                return CompatLayer.Current.Online.GoOnline(entry.Software, cpu, p.Target, Addresses(nodes), PlcsimInstance(p.Target, session),
                    p.TrustCertificate, p.InteractivePassword);
            });
            g.Register<OnlineGoOfflineParams, OnlineStateChangeResult>("online.go_offline", "online.compare", (p, ctx) =>
            {
                var cpu = FindCpu(M(ctx), p.Plc, out var entry);
                if (p.DryRun)
                    return Unchanged(p.Plc, cpu, session);
                return CompatLayer.Current.Online.GoOffline(entry.Name, cpu);
            });

            PasswordPrompt.Attach(session.Log);
            ISimRuntime Sim() => CompatLayer.Current.SimRuntime;
            Sim().Attach(session.Log);
            // sim.status answers available:false itself when the API is missing, so it is not capability-gated.
            g.Register<EmptyParams, SimStatusResult>("sim.status", null, (p, ctx) => Sim().Status());
            g.Register<SimStartParams, SimStartResult>("sim.start", "plcsim_adv", (p, ctx) => Sim().Start(p));
            g.Register<SimStopParams, ChangedResult>("sim.stop", "plcsim_adv", (p, ctx) => new ChangedResult { Changed = Sim().Stop(p) });
            g.Register<SimReadTagsParams, SimReadTagsResult>("sim.read_tags", "plcsim_adv", (p, ctx) => Sim().ReadTags(p));
            g.Register<SimWriteTagsParams, SimWriteTagsResult>("sim.write_tags", "plcsim_adv", (p, ctx) => Sim().WriteTags(p));
        }

        /// <summary>
        /// The PLCSIM Advanced instance a plcsim target names, from sim.status of the helper (its communication interface
        /// and IP decide the PG/PC route). Null for device targets, without PLCSIM Advanced or when the instance is not
        /// registered (then the route falls back to the PG/PC interface named PLCSIM). Never throws.
        /// </summary>
        private static SimInstanceInfo PlcsimInstance(OnlineTarget target, SessionState session)
        {
            if (target == null || !target.IsPlcsim || !CompatLayer.Current.SimRuntime.IsAvailable)
                return null;
            try
            {
                var st = CompatLayer.Current.SimRuntime.Status();
                var inst = st.Instances.FirstOrDefault(i => string.Equals(i.Name, target.Instance, StringComparison.OrdinalIgnoreCase));
                session.Log.Info("plcsim target `" + target.Instance + "`: " + (inst == null
                    ? "not registered"
                    : "communication interface " + (inst.CommunicationInterface ?? "?") + ", state " + (inst.OperatingState ?? "?") +
                      ", ip [" + string.Join(", ", inst.Ip) + "]"));
                return inst;
            }
            catch (WorkerException e)
            {
                session.Log.Warn("sim.status for the plcsim target failed: " + e.Message);
                return null;
            }
        }

        /// <summary>Stops owned PLCSIM instances and shuts the runtime API down (worker.shutdown and loop exit). Never throws.</summary>
        public static void ShutdownSim(WorkerLog log)
        {
            try
            {
                if (SimApi.Used)
                    CompatLayer.Current.SimRuntime.Shutdown(log);
            }
            catch (Exception e)
            {
                log.Warn("PLCSIM shutdown: " + e.Message);
            }
        }

        private static OnlineConfigResult Configuration(ProjectModel m, SessionState session, OnlineConfigParams p)
        {
            var cpu = Resolve(m, p.Plc, out var entry, out var nodes);
            var online = CompatLayer.Current.Online;
            var r = new OnlineConfigResult
            {
                Plc = entry.Name,
                Device = ObjectPath.FromSegments(ProjectModel.Devices, entry.Device.Name),
                Cpu = HwHandlers.PathOf(cpu),
                TypeIdentifier = Nz(Safe(() => cpu.TypeIdentifier)),
                Nodes = nodes,
                Modes = online.ReadModes(cpu),
            };
            try { r.OnlineState = online.GetOnlineState(cpu); }
            catch (Exception e) when (SessionState.IsOpenness(e)) { session.Log.Warn("OnlineProvider.State: " + e.Message); }
            try { r.SimulationSupport = CompatLayer.Current.SimulationSettings.GetSimulationDuringBlockCompilation(m.ProjectObject); }
            catch (Exception e) when (SessionState.IsOpenness(e) || e is WorkerException) { session.Log.Warn("simulation setting: " + e.Message); }
            try { r.AccessControl = online.GetAccessControl(cpu); }
            catch (Exception e) when (SessionState.IsOpenness(e) || e is InvalidOperationException) { session.Log.Warn("PlcAccessControlConfiguration: " + e.Message); }
            return r;
        }

        /// <summary>dry_run of go_online / go_offline: the current state, nothing changed.</summary>
        private static OnlineStateChangeResult Unchanged(string plc, DeviceItem cpu, SessionState session)
        {
            var state = SafeState(cpu, session);
            return new OnlineStateChangeResult { Plc = plc, PreviousState = state, OnlineState = state ?? "unknown", Changed = false };
        }

        private static string SafeState(DeviceItem cpu, SessionState session)
        {
            try { return CompatLayer.Current.Online.GetOnlineState(cpu); }
            catch (Exception e) when (SessionState.IsOpenness(e)) { session.Log.Warn("OnlineProvider.State: " + e.Message); return null; }
        }

        private static List<string> Addresses(List<OnlineCpuNode> nodes) =>
            nodes.Where(n => n.Address != null).Select(n => n.Address).Distinct(StringComparer.Ordinal).ToList();

        /// <summary>The device item whose SoftwareContainer holds the PLC software, and its configured Ethernet nodes.</summary>
        private static DeviceItem Resolve(ProjectModel m, string plc, out PlcEntry entry, out List<OnlineCpuNode> nodes)
        {
            var cpu = FindCpu(m, plc, out entry);
            nodes = new List<OnlineCpuNode>();
            CollectNodes(cpu, nodes, 0);
            return cpu;
        }

        private static DeviceItem FindCpu(ProjectModel m, string plc, out PlcEntry entry)
        {
            entry = m.FindPlc(plc);
            return Find(entry.Device.DeviceItems, entry.Software, 0)
                ?? throw new WorkerException(TiaCodes.NotFound, "the device item holding PLC software `" + plc + "` was not found");
        }

        /// <summary>
        /// ADR-0026: whether the project is connected online to PLC <paramref name="plc"/> (<c>OnlineProvider.State</c>
        /// of its CPU is <c>online</c>, through Compat). False when the state cannot be read. Never throws.
        /// </summary>
        internal static bool IsPlcOnline(ProjectModel m, string plc, WorkerLog log)
        {
            try
            {
                return CompatLayer.Current.Online.GetOnlineState(FindCpu(m, plc, out _)) == "online";
            }
            catch (Exception e) when (SessionState.IsOpenness(e) || e is WorkerException)
            {
                log.Warn("online state of PLC `" + plc + "`: " + e.Message);
                return false;
            }
        }

        private static DeviceItem Find(DeviceItemComposition items, IEngineeringObject sw, int depth)
        {
            if (depth > 16)
                return null;
            foreach (var item in items)
            {
                var held = Safe(() => item.GetService<SoftwareContainer>()?.Software);
                if (held != null && held.Equals(sw))
                    return item;
                var below = Find(item.DeviceItems, sw, depth + 1);
                if (below != null)
                    return below;
            }
            return null;
        }

        private static void CollectNodes(DeviceItem item, List<OnlineCpuNode> into, int depth)
        {
            if (depth > 8)
                return;
            var ni = Safe(() => item.GetService<NetworkInterface>());
            if (ni != null)
            {
                foreach (var n in ni.Nodes)
                {
                    into.Add(new OnlineCpuNode
                    {
                        Interface = HwHandlers.PathOf(item),
                        Address = Nz(Attr(n, "Address")),
                        PnDeviceName = Nz(Attr(n, "PnDeviceName")),
                    });
                }
            }
            foreach (var child in item.DeviceItems)
                CollectNodes(child, into, depth + 1);
        }

        private static string Attr(IEngineeringObject o, string name)
        {
            try
            {
                var v = o.GetAttribute(name);
                return v == null ? null : Convert.ToString(v, CultureInfo.InvariantCulture);
            }
            catch (Exception e) when (SessionState.IsOpenness(e))
            {
                return null;
            }
        }

        private static string Nz(string s) => string.IsNullOrEmpty(s) ? null : s;

        private static T Safe<T>(Func<T> f) where T : class
        {
            try { return f(); }
            catch (Exception e) when (SessionState.IsOpenness(e)) { return null; }
        }
    }
}
