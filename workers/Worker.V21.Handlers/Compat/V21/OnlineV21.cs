#if TIA_V21
using System;
using System.Collections.Generic;
using System.Linq;
using System.Security;
using Newtonsoft.Json.Linq;
using Siemens.Engineering.Compare;
using Siemens.Engineering.Connection;
using Siemens.Engineering.Download;
using Siemens.Engineering.Download.Configurations;
using Siemens.Engineering.HW;
using Siemens.Engineering.Online;
using Siemens.Engineering.Online.Configurations;
using Siemens.Engineering.Online.Security;
using Siemens.Engineering.SW;
using Tia.Worker.Common;

// V21 implementation of IOnlineAccess (docs/worker-protocol.md section 6.3). Members checked against
// coverage/raw/V21.inventory.json: DeviceItem.GetService<DownloadProvider|OnlineProvider>(),
// DownloadProvider.Configuration / Download(IConfiguration[, ConfigurationAddress], pre, post, DownloadOptions),
// ConnectionConfiguration.Modes / ApplyConfiguration(ConfigurationTargetInterface|ConfigurationAddress),
// ConfigurationMode.Name/PcInterfaces, ConfigurationPcInterface.Name/Number/TargetInterfaces/Addresses,
// ConfigurationAddressComposition.Find/Create, DownloadResult.State/ErrorCount/WarningCount/Messages,
// DownloadResultMessage.State/Message/Messages, Download.Configurations.* (StopModules, StartModules,
// TargetForSoftware, DownloadPasswordConfiguration subtypes, DownloadCheckConfiguration subtypes,
// DownloadSelectionConfiguration subtypes with CurrentSelection), OnlineProvider.State/GoOnline/GoOffline,
// PlcSoftware.CompareToOnline(), CompareResult.RootElement, CompareResultElement tree,
// ConnectionConfiguration.OnlineLegitimation, TlsVerificationConfiguration.PlcName/VerificationInfo/Certificates/CurrentSelection,
// VerificationCertificateComposition (IEnumerable<VerificationCertificate>), VerificationCertificate.Certificate (X509Certificate2).
// ADR-0023 (passwords typed by a person): DownloadPasswordConfiguration.SetPassword(SecureString) (subtypes PlcMasterSecretPassword,
// ModuleWriteAccessPassword, ModuleReadAccessPassword, BlockBindingPassword), OnlinePasswordConfiguration.SetPassword(SecureString)
// (subtype OnlineReadAccessPassword), OnlineAuthenticationConfiguration.GetSupportedAuthenticationTypes() /
// AuthenticationType.CurrentUserType / OnlineCredentials.Type / Name / SetPassword(SecureString) (amendment 2026-12-11: every offered
// UserType but SingleSignOnUser, chosen by the person in the dialog), HW.Features.PlcAccessControlConfigurationProvider.PlcAccessControlConfiguration.
namespace Tia.Worker.Handlers.Compat.V21
{
    internal sealed class OnlineAccessV21 : IOnlineAccess
    {
        private sealed class Selection
        {
            public ConfigurationPcInterface Pc;
            public ConfigurationTargetInterface Target;
            public ConfigurationAddress Address;
            /// <summary>The address the target is reached at (also when no explicit Address is applied).</summary>
            public string Ip;
        }

        private static DownloadProvider Downloader(DeviceItem cpu) =>
            Services.Require(cpu.GetService<DownloadProvider>(), "the download service (DownloadProvider)");

        public List<OnlineMode> ReadModes(DeviceItem cpu)
        {
            var list = new List<OnlineMode>();
            foreach (ConfigurationMode mode in Downloader(cpu).Configuration.Modes)
            {
                var m = new OnlineMode { Name = mode.Name };
                foreach (ConfigurationPcInterface pc in mode.PcInterfaces)
                {
                    var info = new OnlinePcInterface { Name = pc.Name, Number = pc.Number };
                    foreach (ConfigurationTargetInterface t in pc.TargetInterfaces)
                        info.TargetInterfaces.Add(t.Name);
                    m.PcInterfaces.Add(info);
                }
                list.Add(m);
            }
            return list;
        }

        public string GetOnlineState(DeviceItem cpu)
        {
            var op = cpu.GetService<OnlineProvider>();
            return op == null ? null : StableName.Snake(op.State.ToString());
        }

        // HW.Features.PlcAccessControlConfigurationProvider : DeviceItemFeature (coverage/raw/V21.inventory.json), property
        // PlcAccessControlConfiguration : HW.PlcAccessControlConfiguration (Disabled 0, EnabledWithAccessControl 2,
        // EnabledWithAccessControlViaAccessLevel 3, ...AndCentralUser(s) 4-7 for FW 4.0+). Openness manual "Accessing PLC access control
        // configuration provider". [VERIFY] on a real CPU FW 3.1+: the service is offered by the CPU device item.
        public string GetAccessControl(DeviceItem cpu)
        {
            var svc = cpu.GetService<Siemens.Engineering.HW.Features.PlcAccessControlConfigurationProvider>();
            return svc == null ? null : StableName.Snake(svc.PlcAccessControlConfiguration.ToString());
        }

        /// <summary>Stable name of an Openness <c>UserType</c> (crates/tia-protocol USER_TYPE_*).</summary>
        internal static string UserTypeName(UserType t)
        {
            switch (t)
            {
                case UserType.None: return UserTypes.None;
                case UserType.AnonymousUser: return UserTypes.Anonymous;
                case UserType.GlobalUser: return UserTypes.Global;
                case UserType.ProjectUser: return UserTypes.Project;
                case UserType.SingleSignOnUser: return UserTypes.SingleSignOn;
                case UserType.PasswordOnly: return UserTypes.PasswordOnly;
                default: return StableName.Snake(t.ToString());
            }
        }

        /// <summary>The Openness <c>UserType</c> of a stable name (only the names tia-mcp answers).</summary>
        internal static UserType ToUserType(string name)
        {
            switch (name)
            {
                case UserTypes.None: return UserType.None;
                case UserTypes.Anonymous: return UserType.AnonymousUser;
                case UserTypes.Global: return UserType.GlobalUser;
                case UserTypes.Project: return UserType.ProjectUser;
                case UserTypes.PasswordOnly: return UserType.PasswordOnly;
                default: throw new ArgumentException("user type `" + name + "` is not answered by tia-mcp");
            }
        }

