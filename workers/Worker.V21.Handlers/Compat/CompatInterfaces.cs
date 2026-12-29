using Siemens.Engineering;
using Siemens.Engineering.HW;
using Siemens.Engineering.Library;
using Siemens.Engineering.SW;
using Siemens.Engineering.SW.Blocks;
using Siemens.Engineering.VersionControl;

// Compat/ interfaces (SPEC 3.4): one small interface per version-sensitive operation, grouped as proposed in
// docs/research/v21-reworked-apis.md section 6. Handlers call ONLY these for anything the V21 readme lists as
// reworked; Compat/V21/*.cs implements them now, Compat/V19/*.cs later. Signatures use only Openness types
// that are not themselves reworked (TiaPortal, ProjectBase, IEngineeringObject, IEngineeringComposition,
// Address, OB, PlcSoftware, DeviceItem, ProjectLibrary, Workspace); reworked result types cross as the base
// interfaces IEngineeringObject / IEngineeringComposition, enum values as stable strings (IEnumMap).
// Entry numbers (#n) refer to the tables in docs/research/v21-reworked-apis.md.
namespace Tia.Worker.Handlers.Compat
{
    /// <summary>#1-#3: Add-In UI services (feedback, message box, progress). The worker is a standalone Openness
    /// application, so these are expected to be unused; kept so no reworked call appears outside Compat/.</summary>
    internal interface IAddInUi
    {
        /// <summary>V21: <c>TiaPortal.GetService&lt;AddIn.FeedbackProvider&gt;()</c>; V20-: <c>GetFeedbackContext()</c>.</summary>
        IEngineeringObject GetFeedback(TiaPortal portal);

        /// <summary>V21: <c>GetService&lt;AddIn.MessageBoxProvider&gt;()</c>; V20-: <c>GetMessageBox()</c>.</summary>
        IEngineeringObject GetMessageBox(TiaPortal portal);

        /// <summary>V21: <c>GetService&lt;AddIn.ProgressProvider&gt;()</c>; V20-: <c>GetProgressContext()</c>.</summary>
        IEngineeringObject GetProgress(TiaPortal portal);
    }

    /// <summary>#4: <c>ISoftwareCompareTarget</c> moved from <c>Siemens.Engineering.SW</c> to <c>Siemens.Engineering.Compare</c>.</summary>
    internal interface ICompareTargets
    {
        /// <summary>True if <paramref name="candidate"/> can be passed as a software compare target.</summary>
        bool IsSoftwareCompareTarget(object candidate);

        /// <summary><c>PlcSoftware.CompareTo(ISoftwareCompareTarget)</c> -> CompareResult.</summary>
        IEngineeringObject CompareSoftware(PlcSoftware source, object target);

        /// <summary><c>ProjectLibrary.CompareToLibrary(ISoftwareCompareTarget)</c> -> LibraryCompareResult.</summary>
        IEngineeringObject CompareLibrary(ProjectLibrary source, object target);
    }

    /// <summary>#5: <c>ProjectBase.Graphics</c> moved to <c>Hmi.Globalization.GraphicsProvider</c>.</summary>
    internal interface IGraphicsAccess
    {
        /// <summary>The project's multilingual graphics composition, or null if the service is not available.</summary>
        IEngineeringComposition GetGraphics(ProjectBase project);
    }

    /// <summary>#6: <c>ProjectBase.PlantViews</c> moved to <c>HmiUnified.Cpm.PlantViewsProvider</c>.</summary>
    internal interface IPlantViewsAccess
    {
        /// <summary>The project's plant views composition, or null if the service is not available.</summary>
        IEngineeringComposition GetPlantViews(ProjectBase project);
    }

    /// <summary>#7, #8: block-compilation simulation flags moved from ProjectBase properties to services.</summary>
    internal interface ISimulationSettings
    {
        bool GetSimulationDuringBlockCompilation(ProjectBase project);

        void SetSimulationDuringBlockCompilation(ProjectBase project, bool enabled);

        bool GetVirtualPlcDuringBlockCompilation(ProjectBase project);

        void SetVirtualPlcDuringBlockCompilation(ProjectBase project, bool enabled);
    }

