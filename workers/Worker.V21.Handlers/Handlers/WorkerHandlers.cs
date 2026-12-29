using System;
using System.Collections.Generic;
using System.Diagnostics;
using Tia.Worker.Common;

namespace Tia.Worker.Handlers
{
    /// <summary><c>worker.hello</c>, <c>worker.shutdown</c> (capability <c>worker.core</c>) and the capability matrix.</summary>
    internal static class WorkerHandlers
    {
        /// <summary>
        /// Keys this build implements (M1 read path, M2 writes). "supported" means implemented against the V21 API; T3 runs
        /// against a real TIA Portal are tracked separately (STATUS.json). Everything not listed is
        /// <c>unknown</c> ("not implemented yet").
        /// </summary>
        private static readonly Dictionary<string, Capability> Implemented = new Dictionary<string, Capability>(StringComparer.Ordinal)
        {
            ["worker.core"] = Capability.Supported(),
            ["session.core"] = Capability.Supported(),
            ["session.launch"] = Capability.Supported(),
            ["session.attach"] = Capability.Supported(),
            ["session.list_running"] = Capability.Supported(),
            ["project.open"] = Capability.Supported(),
            ["project.close"] = Capability.Supported(),
            ["project.tree"] = Capability.Supported(),
            ["project.list_devices"] = Capability.Supported(),
            ["project.list_plc_software"] = Capability.Supported(),
            ["project.hash"] = Capability.Supported(),
            ["block.list"] = Capability.Supported(),
            ["block.export.xml"] = Capability.Supported(),
            ["block.export.scl_source"] = Capability.Supported(),
            // ADR-0005 item 3: documents (.s7dcl) for LAD/FBD/SCL/DB/UDT; GRAPH/STL fail per block with UNSUPPORTED_BY_API.
            ["block.export.simatic_sd"] = Capability.Supported(),
            ["block.interface"] = Capability.Supported(),
            ["tags.list"] = Capability.Supported(),
            ["udt.list"] = Capability.Supported(),
            ["object.describe"] = Capability.Supported(),
            ["object.get_attributes"] = Capability.Supported(),
            ["object.list_children"] = Capability.Supported(),
            // M2 writes (docs/worker-protocol.md section 6.1). T3 status is tracked separately.
            ["tags.create"] = Capability.Supported(),
            ["tags.delete"] = Capability.Supported(),
            ["tags.table.create"] = Capability.Supported(),
            ["tags.table.rename"] = Capability.Supported(),
            ["tags.table.delete"] = Capability.Supported(),
            ["tags.set"] = Capability.Supported(),
            ["tags.rename"] = Capability.Supported(),
            ["tags.bulk"] = Capability.Supported(),
            ["tags.constants"] = Capability.Supported(),
            // Section 6.9: PlcTagTable.Export(FileInfo, ExportOptions) / PlcTagTableComposition.Import(FileInfo, ImportOptions).
            ["tags.table.export"] = Capability.Supported(),
            ["tags.table.import"] = Capability.Supported(),
            // CrossReferenceService (Siemens.Engineering.CrossReference) is offered on PlcTag in V21.
            ["xref.tag_usages"] = Capability.Supported(),
            // ADR-0028: the same service on blocks (OB, FB, FC, global / instance / array DB), PLC data types and tags;
            // DB members as SourceObject.Children (Openness help "Accessing Cross Reference Service on Step7"). T3 pending.
            ["xref.references"] = Capability.Supported(),
            ["block.import.scl_source"] = Capability.Supported(),
            ["block.import.xml"] = Capability.Supported(),
            // PlcBlockComposition.ImportFromDocuments (SIMATIC SD .s7dcl); T3 pending (contract cases 41-44).
            ["block.import.simatic_sd"] = Capability.Supported(),
            ["block.delete"] = Capability.Supported(),
            ["block.rename"] = Capability.Supported(),
            ["block.compile"] = Capability.Supported(),
            ["udt.export"] = Capability.Supported(),
            ["udt.delete"] = Capability.Supported(),
            ["db.create_instance"] = Capability.Supported(),
            // Member.SetAttribute("StartValue") (help: "Accessing DB value parameter without export"); offline, no PLC needed.
            ["db.set_start_values"] = Capability.Supported(),
            ["project.save"] = Capability.Supported(),
            ["project.create"] = Capability.Supported(),
            // ProjectComposition.Retrieve / RetrieveWithUpgrade (FileInfo, DirectoryInfo); [VERIFY at T3] with a real archive.
            ["project.retrieve_archive"] = Capability.Supported(),
            ["snapshot"] = Capability.Supported(),
            // ADR-0018: IShowable.ShowInEditor / Device.ShowInEditor(View) / ProjectBase.ShowHwEditor(View);
            // the handler refuses sessions without user interface (UNSUPPORTED_BY_API, reason no_ui).
            ["ui.show_in_editor"] = Capability.Supported(),
            // ADR-0005 item 1: no HWD YAML API in the installed V21.0 assemblies.
            // M3 hardware (docs/worker-protocol.md section 6.2).
            ["hw.catalog"] = Capability.Supported(),
            ["hw.read"] = Capability.Supported(),
            ["hw.attributes"] = Capability.Supported(),
            ["hw.create_device"] = Capability.Supported(),
            ["hw.plug"] = Capability.Supported(),
            ["hw.delete"] = Capability.Supported(),
            ["hw.rename"] = Capability.Supported(),
            ["hw.network"] = Capability.Supported(),
            ["hw.compile"] = Capability.Supported(),
            // CaxProvider (project service) Export/Import with log file.
            ["hw.aml_export"] = Capability.Supported(),
            ["hw.aml_import"] = Capability.Supported(),
            ["hw.hwd_yaml"] = Capability.Unsupported("needs V21.1: no HWD YAML member in the installed V21.0 Openness assemblies", "V21.1"),
            // M5 online (docs/worker-protocol.md section 6.3). plcsim_adv is decided at run time (Capabilities()).
            ["online.download"] = Capability.Supported(),
            // ADR-0023: PlcMasterSecretConfigurator with a password typed by a person in the tia-mcp dialog.
            ["hw.protect"] = Capability.Supported(),
            ["online.compare"] = Capability.Supported(),
            // M6 generic object writes (reflection on public Siemens.Engineering methods) and libraries (section 6.4).
            ["object.set_attributes"] = Capability.Supported(),
            ["object.invoke"] = Capability.Supported(),
            ["lib.read"] = Capability.Supported(),
            ["lib.write"] = Capability.Supported(),
        };

