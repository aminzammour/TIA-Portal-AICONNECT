using System.Collections.Generic;

namespace Tia.Worker.Common
{
    /// <summary>
    /// Every known feature key, sorted. Mirrors <c>CAPABILITY_KEYS</c> in crates/tia-protocol/src/capability.rs
    /// (the method -> capability mapping is in schemas/worker/methods.json). Workers report a status for each key
    /// in <c>worker.hello</c>; a contract test must keep this list identical to the Rust one. M2 keys per
    /// docs/worker-protocol.md section 6.1 (blocks.create_from_source uses <c>block.import.scl_source</c>).
    /// </summary>
    public static class CapabilityKeys
    {
        public static readonly IReadOnlyList<string> All = new[]
        {
            "block.compile",
            "block.delete",
            "block.export.scl_source",
            "block.export.simatic_sd",
            "block.export.xml",
            "block.import.scl_source",
            "block.import.simatic_sd",
            "block.import.xml",
            "block.interface",
            "block.list",
            "block.rename",
            "db.create_instance",
            "db.set_start_values",
            "db.snapshot",
            "hw.aml_export",
            "hw.aml_import",
            "hw.attributes",
            "hw.catalog",
            "hw.compile",
            "hw.create_device",
            "hw.delete",
            "hw.hwd_yaml",
            "hw.network",
            "hw.plug",
            "hw.protect",
            "hw.read",
            "hw.rename",
            "lib.read",
            "lib.write",
            "object.describe",
            "object.get_attributes",
            "object.invoke",
            "object.list_children",
            "object.set_attributes",
            "online.compare",
            "online.download",
            "plcsim_adv",
            "project.close",
            "project.create",
            "project.hash",
            "project.list_devices",
            "project.list_plc_software",
            "project.open",
            "project.retrieve_archive",
            "project.save",
            "project.tree",
            "session.attach",
            "session.core",
            "session.launch",
            "session.list_running",
            "snapshot",
            "tags.bulk",
            "tags.constants",
            "tags.create",
            "tags.delete",
            "tags.list",
            "tags.rename",
            "tags.set",
            "tags.table.create",
            "tags.table.delete",
            "tags.table.export",
            "tags.table.import",
            "tags.table.rename",
            "udt.delete",
            "udt.export",
            "udt.list",
            "ui.show_in_editor",
            "worker.core",
            "xref.references",
            "xref.tag_usages",
        };
    }
}