    /// <summary>#9: <c>Address.AssignProcessImageToOrganizationBlock</c> moved to <c>SW.ProcessImageProvider</c>.</summary>
    internal interface IProcessImageAccess
    {
        void AssignProcessImageToOrganizationBlock(Address address, OB organizationBlock);
    }

    /// <summary>
    /// #15-#19: motion TO hardware connection. V21 removed <c>Connect(telegram)</c> overloads in favour of
    /// overloads taking a <c>ConnectOption</c> (moved to <c>SW.TechnologicalObjects.Motion</c>).
    /// <paramref name="connectOption"/> is a stable string (<c>Default</c>, <c>AllowAllModules</c>).
    /// The <c>...SDRInterface</c> variants named in the readme are not present in the installed V21 Step7 assembly.
    /// </summary>
    internal interface IMotionHardwareConnection
    {
        /// <summary><paramref name="connectionInterface"/>: AxisEncoder- or TorqueHardwareConnectionInterface.</summary>
        void Connect(IEngineeringObject connectionInterface, DeviceItem moduleIn, DeviceItem moduleOut, string connectOption);

        void Connect(IEngineeringObject connectionInterface, int addressIn, int addressOut, string connectOption);
    }

    /// <summary>#10: <c>ProjectLibrary.ImportDcbLibrary</c> moved to <c>MC.Drives.Dcc.DcbLibraryImporter</c> (DCC product).</summary>
    internal interface IDcbLibraryImport
    {
        /// <summary>False when the product assembly is not installed (capability <c>unknown</c>).</summary>
        bool IsAvailable { get; }

        /// <summary>The DCB library importer service of <paramref name="library"/>.</summary>
        IEngineeringObject GetDcbLibraryImporter(ProjectLibrary library);
    }

    /// <summary>#20: SINUMERIK telegram access service <c>MC.Drives.DriveObjectContainer</c> -> <c>MC.DriveConfiguration.DriveObjectCollection</c>.</summary>
    internal interface IDriveObjectAccess
    {
        bool IsAvailable { get; }

        IEngineeringObject GetDriveObjects(DeviceItem deviceItem);
    }

    /// <summary>#11-#14: SiVArc source interfaces removed; objects are handled as <c>IEngineeringObject</c>.</summary>
    internal interface ISivarcSources
    {
        /// <summary>The object as a SiVArc source (V21: just IEngineeringObject), or null.</summary>
        IEngineeringObject AsSivarcSource(object candidate);
    }

    /// <summary>#21: <c>Simotion.SimotionProvider</c> removed in V21 without replacement.</summary>
    internal interface ISimotion
    {
        bool IsSupported { get; }

        IEngineeringObject GetSimotionProvider(IEngineeringObject owner);
    }

    /// <summary>#22: <c>VersionControl.Workspace.UpdateLibraryInstancesInProject</c> removed in V21 without replacement.</summary>
    internal interface IVciWorkspace
    {
        bool SupportsUpdateLibraryInstancesInProject { get; }

        bool GetUpdateLibraryInstancesInProject(Workspace workspace);

        void SetUpdateLibraryInstancesInProject(Workspace workspace, bool value);
    }

    /// <summary>
    /// Section 4: <c>SW.Blocks.ProgrammingLanguage</c> gained members in V21 (<c>ST</c>). Handlers never touch the
    /// raw enum; they get the stable string (the EnumMap member name) here.
    /// </summary>
    internal interface IBlockLanguage
    {
        /// <summary>Stable ProgrammingLanguage string of <paramref name="block"/>, e.g. <c>SCL</c>, <c>LAD</c>, <c>DB</c>.</summary>
        string GetLanguage(PlcBlock block);
    }

    /// <summary>One hardware catalog entry, as plain strings (no Openness type crosses this interface).</summary>
    internal sealed class CatalogEntryData
    {
        public string TypeIdentifier;
        public string ArticleNumber;
        public string TypeName;
        public string Version;
        public string Description;
        public string CatalogPath;
    }

    /// <summary>Outcome of a CAx (AML) transfer: the API result flag and the log file TIA wrote.</summary>
    internal sealed class CaxOutcome
    {
        public bool Succeeded;
        public string LogFile;
    }

