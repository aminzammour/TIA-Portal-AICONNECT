#if TIA_V21
using System.Collections.Generic;
using System.IO;
using Siemens.Engineering;
using Siemens.Engineering.Cax;
using Siemens.Engineering.HW;
using Siemens.Engineering.HW.Features;
using Newtonsoft.Json.Linq;
using Tia.Worker.Common;

// V21 implementation of IHardwareAccess (docs/worker-protocol.md section 6.2). Members checked against
// coverage/raw/V21.inventory.json: HardwareCatalog.Find(String) / Find(String, String) -> IList<CatalogEntry>;
// CaxProvider.Export(Device|ProjectBase, FileInfo, FileInfo) -> Boolean; CaxProvider.Import(FileInfo, FileInfo,
// CaxImportOptions) -> Boolean. CAx is a service of the project (project.GetService<CaxProvider>()).
namespace Tia.Worker.Handlers.Compat.V21
{
    internal sealed class HardwareAccessV21 : IHardwareAccess
    {
        public IReadOnlyList<CatalogEntryData> FindInCatalog(TiaPortal portal, string filter, string compatibleWith)
        {
            var catalog = Services.Require(portal.HardwareCatalog, "the hardware catalog");
            var found = string.IsNullOrEmpty(compatibleWith) ? catalog.Find(filter) : catalog.Find(filter, compatibleWith);
            var list = new List<CatalogEntryData>();
            if (found == null)
                return list;
            foreach (var e in found)
            {
                list.Add(new CatalogEntryData
                {
                    TypeIdentifier = e.TypeIdentifier,
                    ArticleNumber = e.ArticleNumber,
                    TypeName = e.TypeName,
                    Version = e.Version,
                    Description = e.Description,
                    CatalogPath = e.CatalogPath,
                });
            }
            return list;
        }

        private static CaxProvider Cax(Project project) =>
            Services.Require(project.GetService<CaxProvider>(), "the CAx (AML) service");

        public CaxOutcome ExportAml(Project project, Device device, string file, string logFile)
        {
            var cax = Cax(project);
            var ok = device != null
                ? cax.Export(device, new FileInfo(file), new FileInfo(logFile))
                : cax.Export(project, new FileInfo(file), new FileInfo(logFile));
            return new CaxOutcome { Succeeded = ok, LogFile = logFile };
        }

        public CaxOutcome ImportAml(Project project, string file, string logFile, string mode)
        {
            CaxImportOptions options;
            switch (mode)
            {
                case AmlImportModes.OverwriteTiaDevice: options = CaxImportOptions.OverwriteTiaDevice; break;
                case AmlImportModes.MoveToParkingLot: options = CaxImportOptions.MoveToParkingLot; break;
                default: options = CaxImportOptions.RetainTiaDevice; break;
            }
            var ok = Cax(project).Import(new FileInfo(file), new FileInfo(logFile), options);
            return new CaxOutcome { Succeeded = ok, LogFile = logFile };
        }

        // ADR-0023. Members from coverage/raw/V21.inventory.json: PlcMasterSecretConfigurator (service of the CPU device item)
        // .MasterSecretConfiguration (None / WithPassword / WithoutPassword / WithPasswordAllDataProtection), .Protect(SecureString),
        // .ProtectAllPlcConfigurationWithPassword(SecureString). Changing an existing password (ChangePassword needs the old one
        // too) is left to TIA Portal.
        public HwProtectPlcConfigResult ProtectPlcConfiguration(DeviceItem cpu, HwProtectPlcConfigParams p)
        {
            var svc = cpu.GetService<PlcMasterSecretConfigurator>()
                ?? throw new WorkerException(TiaCodes.UnsupportedByApi,
                    "`" + p.Path + "` offers no PlcMasterSecretConfigurator (not a CPU, or its firmware has no protection of confidential PLC configuration data)",
                    "pass the CPU device item (tia_hw describe lists its services); CPUs with older firmware have no such protection");
            var before = svc.MasterSecretConfiguration;
            var r = new HwProtectPlcConfigResult { Path = p.Path, Before = StableName.Snake(before.ToString()) };
            if (p.DryRun)
            {
                r.After = r.Before;
                return r;
            }
            if (before == MasterSecretConfiguration.WithPassword || before == MasterSecretConfiguration.WithPasswordAllDataProtection)
                throw new WorkerException(TiaCodes.ValidationFailed,
                    "the PLC configuration data of `" + p.Path + "` is already protected with a password (" + r.Before + ")",
                    "tia-mcp does not change an existing password (it would need the old one): change it in TIA Portal",
                    new JObject { ["before"] = r.Before });
            var request = new PasswordRequest { Kind = "PlcMasterSecretConfigurator", Phase = "protect", Outcome = PasswordOutcomes.Required };
            if (!p.InteractivePassword)
                throw Refusal(p, request);
            request.Prompts = 1;
            using (var a = PasswordPrompt.Ask(new PasswordPromptRequest
            {
                Device = cpu.Name + " (" + p.Path + ")",
                Kind = request.Kind,
                Reason = p.Scope == HwProtectPlcConfigParams.ScopeAll
                    ? "protect ALL configuration data of the PLC in the project with a new password"
                    : "protect the confidential PLC configuration data in the project with a new password",
                NewPassword = true,
            }))
            {
                request.Outcome = a.Outcome;
                if (a.Outcome != PasswordOutcomes.Entered)
                    throw Refusal(p, request);
                if (p.Scope == HwProtectPlcConfigParams.ScopeAll)
                    svc.ProtectAllPlcConfigurationWithPassword(a.Password);
                else
                    svc.Protect(a.Password);
            }
            r.Password = request;
            r.After = StableName.Snake(svc.MasterSecretConfiguration.ToString());
            r.Changed = r.After != r.Before;
            return r;
        }

        private static WorkerException Refusal(HwProtectPlcConfigParams p, PasswordRequest request) =>
            new WorkerException(PasswordOutcomes.ErrorCode(request.Outcome) ?? TiaCodes.PasswordRequired,
                request.Outcome == PasswordOutcomes.Required
                    ? "protecting `" + p.Path + "` needs a new password typed by a person (interactive_password is false)"
                    : "no password was entered for `" + p.Path + "` (" + request.Outcome + ")",
                request.Outcome == PasswordOutcomes.Required
                    ? "repeat with interactive_password:true and a new token: a person at this PC types the password twice in the tia-mcp dialog (never the agent)"
                    : request.Outcome == PasswordOutcomes.NoDesktop
                        ? "the worker has no interactive desktop: set the protection in TIA Portal"
                        : "repeat (new token) when a person at this PC can type the password, or set it in TIA Portal",
                new JObject { ["password"] = JObject.FromObject(request) });
    }
}
#endif
