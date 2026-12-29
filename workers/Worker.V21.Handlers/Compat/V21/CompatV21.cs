#if TIA_V21
using System;
using Siemens.Engineering;
using Siemens.Engineering.AddIn;
using Siemens.Engineering.HW;
using Siemens.Engineering.Library;
using Siemens.Engineering.SW;
using Siemens.Engineering.SW.Blocks;
using Siemens.Engineering.SW.TechnologicalObjects.Motion;
using Siemens.Engineering.VersionControl;
using Tia.Worker.Common;
using CompareTarget = Siemens.Engineering.Compare.ISoftwareCompareTarget;
using GraphicsProvider = Siemens.Engineering.Hmi.Globalization.GraphicsProvider;
using PlantViewsProvider = Siemens.Engineering.HmiUnified.Cpm.PlantViewsProvider;

// V21 implementations of the Compat/ interfaces. Every Openness member used here was checked against
// coverage/raw/V21.inventory.json (reflection over the installed V21 PublicAPI). Pure pass-throughs; nothing
// here has been exercised against a running TIA Portal yet (T3 pending).
namespace Tia.Worker.Handlers.Compat.V21
{
    internal sealed class CompatLayerV21 : ICompatLayer
    {
        public string TiaVersion => "V21";
        public IAddInUi AddInUi { get; } = new AddInUiV21();
        public ICompareTargets CompareTargets { get; } = new CompareTargetsV21();
        public IGraphicsAccess Graphics { get; } = new GraphicsAccessV21();
        public IPlantViewsAccess PlantViews { get; } = new PlantViewsAccessV21();
        public ISimulationSettings SimulationSettings { get; } = new SimulationSettingsV21();
        public IProcessImageAccess ProcessImage { get; } = new ProcessImageAccessV21();
        public IMotionHardwareConnection MotionHardwareConnection { get; } = new MotionHardwareConnectionV21();
        public IDcbLibraryImport DcbLibraryImport { get; } = new NotInstalledV21();
        public IDriveObjectAccess DriveObjects { get; } = new NotInstalledV21();
        public ISivarcSources SivarcSources { get; } = new SivarcSourcesV21();
        public ISimotion Simotion { get; } = new RemovedInV21();
        public IVciWorkspace VciWorkspace { get; } = new RemovedInV21();
        public IEnumMap Enums { get; }
        public IBlockLanguage BlockLanguage { get; }
        public IHardwareAccess Hardware { get; } = new HardwareAccessV21();
        public IOnlineAccess Online { get; } = new OnlineAccessV21();
        public ISimRuntime SimRuntime => SimRuntimeV21.Instance;
        public IEditorUi EditorUi { get; } = new EditorUiV21();
        public IEditTransactions Transactions { get; } = new EditTransactionsV21();
        public ICrossReferences CrossReferences { get; } = new CrossReferencesV21();

        public CompatLayerV21()
        {
            Enums = new EnumMap(EnumTablesV21.All());
            BlockLanguage = new BlockLanguageV21(Enums);
        }
    }

    internal static class Services
    {
        /// <summary><c>GetService&lt;T&gt;()</c> that turns a missing service into UNSUPPORTED_BY_API.</summary>
        public static T Require<T>(T service, string what) where T : class =>
            service ?? throw new WorkerException(TiaCodes.UnsupportedByApi, what + " is not available on this object");
    }

    internal sealed class AddInUiV21 : IAddInUi
    {
        public IEngineeringObject GetFeedback(TiaPortal portal) => portal.GetService<FeedbackProvider>();

        public IEngineeringObject GetMessageBox(TiaPortal portal) => portal.GetService<MessageBoxProvider>();

        public IEngineeringObject GetProgress(TiaPortal portal) => portal.GetService<ProgressProvider>();
    }

    internal sealed class CompareTargetsV21 : ICompareTargets
    {
        public bool IsSoftwareCompareTarget(object candidate) => candidate is CompareTarget;

        public IEngineeringObject CompareSoftware(PlcSoftware source, object target) => source.CompareTo(AsTarget(target));

        public IEngineeringObject CompareLibrary(ProjectLibrary source, object target) => source.CompareToLibrary(AsTarget(target));

        private static CompareTarget AsTarget(object target) =>
            target as CompareTarget ?? throw new WorkerException(TiaCodes.ValidationFailed, "object is not a software compare target");
    }

    internal sealed class GraphicsAccessV21 : IGraphicsAccess
    {
        public IEngineeringComposition GetGraphics(ProjectBase project) => project.GetService<GraphicsProvider>()?.Graphics;
    }

    internal sealed class PlantViewsAccessV21 : IPlantViewsAccess
    {
        public IEngineeringComposition GetPlantViews(ProjectBase project) => project.GetService<PlantViewsProvider>()?.PlantViews;
    }

    internal sealed class SimulationSettingsV21 : ISimulationSettings
    {
        private static PlcSimulationSettingsProvider Sim(ProjectBase p) =>
            Services.Require(p.GetService<PlcSimulationSettingsProvider>(), nameof(PlcSimulationSettingsProvider));

        private static VirtualPlcSettingsProvider Vplc(ProjectBase p) =>
            Services.Require(p.GetService<VirtualPlcSettingsProvider>(), nameof(VirtualPlcSettingsProvider));