    /// <summary>
    /// M3 hardware entry points that did not exist in every supported version or whose shape changed across versions
    /// (hardware catalog: <c>TiaPortal.HardwareCatalog</c>; CAx: <c>CaxProvider</c> overloads and <c>CaxImportOptions</c>).
    /// Kept behind Compat/ so a V19 port only re-implements this interface.
    /// </summary>
    internal interface IHardwareAccess
    {
        /// <summary><c>HardwareCatalog.Find(filter)</c> or <c>Find(filter, compatibleWith)</c>.</summary>
        System.Collections.Generic.IReadOnlyList<CatalogEntryData> FindInCatalog(TiaPortal portal, string filter, string compatibleWith);

        /// <summary>CAx export of one device (or the whole project when <paramref name="device"/> is null) with a log file.</summary>
        CaxOutcome ExportAml(Project project, Device device, string file, string logFile);

        /// <summary>CAx import; <paramref name="mode"/> is a stable string (<c>retain_tia_device</c>, <c>overwrite_tia_device</c>, <c>move_to_parking_lot</c>).</summary>
        CaxOutcome ImportAml(Project project, string file, string logFile, string mode);

        /// <summary>
        /// ADR-0023: <c>PlcMasterSecretConfigurator</c> of a CPU: protect the confidential PLC configuration data
        /// (<c>Protect</c>, scope <c>confidential</c>) or all of it (<c>ProtectAllPlcConfigurationWithPassword</c>, scope <c>all</c>)
        /// with a NEW password the person at the PC types twice in the tia-mcp dialog. Dry run: reads the state only.
        /// </summary>
        Tia.Worker.Common.HwProtectPlcConfigResult ProtectPlcConfiguration(DeviceItem cpu, Tia.Worker.Common.HwProtectPlcConfigParams p);
    }

    /// <summary>
    /// M5 online (docs/worker-protocol.md section 6.3): download / online providers of a CPU device item, the
    /// connection configuration (mode, PG/PC interface, target interface, address) and CompareToOnline. Only
    /// protocol DTOs cross this interface (no Openness enum or result type); enum values as snake case strings.
    /// </summary>
    internal interface IOnlineAccess
    {
        /// <summary><c>DownloadProvider.Configuration.Modes</c> with PG/PC interfaces and target interfaces.</summary>
        System.Collections.Generic.List<Tia.Worker.Common.OnlineMode> ReadModes(DeviceItem cpu);

        /// <summary><c>OnlineProvider.State</c> as snake case, or null when the CPU offers no OnlineProvider.</summary>
        string GetOnlineState(DeviceItem cpu);

        /// <summary>
        /// ADR-0023 amendment 2026-12-11: <c>PlcAccessControlConfigurationProvider.PlcAccessControlConfiguration</c> of the CPU
        /// (user management and access control, S7-1500 FW 3.1+) as snake case (<c>disabled</c>, <c>enabled_with_access_control</c>,
        /// ...), or null when the CPU offers no such service. A configuration other than disabled makes TIA ask for user
        /// credentials (<c>OnlineAuthenticationConfiguration</c>) at every online access once the CPU holds it.
        /// </summary>
        string GetAccessControl(DeviceItem cpu);

        /// <summary>
        /// Apply the target to the online configuration, go online, <c>PlcSoftware.CompareToOnline()</c>, go offline.
        /// <paramref name="plcsim"/>: the PLCSIM Advanced instance of a plcsim target as sim.status reports it (null when
        /// unknown); its communication interface picks the PG/PC interface (softbus: PLCSIM; tcpip: the PLCSIM Virtual
        /// Ethernet Adapter with the instance / CPU address).
        /// <paramref name="trustCertificate"/>: trust the TLS certificate of a target other than an owned PLCSIM instance
        /// (explicit confirmation); without it a certificate question fails with CONFIRMATION_REQUIRED (details.tls_verification).
        /// <paramref name="interactivePassword"/>: a password question is shown to the person at the PC (ADR-0023); without it,
        /// or when the person cancels, the call fails with PASSWORD_REQUIRED / PASSWORD_CANCELLED (details.password).
        /// </summary>
        Tia.Worker.Common.OnlineCompareResult Compare(PlcSoftware software, DeviceItem cpu, Tia.Worker.Common.OnlineTarget target,
            System.Collections.Generic.IReadOnlyCollection<string> cpuAddresses, Tia.Worker.Common.SimInstanceInfo plcsim, bool trustCertificate,
            bool interactivePassword);

