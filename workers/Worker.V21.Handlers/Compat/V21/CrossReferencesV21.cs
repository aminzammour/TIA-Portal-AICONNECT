#if TIA_V21
using System;
using System.Collections.Generic;
using Siemens.Engineering;
using Siemens.Engineering.CrossReference;
using XAccess = Siemens.Engineering.CrossReference.Access;
using XReferenceType = Siemens.Engineering.CrossReference.ReferenceType;

// ADR-0028: V21 cross-references. Members checked against coverage/raw/V21.inventory.json and the Openness help
// topics "Accessing Cross Reference Service on Step7" / "Getting Cross References for Step7" (docs/verified-facts.md).
namespace Tia.Worker.Handlers.Compat.V21
{
    internal sealed class CrossReferencesV21 : ICrossReferences
    {
        public XrefSourceNode Get(IEngineeringServiceProvider obj)
        {
            var service = obj.GetService<CrossReferenceService>();
            if (service == null)
                return null;
            var result = service.GetCrossReferences(CrossReferenceFilter.AllObjects);
            // The help: the result holds a single source object (a composition for long-term stability).
            foreach (var s in result.Sources)
                return new Source(s);
            return null;
        }

        private sealed class Source : XrefSourceNode
        {
            private readonly SourceObject _s;

            public Source(SourceObject s)
            {
                _s = s;
                Name = s.Name;
                TypeName = s.TypeName;
                Address = s.Address;
                Path = s.Path;
                Device = s.Device;
            }

            public override IEnumerable<XrefReferenceNode> References()
            {
                foreach (var r in _s.References)
                {
                    var node = new XrefReferenceNode
                    {
                        Name = r.Name,
                        TypeName = r.TypeName,
                        Address = r.Address,
                        Path = r.Path,
                        Device = r.Device,
                        Underlying = SafeUnderlying(r),
                    };
                    foreach (var l in r.Locations)
                    {
                        node.Locations.Add(new XrefLocationNode
                        {
                            Name = l.Name,
                            ReferenceLocation = l.ReferenceLocation,
                            Address = l.Address,
                            TypeName = l.TypeName,
                            ReferencedAsName = l.ReferencedAsName,
                            Access = AccessName(l.Access),
                            ReferenceType = ReferenceTypeName(l.ReferenceType),
                        });
                    }
                    yield return node;
                }
            }

            public override IEnumerable<XrefSourceNode> Children()
            {
                foreach (var c in _s.Children)
                    yield return new Source(c);
            }
        }

        private static IEngineeringObject SafeUnderlying(ReferenceObject r)
        {
            try { return r.UnderlyingObject; }
            catch (Exception e) when (SessionState.IsOpenness(e)) { return null; }
        }

        /// <summary>Stable strings of <c>Access</c> (owned by tia-mcp; ADR-0028).</summary>
        public static string AccessName(XAccess a)
        {
            switch (a)
            {
                case XAccess.Undefined: return "undefined";
                case XAccess.Read: return "read";
                case XAccess.Write: return "write";
                case XAccess.RW: return "read_write";
                case XAccess.Unknown: return "unknown";
                case XAccess.Definition: return "definition";
                case XAccess.Declaration: return "declaration";
                case XAccess.Interface: return "interface";
                case XAccess.Jump: return "jump";
                case XAccess.Monitor: return "monitor";
                case XAccess.Modify: return "modify";
                case XAccess.Force: return "force";
                case XAccess.Call: return "call";
                case XAccess.UC: return "call_unconditional";
                case XAccess.CC: return "call_conditional";
                case XAccess.Multiinstance: return "multi_instance";
                case XAccess.InstanceDB: return "instance_db";
                case XAccess.Open: return "open";
                case XAccess.Interlock: return "interlock";
                case XAccess.Supervision: return "supervision";
                case XAccess.Actions: return "actions";
                case XAccess.Transition: return "transition";
                case XAccess.ReadAndSymbol: return "read_and_symbol";
                case XAccess.WriteAndSymbol: return "write_and_symbol";
                case XAccess.ReadWriteAndSymbol: return "read_write_and_symbol";
                case XAccess.InstanceAndSymbol: return "instance_and_symbol";
                case XAccess.MultiinstanceAndSymbol: return "multi_instance_and_symbol";
                case XAccess.ProDiagSupervision: return "prodiag_supervision";
                case XAccess.DefaultValue: return "default_value";
                case XAccess.ArrayBoundary: return "array_boundary";
                case XAccess.StringLength: return "string_length";
                case XAccess.TypeAlarm: return "type_alarm";
                case XAccess.InstanceAlarm: return "instance_alarm";
                case XAccess.Parameterinstance: return "parameter_instance";
                case XAccess.ParameterinstanceAndSymbol: return "parameter_instance_and_symbol";
                case XAccess.CreateReference: return "create_reference";
                case XAccess.CreateReferenceAndSymbol: return "create_reference_and_symbol";
                default: return "other:" + a;
            }
        }

        /// <summary>Stable strings of <c>ReferenceType</c> (owned by tia-mcp; ADR-0028).</summary>
        public static string ReferenceTypeName(XReferenceType t)
        {
            switch (t)
            {
                case XReferenceType.Uses: return "uses";
                case XReferenceType.UsedBy: return "used_by";
                case XReferenceType.Undefined: return "undefined";
                case XReferenceType.TypeInstance: return "type_instance";
                case XReferenceType.InstanceType: return "instance_type";
                case XReferenceType.Assigns: return "assigns";
                case XReferenceType.MemberGroup: return "member_group";
                case XReferenceType.GroupMember: return "group_member";
                case XReferenceType.Defines: return "defines";
                case XReferenceType.DefinedBy: return "defined_by";
                case XReferenceType.OverlapsWith: return "overlaps_with";
                case XReferenceType.Scope: return "scope";
                case XReferenceType.Unknown: return "unknown";
                default: return "other:" + t;
            }
        }
    }
}
#endif