        public static void Register(Dispatcher d, SessionState session)
        {
            d.Register<HelloParams, HelloResult>("worker.hello", (p, ctx) => Hello(p, session));
            // The loop stops after this reply has been written (JsonRpcLoop). Disconnect closes TIA only if this
            // worker launched it (closing its project, disposing it, waiting up to 30 s and terminating exactly that
            // pid if it hangs: the supervisor grace is 60 s); an attached TIA Portal is left running.
            // ADR-0027: with keep_unsaved, a launched TIA whose project has unsaved changes is left running instead.
            d.Register<ShutdownParams, DisconnectResult>("worker.shutdown", (p, ctx) =>
            {
                // Same close sequence as session.disconnect (SessionState.Disconnect); the result says how it ended.
                try
                {
                    OnlineHandlers.ShutdownSim(session.Log);
                    var lost = false;
                    var unknown = false;
                    // Amendment 2026-12-10: with keep_ui a launched TIA WITH user interface is always left running.
                    var r = (p != null && p.KeepUi ? session.KeepUiOpen() : null)
                            ?? (p != null && p.KeepUnsaved ? session.KeepIfUnsaved(out lost, out unknown) : null)
                            ?? session.Disconnect();
                    if (lost)
                        r.UnsavedLost = true;
                    if (unknown)
                        r.UnsavedUnknown = true;
                    if (r.Closed != null)
                        session.Log.Info("shutdown: TIA Portal pid " + (r.TiaPid?.ToString() ?? "?") + " " + r.Closed +
                                         (r.UnsavedUnknown ? " (unsaved changes unknown: IsModified unreadable)"
                                             : r.UnsavedLost ? " (unsaved changes lost)" : r.UnsavedChanges ? " (with unsaved changes)" : ""));
                    return r;
                }
                catch (Exception e)
                {
                    session.Log.Incident("shutdown", e);
                    return new DisconnectResult { Closed = DisconnectClose.Failed };
                }
            });
        }

        private static HelloResult Hello(HelloParams p, SessionState session)
        {
            if (p.ProtocolVersion != Protocol.Version)
                session.Log.Warn("client " + p.Client + " speaks protocol " + p.ProtocolVersion + ", this worker speaks " + Protocol.Version);
            session.HelloDone = true;
            return new HelloResult
            {
                ProtocolVersion = Protocol.Version,
                Worker = WorkerInfo.WorkerName,
                WorkerVersion = WorkerInfo.HandlersVersion,
                HostVersion = WorkerInfo.HostVersion,
                TiaVersion = WorkerInfo.TiaVersion,
                TiaBuild = WorkerInfo.TiaBuild(),
                Pid = (uint)Process.GetCurrentProcess().Id,
                Capabilities = Capabilities(),
                Features = new System.Collections.Generic.List<string> { UiProbe.Feature, ShutdownParams.Feature, ShutdownParams.FeatureKeepUi },
            };
        }

        /// <summary>Every key of <see cref="CapabilityKeys.All"/>, sorted.</summary>
        internal static SortedDictionary<string, Capability> Capabilities()
        {
            var caps = new SortedDictionary<string, Capability>(StringComparer.Ordinal);
            foreach (var key in CapabilityKeys.All)
                caps[key] = Implemented.TryGetValue(key, out var c) ? c : Capability.Unknown("not implemented yet");
            caps["plcsim_adv"] = Compat.SimApi.IsAvailable ? Capability.Supported() : Capability.Unsupported(Compat.SimApi.UnavailableReason);
            return caps;
        }
    }
}
