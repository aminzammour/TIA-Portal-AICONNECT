#if TIA_V21
using System;
using Siemens.Engineering;
using Siemens.Engineering.HW;
using Siemens.Engineering.SW.Blocks;
using Siemens.Engineering.SW.Tags;
using Siemens.Engineering.SW.Types;
using Siemens.Engineering.SW.WatchAndForceTables;
using Tia.Worker.Common;

// ADR-0018. Members checked against coverage/raw/V21.inventory.json: PlcBlock.ShowInEditor, PlcTagTable.ShowInEditor,
// PlcType.ShowInEditor, PlcWatchTable.ShowInEditor, PlcForceTable.ShowInEditor, Device.ShowInEditor,
// Device.ShowInEditor(View), ProjectBase.ShowHwEditor(View); View = Device | Network | Topology.
namespace Tia.Worker.Handlers.Compat.V21
{
    internal sealed class EditorUiV21 : IEditorUi
    {
        public string ShowableKind(object obj)
        {
            switch (obj)
            {
                case PlcBlock _: return ShownKinds.Block;
                case PlcTagTable _: return ShownKinds.TagTable;
                case PlcType _: return ShownKinds.PlcType;
                case PlcWatchTable _: return ShownKinds.WatchTable;
                case PlcForceTable _: return ShownKinds.ForceTable;
                case Device _: return ShownKinds.Device;
                default: return null;
            }
        }

        public void Show(object obj)
        {
            switch (obj)
            {
                case PlcBlock b: b.ShowInEditor(); break;
                case PlcTagTable t: t.ShowInEditor(); break;
                case PlcType u: u.ShowInEditor(); break;
                case PlcWatchTable w: w.ShowInEditor(); break;
                case PlcForceTable f: f.ShowInEditor(); break;
                case Device d: d.ShowInEditor(); break;
                default: throw WorkerException.Validation("`" + obj?.GetType().Name + "` cannot be shown in an editor");
            }
        }

        public void ShowDevice(Device device, string view) => device.ShowInEditor(ToView(view));

        public void ShowHwEditor(ProjectBase project, string view) => project.ShowHwEditor(ToView(view));

        // No Openness member for the foreground in V21 (inventory: ShowInEditor / ShowHwEditor only): public Win32 on the
        // TIA process window, the same on every TIA version.
        public bool IsForeground(uint tiaPid) => TiaWindow.IsForeground(tiaPid);

        public bool WaitForeground(uint tiaPid, int ms) => TiaWindow.WaitForeground(tiaPid, ms);

        public void BringToFront(uint tiaPid, ShowForeground f) => TiaWindow.BringToFront(tiaPid, f);

        private static View ToView(string view)
        {
            switch (view)
            {
                case HwViews.Device: return View.Device;
                case HwViews.Network: return View.Network;
                case HwViews.Topology: return View.Topology;
                default: throw WorkerException.Validation("unknown view `" + view + "` (device, network, topology)");
            }
        }
    }
}
#endif
