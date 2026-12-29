# ADR-0011 - Hardware plan/apply core in Rust (`tia-hw`)

Date: 2026-12-08. Status: accepted. Implements SPEC §5.5 (plan/apply), §7.3 (hardware oracle), AC-063 (T1 part).
Code: `crates/tia-hw` (no Siemens types, builds and tests on Linux). The MCP side wires it to the worker.

## Decision
- **Model** `HwState`: devices (type identifier, top-level items by rack/slot with `built_in`, interfaces by label,
  attribute maps), subnets (`PROFINET|PROFIBUS|MPI|ASI`, attached interfaces), IO systems (controller interface,
  subnet, members). Attribute keys are stable snake_case strings; values typed JSON. Well-known keys: `ip_address`,
  `subnet_mask`, `pn_name`; `name` on a module target renames it.
- **Spec** `HwPlanSpec` (JSON, `deny_unknown_fields`; YAML is converted by the caller - no YAML crate in the
  workspace): devices (`type` from `catalog_search`), `modules` by rack/slot, `interfaces` (label default `X1`,
  `ip: a.b.c.d[/prefix]`, `pn_name`, `subnet`, `io_system`), `subnets`, `io_systems {name, controller, subnet?}`,
  `prune`. Unlike the SPEC sketch, subnets and IO systems must be declared. Implied values: a member interface takes
  the IO system's subnet; an IO system takes its controller interface's subnet. Absent fields are *unmanaged*.
- **Validation** (codes `HW_*`, JSON path into the spec): names, duplicate/invalid/non-host IPs, one IP network per
  subnet, PROFINET names (rule below), slot collisions, unknown subnet/IO system/device, IO system subnet kind,
  one IO system per controller interface, attribute keys, type-identifier *syntax* only
  (`OrderNumber:<article>[/V<x.y>]`, `GSD:<file>/<seg>…`, `System:<name>`). Identifiers are never invented.
- **PROFINET name rule** (IEC 61158-6-10, DNS-compatible): 1..=240 chars; labels split by `.`, 1..=63 chars each, only
  `a-z 0-9 -` (lower case: TIA lowercases, we require the converted form), no leading/trailing `-`; first label not
  `port-xyz` / `port-xyz-abcde`; not of the form `n.n.n.n`; no `xn--` prefix. **[VERIFY]** against TIA's own check.
- **Plan**: deletes first in reverse dependency order (unassign → delete IO system → disconnect → delete subnet →
  unplug → delete device), then create device → plug → set attributes → create subnet → connect → create IO system →
  assign; ties by name/position, so specs in any order give the same plan. Ids `c<nnn>-<kind>`;
  `plan_id = "hwp-" + sha256(project_hash, changes)`. Type change of a device/module/subnet = delete + recreate;
  an IO system is recreated when its controller/subnet changes or its controller leaves the subnet. `prune: true`
  is the only way unmentioned objects are deleted; built-in items are never unplugged (replacing one is
  `HW_SLOT_OCCUPIED_BY_BUILT_IN`). Risks: delete/recreate device, replace/unplug module, delete subnet/IO system,
  leave IO system, IP or PN-name change on an interface in an IO system.
- **Apply**: `HwExecutor` (one method per change kind); `apply` stops at the first failure, calls the rollback hook
  (the MCP side restores the pre-apply snapshot) and reports done / failed / not-run. `apply_checked` /
  `check_fresh` reject with `PLAN_STALE` when the project hash differs from the plan's.
- **Explicit ops, strict model**: the planner never relies on TIA cascading a delete into an IO system
  **[VERIFY]**. The in-memory model (`HwState::apply_op`, used by the planner's simulation and `StateExecutor`)
  refuses such deletes; it only cascades device delete → its connections/memberships, subnet delete → its
  connections, IO system delete → its members.
- **Oracle** `oracle(spec, reread)`: devices, types, slots, module names, attributes, IPs, subnet connections,
  IO system controller/subnet/membership; with `prune`, unexpected objects.

## Consequences
- T1: unit tests + proptest (random valid specs, also from a random previous state): plan → apply in memory →
  oracle empty → re-plan empty. Mutating the planner's delete rules makes them fail.
- T3 still needed on V21 (AC-063): real executor, re-read through the worker, oracle, `compile_hardware`.
  Open [VERIFY] items: built-in detection per item, interface label (`X1`) resolution, cascade behaviour of
  Openness deletes, PN-name rule.

## Addendum 2026-12-08 - MCP side (`tia_hw(action=plan|apply)`, `crates/tia-mcp/src/hw_plan.rs`)
- **tia-hw change**: `AsyncHwExecutor` + `apply_async` (same order, report and stop-at-first-failure as `apply`;
  rollback is the executor's). Reason: every op is a worker call (async); the sync trait cannot drive them without
  blocking the runtime. `SyncAsAsync` runs the in-crate executors through it (T1 test). No planner change.
- **Spec input**: a JSON object (`HwPlanSpec` is the tool's input schema). YAML text is not accepted (no YAML crate
  in the workspace; adding one was not needed for AC-063).
- **Reading** (`HwState` from `hw.list_devices`, `hw.get_attributes`, `hw.list_subnets`): device type = type
  identifier of the head item (classification `CPU`/`HM`), the device container (`System:Device.*`) is not compared;
  modules = device-level items except racks (`System:Rack.*`, `Rack_<n>`, `Rail_<n>`), rack 0, slot =
  `PositionNumber`; the head item is built-in; interfaces = items with the `NetworkInterface` service ordered by
  (owner item, position, path) and labelled `X1`, `X2`, ... **[VERIFY]** on CPUs with several interfaces; a spec may
  also name an interface by its item name (`PROFINET interface_1`), which is mapped to its label. Interface
  attributes are node attributes: `ip_address`=`Address`, `subnet_mask`=`SubnetMask`, `pn_name`=`PnDeviceName`
  (written after `PnDeviceNameAutoGeneration=false`), other snake_case keys = their PascalCase Openness names.
- **Plan hash** = sha256(worker `project.hash`, `HwState` fingerprint): the worker hash does not cover IP addresses,
  connections or memberships. When apply itself makes the working copy (a file copy of the saved original), only
  the hardware state is compared (the copy's worker hash may differ by path).
- **New worker methods** `hw.disconnect_interface`, `hw.unassign_from_io_system` (explicit ops; a disconnect of an
  interface in an IO system is refused, never cascaded). **[VERIFY]** on real TIA (contract case 52, t3-hw).
- **Apply**: plan from the session store (16 kept) → confirm check (any class-X change or risk) → working copy →
  re-read + `PLAN_STALE` → snapshot → `apply_async` → `hw.compile` of every spec device → re-read → oracle. A failed
  change, a compile error (`COMPILE_FAILED`) or an oracle mismatch (`VALIDATION_FAILED`) restores the snapshot;
  the message names the failed change and the rollback outcome.