        // Verified on V21 2026-12-08 with PLCSIM Advanced 8.0: with no instance running, PN/IE offers "Siemens PLCSIM Virtual
        // Ethernet Adapter" (number 1, target "1 X1") but no PG/PC interface named "PLCSIM"; with a Softbus instance
        // powered on (helper process) TIA also offers "PLCSIM" (target "1 X1").
        /// <summary>
        /// Mode PN/IE; first target interface. PG/PC interface: device -> by name, address = ip. plcsim -> by the instance's
        /// communication interface: softbus -> exactly "PLCSIM"; tcpip -> "Siemens PLCSIM Virtual Ethernet Adapter" with
        /// address = the instance IP that is a configured CPU address (or the only configured CPU address while the instance
        /// has none yet); instance unknown -> "PLCSIM", else the first interface whose name contains PLCSIM.
        /// </summary>
        private static Selection Select(ConnectionConfiguration cfg, OnlineTarget target, IReadOnlyCollection<string> cpuAddresses, SimInstanceInfo plcsim)
        {
            var modes = cfg.Modes.Cast<ConfigurationMode>().ToList();
            var mode = modes.FirstOrDefault(m => string.Equals(m.Name, OnlineLimits.ModePnIe, StringComparison.OrdinalIgnoreCase))
                ?? throw new WorkerException(TiaCodes.NotFound, "the connection configuration offers no mode `" + OnlineLimits.ModePnIe + "`",
                    details: new JObject { ["modes"] = new JArray(modes.Select(m => m.Name)) });
            var pcs = mode.PcInterfaces.Cast<ConfigurationPcInterface>().ToList();
            var iface = target.IsPlcsim ? plcsim?.CommunicationInterface : null;
            var tcpip = iface == SimParams.Tcpip;
            var wanted = !target.IsPlcsim ? target.PcInterface : tcpip ? OnlineLimits.PlcsimVirtualAdapter : OnlineLimits.PlcsimPcInterface;
            var pc = pcs.FirstOrDefault(p => string.Equals(p.Name, wanted, StringComparison.OrdinalIgnoreCase));
            if (pc == null && tcpip)
                pc = pcs.FirstOrDefault(p => p.Name != null && p.Name.IndexOf("PLCSIM Virtual Ethernet", StringComparison.OrdinalIgnoreCase) >= 0);
            if (pc == null && target.IsPlcsim && plcsim == null)
                pc = pcs.FirstOrDefault(p => p.Name != null && p.Name.IndexOf(OnlineLimits.PlcsimPcInterface, StringComparison.OrdinalIgnoreCase) >= 0);
            if (pc == null)
                throw new WorkerException(TiaCodes.NotFound, "PG/PC interface `" + wanted + "` not found in mode `" + mode.Name + "`",
                    !target.IsPlcsim
                        ? "pass one of the PG/PC interfaces listed in details (online.configuration)"
                        : iface == SimParams.Softbus
                            ? "TIA Portal offers the PG/PC interface PLCSIM only while a Softbus instance runs: check the instance with sim.status"
                            : "install / enable PLCSIM Advanced and start the instance (sim.start) so that TIA Portal offers its PG/PC interface",
                    new JObject
                    {
                        ["pc_interfaces"] = new JArray(pcs.Select(p => p.Name + " (" + p.Number + ")")),
                        ["communication_interface"] = iface,
                    });
            var tis = pc.TargetInterfaces.Cast<ConfigurationTargetInterface>().ToList();
            var ti = tis.FirstOrDefault()
                ?? throw new WorkerException(TiaCodes.NotFound, "PG/PC interface `" + pc.Name + "` offers no target interface for this CPU");
            var sel = new Selection { Pc = pc, Target = ti };
            string ip = null;
            if (!target.IsPlcsim)
            {
                if (!cpuAddresses.Contains(target.Ip, StringComparer.Ordinal))
                    throw WorkerException.Validation("`" + target.Ip + "` is not a configured address of this CPU",
                        "use one of the node addresses listed by online.configuration",
                        new JObject { ["addresses"] = new JArray(cpuAddresses) });
                ip = target.Ip;
            }
            else if (tcpip)
            {
                ip = plcsim.Ip.FirstOrDefault(a => cpuAddresses.Contains(a, StringComparer.Ordinal));
                if (ip == null && plcsim.Ip.Count == 0 && cpuAddresses.Count == 1)
                    ip = cpuAddresses.First();
                if (ip == null)
                    throw WorkerException.Validation(
                        "the TCP/IP PLCSIM instance `" + plcsim.Name + "` has no address that is a configured address of this CPU",
                        "start the instance with ip = one of the CPU addresses (sim.start ip), or change the CPU address in the project",
                        new JObject { ["instance_ip"] = new JArray(plcsim.Ip), ["cpu_addresses"] = new JArray(cpuAddresses) });
            }
            // TCP/IP PLCSIM: the chosen ip is always a configured CPU address, so the target interface alone reaches it
            // (TIA connects to the configured address). On V21 + PLCSIM Advanced 8.0 (2026-12-08) an explicit address from
            // ConfigurationPcInterface.Addresses.Create(ip) made Download fail with "Connect to module ... failed" and
            // ApplyConfiguration(address) with "The configuration provided is invalid", although the instance answered
            // ping and port 102 at that address.
            sel.Ip = ip;
            if (ip != null && tcpip)
                return sel;
            if (ip != null)
                sel.Address = ti.Addresses.Cast<ConfigurationAddress>().FirstOrDefault(a => a.Address == ip)
                    ?? pc.Addresses.Find(ip)
                    ?? pc.Addresses.Create(ip);
            return sel;
        }

        // --------------------------------------------------------------------------------------------
        // Compare

        private static readonly HashSet<CompareResultState> Same = new HashSet<CompareResultState>
        {
            CompareResultState.ObjectsIdentical, CompareResultState.FolderContentsIdentical, CompareResultState.CompareIrrelevant,
        };

        public OnlineCompareResult Compare(PlcSoftware software, DeviceItem cpu, OnlineTarget target, IReadOnlyCollection<string> cpuAddresses,
            SimInstanceInfo plcsim, bool trustCertificate, bool interactivePassword)
        {
            var op = Services.Require(cpu.GetService<OnlineProvider>(), "the online service (OnlineProvider)");
            var conn = new Connection(op, target, cpuAddresses, plcsim, trustCertificate, interactivePassword, software.Name,
                "confronto offline/online del software PLC `" + software.Name + "` con " + target.Canonical);
            try
            {
                conn.GoOnline();
                var result = software.CompareToOnline();
                var root = result.RootElement;
                var r = new OnlineCompareResult
                {
                    State = StableName.Snake(root.ComparisonResult.ToString()),
                    Identical = root.ComparisonResult == CompareResultState.ObjectsIdentical ||
                                root.ComparisonResult == CompareResultState.FolderContentsIdentical,
                };
                Flatten(root, "", r, 0);
                return r;
            }
            finally
            {
                if (conn.WentOnline)
                {
                    try { op.GoOffline(); }
                    catch (Exception e) when (SessionState.IsOpenness(e)) { /* best effort */ }
                }
                conn.Dispose();
            }
        }