        /// <summary>
        /// <c>DownloadProvider.Download</c> with conservative pre/post delegates (dry run: target resolution only). ADR-0026: when
        /// the project was not online with this CPU before the download and is online after it, it goes offline again
        /// (decision <c>post / OnlineProvider</c>), so block exports keep working; a CPU that was online before stays online.
        /// Observed on V21 with PLCSIM Advanced (T4 run 20261210-043141-4fb082-t4): the project was already offline after the
        /// download, so no decision was recorded (the GoOffline branch is exercised only by the fake).
        /// </summary>
        Tia.Worker.Common.OnlineDownloadResult Download(DeviceItem cpu, Tia.Worker.Common.OnlineDownloadParams p,
            System.Collections.Generic.IReadOnlyCollection<string> cpuAddresses, Tia.Worker.Common.SimInstanceInfo plcsim);

        /// <summary>
        /// ADR-0026: apply the target, go online (<c>OnlineProvider.GoOnline()</c>) with the same TLS / password rules as
        /// <see cref="Compare"/>, and stay online. Already online: nothing is done (<c>changed:false</c>).
        /// </summary>
        Tia.Worker.Common.OnlineStateChangeResult GoOnline(PlcSoftware software, DeviceItem cpu, Tia.Worker.Common.OnlineTarget target,
            System.Collections.Generic.IReadOnlyCollection<string> cpuAddresses, Tia.Worker.Common.SimInstanceInfo plcsim, bool trustCertificate,
            bool interactivePassword);

        /// <summary>ADR-0026: <c>OnlineProvider.GoOffline()</c> of the CPU, whoever went online. Already offline: <c>changed:false</c>.</summary>
        Tia.Worker.Common.OnlineStateChangeResult GoOffline(string plc, DeviceItem cpu);
    }

    /// <summary>
    /// M5: PLCSIM Advanced runtime (Siemens.Simatic.Simulation.Runtime, loaded from the PLCSIM Advanced installation, never
    /// copied) - in a helper process, never in the worker (docs/worker-protocol.md 6.3.1). Instances registered by this
    /// worker are "owned"; only those may be stopped.
    /// </summary>
    internal interface ISimRuntime
    {
        bool IsAvailable { get; }

        /// <summary>The worker log (the helper's stderr is forwarded into it).</summary>
        void Attach(Tia.Worker.Common.WorkerLog log);

        string UnavailableReason { get; }

        Tia.Worker.Common.SimStatusResult Status();

        Tia.Worker.Common.SimStartResult Start(Tia.Worker.Common.SimStartParams p);

        bool Stop(Tia.Worker.Common.SimStopParams p);

        Tia.Worker.Common.SimReadTagsResult ReadTags(Tia.Worker.Common.SimReadTagsParams p);

        Tia.Worker.Common.SimWriteTagsResult WriteTags(Tia.Worker.Common.SimWriteTagsParams p);

        /// <summary>Power off and unregister owned instances; shut the API down if it was loaded. Never throws.</summary>
        void Shutdown(Tia.Worker.Common.WorkerLog log);
    }

    /// <summary>All Compat/ services of the TIA version this worker is compiled for.</summary>
    /// <summary>
    /// ADR-0018: opening objects in the editors of the TIA Portal user interface. V21 members (inventory):
    /// <c>PlcBlock/PlcTagTable/PlcType/PlcWatchTable/PlcForceTable.ShowInEditor()</c> (<c>IShowable</c>),
    /// <c>Device.ShowInEditor()</c>, <c>Device.ShowInEditor(HW.View)</c>, <c>ProjectBase.ShowHwEditor(HW.View)</c>.
    /// Views cross as the stable strings of <see cref="Tia.Worker.Common.HwViews"/>.
    /// </summary>
    internal interface IEditorUi
    {
        /// <summary>The <see cref="Tia.Worker.Common.ShownKinds"/> string of an object that can be opened in an editor, else null.</summary>
        string ShowableKind(object obj);