        public bool GetSimulationDuringBlockCompilation(ProjectBase project) => Sim(project).IsSimulationDuringBlockCompilationEnabled;

        public void SetSimulationDuringBlockCompilation(ProjectBase project, bool enabled) => Sim(project).IsSimulationDuringBlockCompilationEnabled = enabled;

        public bool GetVirtualPlcDuringBlockCompilation(ProjectBase project) => Vplc(project).IsVirtualPlcDuringBlockCompilationEnabled;

        public void SetVirtualPlcDuringBlockCompilation(ProjectBase project, bool enabled) => Vplc(project).IsVirtualPlcDuringBlockCompilationEnabled = enabled;
    }

    internal sealed class ProcessImageAccessV21 : IProcessImageAccess
    {
        public void AssignProcessImageToOrganizationBlock(Address address, OB organizationBlock) =>
            Services.Require(address.GetService<ProcessImageProvider>(), nameof(ProcessImageProvider))
                    .AssignProcessImageToOrganizationBlock(organizationBlock);
    }

    internal sealed class MotionHardwareConnectionV21 : IMotionHardwareConnection
    {
        public void Connect(IEngineeringObject connectionInterface, DeviceItem moduleIn, DeviceItem moduleOut, string connectOption)
        {
            var opt = Option(connectOption);
            switch (connectionInterface)
            {
                case AxisEncoderHardwareConnectionInterface a: a.Connect(moduleIn, moduleOut, opt); break;
                case TorqueHardwareConnectionInterface t: t.Connect(moduleIn, moduleOut, opt); break;
                default: throw Unsupported(connectionInterface);
            }
        }

        public void Connect(IEngineeringObject connectionInterface, int addressIn, int addressOut, string connectOption)
        {
            var opt = Option(connectOption);
            switch (connectionInterface)
            {
                case AxisEncoderHardwareConnectionInterface a: a.Connect(addressIn, addressOut, opt); break;
                case TorqueHardwareConnectionInterface t: t.Connect(addressIn, addressOut, opt); break;
                default: throw Unsupported(connectionInterface);
            }
        }

        /// <summary>Stable strings for <c>SW.TechnologicalObjects.Motion.ConnectOption</c>.</summary>
        private static ConnectOption Option(string stable)
        {
            switch (stable ?? "Default")
            {
                case "Default": return ConnectOption.Default;
                case "AllowAllModules": return ConnectOption.AllowAllModules;
                default: throw new WorkerException(TiaCodes.ValidationFailed, "unknown connect option `" + stable + "` (Default|AllowAllModules)");
            }
        }

        private static WorkerException Unsupported(IEngineeringObject o) =>
            new WorkerException(TiaCodes.UnsupportedByApi,
                "hardware connection interface " + (o?.GetType().FullName ?? "null") + " has no Connect(..., ConnectOption) overload in V21");
    }

    internal sealed class BlockLanguageV21 : IBlockLanguage
    {
        private readonly IEnumMap _enums;

        public BlockLanguageV21(IEnumMap enums)
        {
            _enums = enums;
        }

        public string GetLanguage(PlcBlock block)
        {
            var raw = block.ProgrammingLanguage;
            // Unmapped values (none expected: the table is generated from the V21 enum) fall back to the member name.
            return _enums.TryToStable(raw, out _, out var member) ? member : raw.ToString();
        }
    }

    internal sealed class SivarcSourcesV21 : ISivarcSources
    {
        public IEngineeringObject AsSivarcSource(object candidate) => candidate as IEngineeringObject;
    }

    /// <summary>#10 DCC and #20 SINUMERIK: product assemblies are not installed on this machine, so the V21
    /// service types cannot be compiled against; capability stays <c>unknown</c>.</summary>
    internal sealed class NotInstalledV21 : IDcbLibraryImport, IDriveObjectAccess
    {
        public bool IsAvailable => false;

        public IEngineeringObject GetDcbLibraryImporter(ProjectLibrary library) =>
            throw NotInstalled("Siemens.Engineering.Dcc (DcbLibraryImporter)");

        public IEngineeringObject GetDriveObjects(DeviceItem deviceItem) =>
            throw NotInstalled("Siemens.Engineering.Sinumerik (DriveObjectCollection)");

        private static WorkerException NotInstalled(string what) =>
            new WorkerException(TiaCodes.UnsupportedOnVersion, what + " is not installed with this TIA Portal V21",
                "install the product option and rebuild the V21 handlers");
    }

    /// <summary>#21 SimotionProvider and #22 Workspace.UpdateLibraryInstancesInProject were removed in V21.</summary>
    internal sealed class RemovedInV21 : ISimotion, IVciWorkspace
    {
        public bool IsSupported => false;

        public bool SupportsUpdateLibraryInstancesInProject => false;

        public IEngineeringObject GetSimotionProvider(IEngineeringObject owner) => throw Removed("Simotion.SimotionProvider");

        public bool GetUpdateLibraryInstancesInProject(Workspace workspace) => throw Removed("Workspace.UpdateLibraryInstancesInProject");

        public void SetUpdateLibraryInstancesInProject(Workspace workspace, bool value) => throw Removed("Workspace.UpdateLibraryInstancesInProject");

        private static WorkerException Removed(string what) =>
            new WorkerException(TiaCodes.UnsupportedOnVersion, what + " was removed in TIA Portal Openness V21 without replacement");
    }
}
#endif