        /// <summary>ADR-0026: go online through the target and stay online (<c>OnlineProvider.GoOnline()</c>).</summary>
        public OnlineStateChangeResult GoOnline(PlcSoftware software, DeviceItem cpu, OnlineTarget target, IReadOnlyCollection<string> cpuAddresses,
            SimInstanceInfo plcsim, bool trustCertificate, bool interactivePassword)
        {
            var op = Services.Require(cpu.GetService<OnlineProvider>(), "the online service (OnlineProvider)");
            var before = ReadState(op);
            var r = new OnlineStateChangeResult { Plc = software.Name, PreviousState = SnakeOrNull(before) };
            if (before == OnlineState.Online)
            {
                r.OnlineState = "online";
                return r;
            }
            using (var conn = new Connection(op, target, cpuAddresses, plcsim, trustCertificate, interactivePassword, software.Name,
                       "collegamento online del software PLC `" + software.Name + "` con " + target.Canonical))
            {
                try
                {
                    conn.GoOnline();
                }
                catch (WorkerException)
                {
                    // GoOnline returned a state other than Online (TLS / password not answered, protected): leave no half-open connection.
                    if (conn.WentOnline)
                    {
                        try { op.GoOffline(); }
                        catch (Exception e) when (SessionState.IsOpenness(e)) { /* best effort */ }
                    }
                    throw;
                }
            }
            var after = ReadState(op);
            r.OnlineState = SnakeOrNull(after) ?? "unknown";
            r.Changed = after != before;
            return r;
        }

        /// <summary>ADR-0026: end the online connection with the CPU (<c>OnlineProvider.GoOffline()</c>), whoever opened it.</summary>
        public OnlineStateChangeResult GoOffline(string plc, DeviceItem cpu)
        {
            var op = Services.Require(cpu.GetService<OnlineProvider>(), "the online service (OnlineProvider)");
            var before = ReadState(op);
            var r = new OnlineStateChangeResult { Plc = plc, PreviousState = SnakeOrNull(before) };
            if (before == OnlineState.Offline)
            {
                r.OnlineState = "offline";
                return r;
            }
            try
            {
                op.GoOffline(); // Void GoOffline() (coverage/raw/V21.inventory.json)
            }
            catch (Exception e) when (SessionState.IsOpenness(e))
            {
                var why = (e.InnerException?.Message ?? e.Message).Split(new[] { (char)13, (char)10 }, StringSplitOptions.RemoveEmptyEntries).LastOrDefault();
                throw new WorkerException(TiaCodes.OpennessException, "cannot go offline from PLC `" + plc + "`: " + (why ?? "").Trim(),
                    "go offline in TIA Portal (Online > Go offline)", new JObject { ["online_state"] = SnakeOrNull(before) });
            }
            var after = ReadState(op);
            r.OnlineState = SnakeOrNull(after) ?? "unknown";
            r.Changed = after != before;
            return r;
        }

        private static string SnakeOrNull(OnlineState? s) => s.HasValue ? StableName.Snake(s.Value.ToString()) : null;

        /// <summary>
        /// Going online with a target (compare, go_online): applies the target to the online configuration, hooks the
        /// legitimation (TLS certificate, passwords) until disposed, and maps the failures of <c>GoOnline()</c>.
        /// </summary>
        private sealed class Connection : IDisposable
        {
            private readonly OnlineProvider _op;
            private readonly OnlineTarget _target;
            private readonly Passwords _passwords;
            private readonly OnlineConfigurationDelegate _legitimation;
            private string _refusedLegitimation;
            private TlsVerification _tlsSeen;

            public bool WentOnline { get; private set; }

            public Connection(OnlineProvider op, OnlineTarget target, IReadOnlyCollection<string> cpuAddresses, SimInstanceInfo plcsim,
                bool trustCertificate, bool interactivePassword, string plcName, string reason)
            {
                _op = op;
                _target = target;
                var sel = Select(op.Configuration, target, cpuAddresses, plcsim);
                var applied = sel.Address != null ? op.Configuration.ApplyConfiguration(sel.Address) : op.Configuration.ApplyConfiguration(sel.Target);
                if (!applied)
                    throw new WorkerException(TiaCodes.OpennessException, "TIA Portal rejected the connection configuration for " + target.Canonical);
                _passwords = new Passwords(interactivePassword, plcName + " (" + target.Canonical + ")", reason);
                _legitimation = Legitimation(target, plcsim, trustCertificate, _passwords, d =>
                {
                    if (d.Decision.StartsWith("refused", StringComparison.Ordinal) && _refusedLegitimation == null)
                        _refusedLegitimation = d.Kind + ": " + d.Decision;
                }, v => _tlsSeen = v);
                op.Configuration.OnlineLegitimation += _legitimation;
            }

            public void Dispose()
            {
                try { _op.Configuration.OnlineLegitimation -= _legitimation; }
                catch (Exception e) when (SessionState.IsOpenness(e)) { /* best effort */ }
                _passwords.Forget();
            }

            /// <summary>Go online unless already online; throws the mapped error when the target is not reached.</summary>
            public void GoOnline()
            {
                var op = _op;
                var target = _target;
                var passwords = _passwords;
                if (op.State != OnlineState.Online)
                {
                    OnlineState state;
                    try
                    {
                        state = op.GoOnline();
                    }
                    catch (Exception e) when (SessionState.IsOpenness(e) && _tlsSeen != null && !_tlsSeen.Trusted)
                    {
                        throw TlsRefusal(target, _tlsSeen);
                    }
                    catch (Exception e) when (SessionState.IsOpenness(e) && passwords.Unanswered != null)
                    {
                        throw PasswordRefusal(target, passwords.Unanswered);
                    }
                    catch (Exception e) when (SessionState.IsOpenness(e) && passwords.CredentialsEntered)
                    {
                        // Manual: with insufficient rights the online action fails with an exception after the callback returned.
                        passwords.MarkRejected();
                        throw PasswordRefusal(target, passwords.Report);
                    }
                    catch (Exception e) when (SessionState.IsOpenness(e))
                    {
                        // Verified 2026-12-08: no reachable partner -> EngineeringTargetInvocationException whose inner text says
                        // "Connection to device cannot be established ... The connection partner is not responding."
                        var why = passwords.Redact((e.InnerException?.Message ?? e.Message).Split(new[] { (char)13, (char)10 }, StringSplitOptions.RemoveEmptyEntries).Last().Trim());
                        throw new WorkerException(TiaCodes.OpennessException, "cannot go online to " + target.Canonical + ": " + why,
                            _refusedLegitimation != null
                                ? "the target asked for " + _refusedLegitimation
                                : target.IsPlcsim
                                ? "start the PLCSIM Advanced instance (sim.start) and download the PLC to it first"
                                : "check that the device is powered and reachable through the selected PG/PC interface",
                            new JObject { ["online_state"] = "not_reachable" }, retryable: true);
                    }
                    WentOnline = true;
                    if (state != OnlineState.Online && _tlsSeen != null && !_tlsSeen.Trusted)
                        throw TlsRefusal(target, _tlsSeen);
                    if (state != OnlineState.Online && passwords.Unanswered != null)
                        throw PasswordRefusal(target, passwords.Unanswered);
                    if (state != OnlineState.Online && passwords.CredentialsEntered)
                    {
                        passwords.MarkRejected();
                        throw PasswordRefusal(target, passwords.Report);
                    }
                    if (state != OnlineState.Online)
                        throw new WorkerException(TiaCodes.OpennessException,
                            "cannot go online to " + target.Canonical + ": state `" + StableName.Snake(state.ToString()) + "`",
                            state == OnlineState.Protected
                                ? "the PLC is protected: repeat with interactive_password:true (new token) so a person at this PC types the password in the tia-mcp dialog, or go online in TIA Portal"
                                : "check that the target runs and is reachable through the selected PG/PC interface",
                            new JObject { ["online_state"] = StableName.Snake(state.ToString()) });
                }
            }
        }