        /// <summary>Opens a block, tag table, PLC data type, watch / force table or device in its editor.</summary>
        void Show(object obj);

        /// <summary><c>Device.ShowInEditor(View)</c>.</summary>
        void ShowDevice(Device device, string view);

        /// <summary><c>ProjectBase.ShowHwEditor(View)</c>.</summary>
        void ShowHwEditor(ProjectBase project, string view);


        /// <summary>Whether a window of TIA Portal process <paramref name="tiaPid"/> is the foreground window (Win32, no Openness member).</summary>
        bool IsForeground(uint tiaPid);

        /// <summary>Waits up to <paramref name="ms"/> for a TIA Portal window to be the foreground window (TIA activates asynchronously).</summary>
        bool WaitForeground(uint tiaPid, int ms);

        /// <summary>Brings the TIA Portal window to the front after a show (ADR-0018 amendment 2026-12-15): Openness V21 has no
        /// member for focus, so this is public Win32 on the TIA process window (Handlers/TiaWindow.cs). Fills
        /// <c>Focused</c>, <c>Method</c>, <c>Reason</c> of <paramref name="f"/>.</summary>
        void BringToFront(uint tiaPid, Tia.Worker.Common.ShowForeground f);
    }

    /// <summary>
    /// ADR-0020: Openness write transactions. V21 members (inventory): <c>TiaPortal.ExclusiveAccess(String)</c>,
    /// <c>ExclusiveAccess.Transaction(ITransactionSupport, String)</c>, <c>Transaction.CommitOnDispose()</c>,
    /// <c>Transaction.CanCommit</c>; <c>ProjectBase</c> implements <c>ITransactionSupport</c>. Handles cross as
    /// <see cref="System.IDisposable"/>; disposing a transaction without CommitOnDispose rolls it back.
    /// </summary>
    internal interface IEditTransactions
    {
        /// <summary><c>TiaPortal.ExclusiveAccess(text)</c> (TIA shows a dialog with the text while it is held).</summary>
        System.IDisposable ExclusiveAccess(TiaPortal portal, string text);

        /// <summary><c>ExclusiveAccess.Transaction(project, undoDescription)</c>: one undo unit in TIA Portal.</summary>
        System.IDisposable Begin(System.IDisposable exclusiveAccess, ProjectBase project, string undoDescription);

        /// <summary><c>Transaction.CanCommit</c>.</summary>
        bool CanCommit(System.IDisposable transaction);

        /// <summary><c>Transaction.CommitOnDispose()</c>.</summary>
        void CommitOnDispose(System.IDisposable transaction);
    }

    internal interface ICompatLayer
    {
        string TiaVersion { get; }
        IAddInUi AddInUi { get; }
        ICompareTargets CompareTargets { get; }
        IGraphicsAccess Graphics { get; }
        IPlantViewsAccess PlantViews { get; }
        ISimulationSettings SimulationSettings { get; }
        IProcessImageAccess ProcessImage { get; }
        IMotionHardwareConnection MotionHardwareConnection { get; }
        IDcbLibraryImport DcbLibraryImport { get; }
        IDriveObjectAccess DriveObjects { get; }
        ISivarcSources SivarcSources { get; }
        ISimotion Simotion { get; }
        IVciWorkspace VciWorkspace { get; }
        IBlockLanguage BlockLanguage { get; }

        /// <summary>M3: hardware catalog and CAx (AML).</summary>
        IHardwareAccess Hardware { get; }

        /// <summary>M5: online access (download, compare, connection configuration).</summary>
        IOnlineAccess Online { get; }

        /// <summary>M5: PLCSIM Advanced runtime.</summary>
        ISimRuntime SimRuntime { get; }

        /// <summary>ADR-0018: editors of the TIA Portal user interface.</summary>
        IEditorUi EditorUi { get; }

        /// <summary>ADR-0020: write transactions (edit strategy direct).</summary>
        IEditTransactions Transactions { get; }

        /// <summary>ADR-0028: cross-references of blocks, PLC data types and tags.</summary>
        ICrossReferences CrossReferences { get; }

        /// <summary>Section 3/4: renamed/added enum members (HW enums, ProgrammingLanguage).</summary>
        IEnumMap Enums { get; }
    }
}