        private static void Flatten(CompareResultElement e, string prefix, OnlineCompareResult into, int depth)
        {
            if (e == null)
                return;
            if (depth > 32)
            {
                // Deeper elements are not read: say so instead of dropping them silently.
                foreach (CompareResultElement _ in e.Elements)
                {
                    into.Truncated = true;
                    break;
                }
                return;
            }
            foreach (CompareResultElement c in e.Elements)
            {
                var name = string.IsNullOrEmpty(c.LeftName) ? c.RightName : c.LeftName;
                var path = prefix.Length == 0 ? name : prefix + "/" + name;
                if (!Same.Contains(c.ComparisonResult))
                {
                    if (into.Differences.Count >= OnlineLimits.MaxItems)
                    {
                        into.Truncated = true;
                        return;
                    }
                    into.Differences.Add(new CompareElement
                    {
                        Path = path,
                        State = StableName.Snake(c.ComparisonResult.ToString()),
                        Left = string.IsNullOrEmpty(c.LeftName) ? null : c.LeftName,
                        Right = string.IsNullOrEmpty(c.RightName) ? null : c.RightName,
                        Detail = string.IsNullOrEmpty(c.DetailedInformation) ? null : c.DetailedInformation,
                    });
                }
                Flatten(c, path, into, depth + 1);
            }
        }

        // --------------------------------------------------------------------------------------------
        // Download

        public OnlineDownloadResult Download(DeviceItem cpu, OnlineDownloadParams p, IReadOnlyCollection<string> cpuAddresses,
            SimInstanceInfo plcsim)
        {
            var dp = Downloader(cpu);
            var sel = Select(dp.Configuration, p.Target, cpuAddresses, plcsim);
            var result = new OnlineDownloadResult { State = "not_run" };
            result.Decisions.Add(new DownloadDecision
            {
                Phase = "target",
                Kind = "ConnectionConfiguration",
                Decision = OnlineLimits.ModePnIe + " / " + sel.Pc.Name + " (" + sel.Pc.Number + ") / " + sel.Target.Name +
                           (sel.Address != null ? " / " + sel.Address.Address : sel.Ip != null ? " / " + sel.Ip + " (configured address)" : ""),
            });
            if (p.DryRun)
                return result;

            var options = DownloadOptions.None;
            if (p.Hardware)
                options |= DownloadOptions.Hardware;
            if (p.Software)
                options |= DownloadOptions.Software;
            var passwords = new Passwords(p.InteractivePassword, p.Plc + " (" + p.Target.Canonical + ")",
                "download (" + (p.Hardware && p.Software ? "hardware e software" : p.Hardware ? "hardware" : "software") + ") del PLC `" +
                p.Plc + "` su " + p.Target.Canonical);
            DownloadConfigurationDelegate pre = c => Decide("pre", c, p, result, passwords);
            DownloadConfigurationDelegate post = c => Decide("post", c, p, result, passwords);
            DownloadResult r;
            // The TLS callback runs right before the decision of the same configuration is recorded.
            TlsVerification currentTls = null;
            // ADR-0023 amendment 2026-12-11 (field report 2026-12-10, V21 + PLCSIM Advanced, CPU with user management): TIA loaded the
            // hardware, then asked for user credentials while loading the software. A legitimation question that comes AFTER the
            // pre-download checks were answered means the transfer had started: a failure from then on can leave a partial load.
            var preAnswered = false;
            string legitimationDuringTransfer = null;
            var legitimation = Legitimation(p.Target, plcsim, p.TrustCertificate, passwords, d =>
            {
                var tls = currentTls;
                currentTls = null;
                if (preAnswered && !(d.Kind ?? "").StartsWith("Tls", StringComparison.Ordinal) && legitimationDuringTransfer == null)
                    legitimationDuringTransfer = d.Kind;
                if (d.Decision.StartsWith("refused", StringComparison.Ordinal) && result.Refused == null)
                    result.Refused = tls != null && !tls.Trusted
                        ? "the target asks to trust its TLS certificate (TlsVerificationConfiguration) and it was not confirmed: " +
                          "repeat with trust_certificate:true if this certificate is trusted"
                        : "the target asks for " + d.Kind + " (" + d.Decision + ")";
                AddDecision(result, d);
            }, v => result.TlsVerification = currentTls = v);
            DownloadConfigurationDelegate preTracked = c =>
            {
                pre(c);
                // Answered without a refusal so far: TIA goes on with the transfer after the last pre question.
                preAnswered = result.Refused == null;
            };
            // ADR-0026: TIA refuses block exports online. Whether TIA leaves the project online after a download is not verified (V21 +
            // PLCSIM Advanced, T4 2026-12-10: it was offline afterwards); if it does and the project was offline before, go offline again.
            var op = cpu.GetService<OnlineProvider>();
            var wasOnline = op != null && ReadState(op) == OnlineState.Online;
            dp.Configuration.OnlineLegitimation += legitimation;
            try
            {
                r = sel.Address != null
                    ? dp.Download(sel.Target, sel.Address, preTracked, post, options)
                    : dp.Download(sel.Target, preTracked, post, options);
            }
            catch (Exception e) when (SessionState.IsOpenness(e) &&
                                      (result.Refused != null || passwords.Asked || legitimationDuringTransfer != null || preAnswered))
            {
                // A refused question, credentials TIA did not accept, or a failure after the transfer had started: the result says
                // what happened instead of a bare exception (decisions, question, partial load).
                result.State = "error";
                result.Errors = 1;
                result.Messages.Add(new DownloadMessage { State = "error", Message = passwords.Redact(e.Message) });
                if (passwords.CredentialsEntered && result.Refused == null)
                {
                    passwords.MarkRejected();
                    result.Refused = "the target did not accept the user credentials entered by the person: " + Passwords.Describe(PasswordOutcomes.Rejected);
                }
                result.Password = passwords.Report;
                if (legitimationDuringTransfer != null || (preAnswered && result.Refused == null) || passwords.CredentialsEntered && preAnswered)
                    result.Interrupted = Interruption(p, legitimationDuringTransfer);
                return Scrub(result, passwords);
            }
            finally
            {
                try { dp.Configuration.OnlineLegitimation -= legitimation; }
                catch (Exception e) when (SessionState.IsOpenness(e)) { /* best effort */ }
                RestoreOffline(op, wasOnline, result);
            }
            result.Password = passwords.Report;
            result.State = StableName.Snake(r.State.ToString());
            result.Errors = (uint)Math.Max(0, r.ErrorCount);
            result.Warnings = (uint)Math.Max(0, r.WarningCount);
            Flatten(r.Messages, result, 0);
            result.Downloaded = result.Refused == null && r.State != DownloadResultState.Error && r.ErrorCount == 0;
            if (!result.Downloaded && (legitimationDuringTransfer != null || (preAnswered && r.State == DownloadResultState.Error)))
                result.Interrupted = Interruption(p, legitimationDuringTransfer);
            return Scrub(result, passwords);
        }

        /// <summary>Removes every user name entered in this call from TIA's texts in the result, then forgets the names.</summary>
        private static OnlineDownloadResult Scrub(OnlineDownloadResult result, Passwords passwords)
        {
            foreach (var m in result.Messages)
                m.Message = passwords.Redact(m.Message);
            foreach (var d in result.Decisions)
            {
                d.Message = passwords.Redact(d.Message);
                d.Decision = passwords.Redact(d.Decision);
            }
            result.Refused = passwords.Redact(result.Refused);
            passwords.Forget();
            return result;
        }

        /// <summary>
        /// What a download that failed after the transfer had started left on the CPU. Openness reports no per-part status, so a
        /// requested part is <c>unknown</c> (never guessed); the CPU state is filled in by the handler (PLCSIM: sim.status).
        /// </summary>
        private static DownloadInterruption Interruption(OnlineDownloadParams p, string legitimationKind) => new DownloadInterruption
        {
            Stage = legitimationKind != null ? DownloadInterruption.StageLegitimation : DownloadInterruption.StageTransfer,
            Hardware = p.Hardware ? DownloadInterruption.Unknown : DownloadInterruption.NotRequested,
            Software = p.Software ? DownloadInterruption.Unknown : DownloadInterruption.NotRequested,
            Reason = legitimationKind != null
                ? "TIA Portal asked for " + (legitimationKind == UserTypes.Kind ? "user credentials" : legitimationKind) +
                  " after the pre-download checks had been answered, i.e. while it was loading the CPU, and the download did not complete" +
                  (p.Hardware && p.Software ? " (TIA loads the hardware configuration first: it may be loaded while the software is not, or only partly)" : "")
                : "the download failed after the pre-download checks had been answered, i.e. while TIA Portal was loading the CPU",
        };

        /// <summary>Kind of the download decision that records the online state after the download (ADR-0026).</summary>
        internal const string OnlineStateDecisionKind = "OnlineProvider";

        private static OnlineState? ReadState(OnlineProvider op)
        {
            try { return op.State; }
            catch (Exception e) when (SessionState.IsOpenness(e)) { return null; }
        }

        /// <summary>
        /// ADR-0026: the project was not online with the CPU before the download and is online now -> <c>GoOffline()</c>
        /// (TIA refuses block exports online). A CPU that was online before (a person went online in TIA Portal) is left
        /// online. The outcome is recorded as decision <c>post / OnlineProvider</c>. Never throws.
        /// </summary>
        private static void RestoreOffline(OnlineProvider op, bool wasOnline, OnlineDownloadResult result)
        {
            if (op == null)
                return;
            var now = ReadState(op);
            if (now != OnlineState.Online)
                return;
            string decision;
            if (wasOnline)
            {
                decision = "kept online (the project was online with the CPU before the download)";
            }
            else
            {
                try
                {
                    op.GoOffline(); // Void GoOffline() (coverage/raw/V21.inventory.json)
                    var after = ReadState(op);
                    decision = after == OnlineState.Offline
                        ? "went offline (the project was offline before the download)"
                        : "GoOffline left the state `" + (after.HasValue ? StableName.Snake(after.Value.ToString()) : "unknown") + "`";
                }
                catch (Exception e) when (SessionState.IsOpenness(e))
                {
                    decision = "GoOffline failed: " + e.Message.Split(new[] { (char)13, (char)10 }, StringSplitOptions.RemoveEmptyEntries).FirstOrDefault();
                }
            }
            AddDecision(result, new DownloadDecision
            {
                Phase = "post",
                Kind = OnlineStateDecisionKind,
                Message = "the project is online with the CPU after the download",
                Decision = decision,
            });
        }

        private static void Flatten(DownloadResultMessageComposition messages, OnlineDownloadResult into, int depth)
        {
            if (messages == null)
                return;
            if (depth > 16)
            {
                // Deeper messages are not read: say so instead of dropping them silently.
                foreach (DownloadResultMessage _ in messages)
                {
                    into.Truncated = true;
                    break;
                }
                return;
            }
            foreach (DownloadResultMessage m in messages)
            {
                if (into.Messages.Count >= OnlineLimits.MaxItems)
                {
                    into.Truncated = true;
                    return;
                }
                if (!string.IsNullOrWhiteSpace(m.Message))
                    into.Messages.Add(new DownloadMessage { State = StableName.Snake(m.State.ToString()), Message = m.Message });
                Flatten(m.Messages, into, depth + 1);
            }
        }

        /// <summary>
        /// Answers one download configuration conservatively (section 6.3) and records it. A password only from a person
        /// in the tia-mcp dialog with interactive_password (ADR-0023), never from the agent; a CPU stop only with stop_cpu;
        /// check boxes that change firmware or delete web applications stay unchecked.
        /// </summary>
        private static void Decide(string phase, DownloadConfiguration c, OnlineDownloadParams p, OnlineDownloadResult result, Passwords passwords)
        {
            var d = new DownloadDecision { Phase = phase, Kind = c.GetType().Name };
            try
            {
                d.Message = string.IsNullOrEmpty(c.Message) ? null : c.Message;
                switch (c)
                {
                    case DownloadPasswordConfiguration pw:
                        d.Decision = passwords.Answer(d.Kind, phase, d.Message, s => pw.SetPassword(s));
                        if (d.Decision.StartsWith("refused", StringComparison.Ordinal) && result.Refused == null)
                            result.Refused = "the target asks for a password (" + d.Kind + ") and none was entered: " + d.Decision.Substring(9);
                        break;
                    case StopModules stop:
                        if (p.StopCpu)
                        {
                            stop.CurrentSelection = StopModulesSelections.StopAll;
                            d.Decision = nameof(StopModulesSelections.StopAll);
                        }
                        else
                        {
                            d.Decision = "refused: the download needs the CPU stopped (stop_cpu is false)";
                            if (result.Refused == null)
                                result.Refused = "the download needs the CPU stopped: repeat with stop_cpu:true";
                        }
                        break;
                    case StartModules start:
                        start.CurrentSelection = p.StartCpu ? StartModulesSelections.StartModule : StartModulesSelections.NoAction;
                        d.Decision = start.CurrentSelection.ToString();
                        break;
                    case TargetForSoftware tfs:
                        tfs.CurrentSelection = p.Target.IsPlcsim ? TargetForSoftwareSelections.PlcSimulationAdvanced : TargetForSoftwareSelections.CPU;
                        d.Decision = tfs.CurrentSelection.ToString();
                        break;
                    case DowngradeTargetDevice _:
                    case UpgradeTargetDevice _:
                    case DeleteWebApplication _:
                        d.Decision = "not checked: changes the device firmware or deletes web applications";
                        break;
                    case DownloadCheckConfiguration check:
                        check.Checked = true;
                        d.Decision = "checked";
                        break;
                    case DownloadSelectionConfiguration sel:
                        d.Decision = SelectNotNoAction(sel);
                        break;
                    default:
                        d.Decision = "left as is";
                        break;
                }
            }
            catch (Exception e) when (SessionState.IsOpenness(e) || e is System.Reflection.TargetInvocationException || e is ArgumentException)
            {
                d.Decision = "error: " + e.Message;
            }
            if (result.Decisions.Count < OnlineLimits.MaxItems)
                result.Decisions.Add(d);
            else
                result.Truncated = true;
        }

        private static void AddDecision(OnlineDownloadResult result, DownloadDecision d)
        {
            if (result.Decisions.Count < OnlineLimits.MaxItems)
                result.Decisions.Add(d);
            else
                result.Truncated = true;
        }

        /// <summary>
        /// Handler for <c>ConnectionConfiguration.OnlineLegitimation</c> (raised when TIA connects to the target). Verified on
        /// V21 2026-12-08: going online / downloading to a PLCSIM Advanced 8.0 instance failed with "The device is not
        /// trusted. Please check the certificate." until the device certificate is answered here.
        /// <list type="bullet">
        /// <item><c>TlsVerificationConfiguration</c>: <c>Trusted</c> automatically for a plcsim target whose instance this
        /// worker registered itself (sim.status <c>owned</c>: a local simulation tia-mcp created); for any other target
        /// <c>Trusted</c> only with <c>trust_certificate:true</c> (an explicit confirmation the server binds to the
        /// one-time token, ADR-0016); otherwise left untrusted and recorded as refused (<c>confirmation_required</c>), with
        /// the certificate reported so a human can decide.</item>
        /// <item>Password configurations (<c>OnlinePasswordConfiguration</c>) and user credentials of a PLC with user management
        /// (<c>OnlineAuthenticationConfiguration</c>: the person picks one of the offered user types and types user name +
        /// password, amendment 2026-12-11): answered only by a person in the tia-mcp dialog with interactive_password (ADR-0023),
        /// whatever <c>trust_certificate</c> says; single sign-on is never answered (unsupported).</item>
        /// </list>
        /// </summary>
        private static OnlineConfigurationDelegate Legitimation(OnlineTarget target, SimInstanceInfo plcsim, bool trustCertificate,
            Passwords passwords, Action<DownloadDecision> record, Action<TlsVerification> tlsSeen) =>
            c =>
            {
                var d = new DownloadDecision { Phase = "legitimation", Kind = c?.GetType().Name ?? "null" };
                try
                {
                    if (c is TlsVerificationConfiguration tls)
                    {
                        var v = DescribeTls(tls);
                        d.Message = v.VerificationInfo;
                        tlsSeen(v);
                        if (target.IsPlcsim && plcsim != null && plcsim.Owned)
                        {
                            tls.CurrentSelection = TlsVerificationConfigurationSelection.Trusted;
                            v.Trusted = true;
                            v.Decision = TlsDecisions.TrustedOwnedPlcsim;
                            d.Decision = "Trusted: certificate of the PLCSIM Advanced instance `" + plcsim.Name + "` created by this worker";
                        }
                        else if (trustCertificate)
                        {
                            tls.CurrentSelection = TlsVerificationConfigurationSelection.Trusted;
                            v.Trusted = true;
                            v.Decision = TlsDecisions.TrustedOnConfirmation;
                            d.Decision = "Trusted on explicit confirmation (trust_certificate:true)";
                        }
                        else
                        {
                            d.Decision = "refused: the certificate needs an explicit confirmation (trust_certificate:true)";
                        }
                    }
                    else if (c is OnlinePasswordConfiguration opw)
                    {
                        d.Decision = passwords.Answer(d.Kind, "legitimation", null, s => opw.SetPassword(s));
                    }
                    else if (c is OnlineAuthenticationConfiguration auth)
                    {
                        // ADR-0023 amendment 2026-12-11 (manual "Supporting UMAC on PLC device"): a PLC with user management asks
                        // here. The person picks one of the offered user types in the tia-mcp dialog and types user name +
                        // password; OnlineCredentials.Type / Name / SetPassword take them, TIA legitimates after this callback
                        // returns (insufficient rights: the online action fails with an exception). [VERIFY] on a real target.
                        var offered = new List<string>();
                        try
                        {
                            foreach (var a in auth.GetSupportedAuthenticationTypes())
                            {
                                var n = a == null ? null : UserTypeName(a.CurrentUserType);
                                if (n != null && !offered.Contains(n))
                                    offered.Add(n);
                            }
                        }
                        catch (Exception e) when (SessionState.IsOpenness(e) || e is InvalidOperationException) { }
                        var creds = auth.OnlineCredentials;
                        d.Message = "user types offered by the PLC: " + (offered.Count == 0 ? "(none)" : string.Join(", ", offered)) +
                                    (SafeSecure(auth) ? "; secure communication (TLS)" : "");
                        d.Decision = passwords.AnswerCredentials(d.Kind, "legitimation", offered, (type, name, pw) =>
                        {
                            creds.Type = ToUserType(type);
                            if (name != null)
                                creds.Name = name;
                            if (pw != null)
                                creds.SetPassword(pw);
                        }, creds != null);
                    }
                    else
                    {
                        d.Decision = "refused: tia-mcp does not answer this kind of question (" + d.Kind + ")";
                    }
                }
                catch (Exception e) when (SessionState.IsOpenness(e) || e is ArgumentException || e is InvalidOperationException)
                {
                    d.Decision = "refused: error while answering (" + passwords.Redact(e.Message) + ")";
                }
                record(d);
            };

        private static bool SafeSecure(OnlineAuthenticationConfiguration auth)
        {
            try { return auth.IsSecureCommunication; }
            catch (Exception e) when (SessionState.IsOpenness(e) || e is InvalidOperationException) { return false; }
        }

        /// <summary>
        /// Reads the certificate question: <c>PlcName</c>, <c>VerificationInfo</c> (at most 500 characters) and up to 5
        /// <c>Certificates[].Certificate</c> (X509: subject, issuer, thumbprint, serial number, validity in UTC). Members
        /// from coverage/raw/V21.inventory.json; every read is best effort. Decision starts as confirmation_required.
        /// </summary>
        private static TlsVerification DescribeTls(TlsVerificationConfiguration tls)
        {
            var v = new TlsVerification { Trusted = false, Decision = TlsDecisions.ConfirmationRequired };
            try { v.PlcName = NullIfEmpty(tls.PlcName); }
            catch (Exception e) when (SessionState.IsOpenness(e) || e is InvalidOperationException) { }
            try
            {
                var info = tls.VerificationInfo;
                v.VerificationInfo = string.IsNullOrEmpty(info) ? null : (info.Length > 500 ? info.Substring(0, 500) + "..." : info);
            }
            catch (Exception e) when (SessionState.IsOpenness(e) || e is InvalidOperationException) { }
            try
            {
                foreach (VerificationCertificate vc in tls.Certificates)
                {
                    if (v.Certificates.Count >= 5)
                        break;
                    var x = vc?.Certificate;
                    if (x == null)
                        continue;
                    v.Certificates.Add(new TlsCertificateInfo
                    {
                        Subject = NullIfEmpty(x.Subject),
                        Issuer = NullIfEmpty(x.Issuer),
                        Thumbprint = NullIfEmpty(x.Thumbprint),
                        SerialNumber = NullIfEmpty(x.SerialNumber),
                        NotBefore = x.NotBefore.ToUniversalTime().ToString("yyyy-MM-dd'T'HH:mm:ss'Z'", System.Globalization.CultureInfo.InvariantCulture),
                        NotAfter = x.NotAfter.ToUniversalTime().ToString("yyyy-MM-dd'T'HH:mm:ss'Z'", System.Globalization.CultureInfo.InvariantCulture),
                    });
                }
            }
            catch (Exception e) when (SessionState.IsOpenness(e) || e is InvalidOperationException ||
                                      e is System.Security.Cryptography.CryptographicException) { }
            return v;
        }

        private static string NullIfEmpty(string s) => string.IsNullOrEmpty(s) ? null : s;

        /// <summary>CONFIRMATION_REQUIRED of a compare whose target certificate was not confirmed (details.tls_verification).</summary>
        private static WorkerException TlsRefusal(OnlineTarget target, TlsVerification v) =>
            new WorkerException(TiaCodes.ConfirmationRequired,
                target.Canonical + " asks to trust its TLS certificate; it was not confirmed (trust_certificate is false)",
                "if this certificate is trusted, repeat with trust_certificate:true (the server asks for a new token)",
                new JObject { ["tls_verification"] = JObject.FromObject(v) });

        /// <summary>PASSWORD_REQUIRED / PASSWORD_CANCELLED of a compare whose password question stayed unanswered (details.password).</summary>
        private static WorkerException PasswordRefusal(OnlineTarget target, PasswordRequest r) =>
            new WorkerException(PasswordOutcomes.ErrorCode(r.Outcome) ?? TiaCodes.PasswordRequired,
                target.Canonical + (r.Kind == UserTypes.Kind ? " asks for user credentials (user management of the PLC)" : " asks for a password (" + r.Kind + ")") +
                (r.Outcome == PasswordOutcomes.Rejected ? ": " : " and none was entered: ") + Passwords.Describe(r.Outcome),
                Passwords.Hint(r.Outcome),
                new JObject { ["password"] = JObject.FromObject(r) });

        /// <summary>
        /// ADR-0023: the password questions of one call. Without interactive_password a question stays unanswered
        /// (<c>required</c>); with it the person at the PC is asked in the tia-mcp dialog (at most
        /// <see cref="PasswordOutcomes.MaxPrompts"/> times per call), the typed SecureString goes straight to the Openness
        /// setter and is disposed. Only kind and outcome are kept.
        /// </summary>
        private sealed class Passwords
        {
            private readonly bool _interactive;
            private readonly string _device;
            private readonly string _reason;
            private uint _prompts;
            private PasswordRequest _last;

            public Passwords(bool interactive, string device, string reason)
            {
                _interactive = interactive;
                _device = device;
                _reason = reason;
            }

            /// <summary>The first question that stayed unanswered (null when every question was answered).</summary>
            public PasswordRequest Unanswered { get; private set; }

            /// <summary>What the result reports: the first unanswered question, else the last one, else null.</summary>
            public PasswordRequest Report => Unanswered ?? _last;

            /// <summary>Answers one question; returns the decision text (<c>refused: ...</c> unless entered).</summary>
            public string Answer(string kind, string phase, string tiaMessage, Action<SecureString> set, bool supported = true)
            {
                string outcome;
                if (!supported)
                    outcome = PasswordOutcomes.Unsupported;
                else if (!_interactive)
                    outcome = PasswordOutcomes.Required;
                else if (_prompts >= PasswordOutcomes.MaxPrompts)
                    outcome = PasswordOutcomes.TooManyAttempts;
                else
                {
                    _prompts++;
                    using (var a = PasswordPrompt.Ask(new PasswordPromptRequest
                    {
                        Device = _device,
                        Kind = kind,
                        Reason = _reason,
                        TiaMessage = tiaMessage,
                        Attempt = (int)_prompts,
                    }))
                    {
                        outcome = a.Outcome;
                        if (outcome == PasswordOutcomes.Entered)
                        {
                            try
                            {
                                set(a.Password);
                            }
                            catch (Exception e) when (SessionState.IsOpenness(e) || e is ArgumentException || e is InvalidOperationException)
                            {
                                Record(kind, phase, PasswordOutcomes.Required);
                                return "refused: TIA Portal did not take the password (" + e.GetType().Name + ")";
                            }
                        }
                    }
                }
                Record(kind, phase, outcome);
                return outcome == PasswordOutcomes.Entered
                    ? "password typed by a person in the tia-mcp dialog and handed to TIA Portal (the value never leaves the worker)"
                    : "refused: " + Describe(outcome);
            }

            /// <summary>
            /// ADR-0023 amendment 2026-12-11: user credentials of a PLC with user management (<c>OnlineAuthenticationConfiguration</c>).
            /// The person picks one of the <paramref name="offered"/> user types and types user name + password in the tia-mcp
            /// dialog; <paramref name="set"/> gets (type, name or null, password or null). Single sign-on alone: unsupported
            /// (no dialog). The user name stays in this object for the call only (to redact it from TIA's texts), is never
            /// logged and never returned; the result carries only the chosen user type and the offered types.
            /// </summary>
            public string AnswerCredentials(string kind, string phase, List<string> offered, Action<string, string, SecureString> set, bool supported)
            {
                string outcome;
                string chosen = null;
                if (!supported || !offered.Any(UserTypes.Supported))
                    outcome = PasswordOutcomes.Unsupported;
                else if (!_interactive)
                    outcome = PasswordOutcomes.Required;
                else if (_prompts >= PasswordOutcomes.MaxPrompts)
                    outcome = PasswordOutcomes.TooManyAttempts;
                else
                {
                    _prompts++;
                    using (var a = PasswordPrompt.Ask(new PasswordPromptRequest
                    {
                        Device = _device,
                        Kind = kind,
                        Reason = _reason,
                        Attempt = (int)_prompts,
                        OfferedUserTypes = offered.ToArray(),
                    }))
                    {
                        outcome = a.Outcome;
                        if (outcome == PasswordOutcomes.Entered)
                        {
                            chosen = a.UserType;
                            if (!string.IsNullOrEmpty(a.UserName) && !_names.Contains(a.UserName))
                                _names.Add(a.UserName);
                            try
                            {
                                set(a.UserType, a.UserName, a.Password);
                                CredentialsEntered = true;
                            }
                            catch (Exception e) when (SessionState.IsOpenness(e) || e is ArgumentException || e is InvalidOperationException)
                            {
                                Record(kind, phase, PasswordOutcomes.Required, chosen, offered);
                                return "refused: TIA Portal did not take the credentials (" + e.GetType().Name + ")";
                            }
                        }
                    }
                }
                Record(kind, phase, outcome, chosen, offered);
                return outcome == PasswordOutcomes.Entered
                    ? "user credentials (user type " + chosen + ") entered by a person in the tia-mcp dialog and handed to TIA Portal (user name and password never leave the worker)"
                    : "refused: " + Describe(outcome);
            }

            /// <summary>True once a person entered credentials in this call (a later failure of the connection = rejected).</summary>
            public bool CredentialsEntered { get; private set; }

            /// <summary>A question (password or credentials) was asked in this call.</summary>
            public bool Asked => _last != null;

            /// <summary>The credentials the person entered were not accepted (the connection / download failed afterwards).</summary>
            public void MarkRejected()
            {
                if (!CredentialsEntered || _last == null || _last.Kind != UserTypes.Kind)
                    return;
                if (Unanswered == null || Unanswered == _last)
                {
                    _last.Outcome = PasswordOutcomes.Rejected;
                    Unanswered = _last;
                }
            }

            private readonly List<string> _names = new List<string>();

            /// <summary>A TIA text with every user name entered in this call replaced by <c>&lt;user&gt;</c> (TIA may quote the
            /// user in its errors; the name is never logged nor returned).</summary>
            public string Redact(string text)
            {
                if (string.IsNullOrEmpty(text) || _names.Count == 0)
                    return text;
                foreach (var n in _names)
                    text = System.Text.RegularExpressions.Regex.Replace(text,
                        @"(?<![\p{L}\p{N}_])" + System.Text.RegularExpressions.Regex.Escape(n) + @"(?![\p{L}\p{N}_])", "<user>",
                        System.Text.RegularExpressions.RegexOptions.IgnoreCase | System.Text.RegularExpressions.RegexOptions.CultureInvariant);
                return text;
            }

            /// <summary>Forget the user names (end of the call).</summary>
            public void Forget() => _names.Clear();

            private void Record(string kind, string phase, string outcome, string userType = null, List<string> offered = null)
            {
                _last = new PasswordRequest { Kind = kind, Phase = phase, Outcome = outcome, Prompts = _prompts, UserType = userType };
                if (offered != null)
                    _last.Offered = new List<string>(offered);
                if (outcome != PasswordOutcomes.Entered && Unanswered == null)
                    Unanswered = _last;
                if (Unanswered != null)
                    Unanswered.Prompts = _prompts;
            }

            public static string Describe(string outcome)
            {
                switch (outcome)
                {
                    case PasswordOutcomes.Required: return "interactive_password is false, so no person was asked";
                    case PasswordOutcomes.Cancelled: return "the person cancelled the tia-mcp password dialog";
                    case PasswordOutcomes.TimedOut: return "nobody answered the tia-mcp password dialog within " + (PasswordOutcomes.DialogTimeoutSeconds / 60) + " minutes";
                    case PasswordOutcomes.NoDesktop: return "the tia-mcp password dialog cannot be shown (no interactive desktop)";
                    case PasswordOutcomes.TooManyAttempts: return "TIA Portal asked again after " + PasswordOutcomes.MaxPrompts + " password dialogs";
                    case PasswordOutcomes.Unsupported: return "TIA Portal asked for a kind of legitimation tia-mcp does not answer (e.g. single sign-on only)";
                    case PasswordOutcomes.Rejected: return "the credentials the person entered were not accepted (wrong user name / password, or the user lacks the rights the operation needs)";
                    default: return outcome;
                }
            }

            public static string Hint(string outcome)
            {
                switch (outcome)
                {
                    case PasswordOutcomes.Required:
                        return "repeat with interactive_password:true and a new token: a person at this PC types the password in the tia-mcp dialog (never the agent); or do it in TIA Portal";
                    case PasswordOutcomes.Cancelled:
                    case PasswordOutcomes.TimedOut:
                        return "repeat (new token) when a person at this PC can type the password, or do it in TIA Portal";
                    case PasswordOutcomes.TooManyAttempts:
                        return "the password was not accepted: check it, then repeat (new token)";
                    case PasswordOutcomes.Rejected:
                        return "ask the person to check user name, password and the user's rights on this PLC (user management in TIA Portal), then repeat (new token)";
                    default:
                        return "do it in TIA Portal";
                }
            }
        }

        /// <summary>Keeps a selection that is not NoAction, else picks the first enum member that is not NoAction.</summary>
        private static string SelectNotNoAction(DownloadSelectionConfiguration sel)
        {
            var prop = sel.GetType().GetProperty("CurrentSelection");
            if (prop == null || !prop.PropertyType.IsEnum)
                return "left as is (no CurrentSelection)";
            var current = prop.GetValue(sel);
            if (current != null && current.ToString() != "NoAction")
                return "kept " + current;
            foreach (var v in Enum.GetValues(prop.PropertyType))
            {
                if (v.ToString() == "NoAction")
                    continue;
                if (!prop.CanWrite)
                    return "left as is (read only)";
                prop.SetValue(sel, v);
                return v.ToString();
            }
            return "left: NoAction";
        }
    }
}
#endif
