using Siemens.Engineering;

namespace Tia.Worker.Handlers.Compat
{
    /// <summary>
    /// ADR-0028: the Openness cross-reference service of a block / PLC data type / PLC tag, walked into plain
    /// records. The service, its result tree and the two enums (<c>Access</c>, <c>ReferenceType</c>) stay inside
    /// Compat/: enum members cross as stable strings owned by tia-mcp (SPEC 3.4), unknown members as
    /// <c>other:&lt;Name&gt;</c>.
    /// </summary>
    internal interface ICrossReferences
    {
        /// <summary>
        /// <c>GetService&lt;CrossReferenceService&gt;().GetCrossReferences(AllObjects)</c> of <paramref name="obj"/>;
        /// null when the object offers no service. The returned source is the result's first source object.
        /// </summary>
        XrefSourceNode Get(IEngineeringServiceProvider obj);
    }

    /// <summary>One <c>SourceObject</c>: its texts, its references and its children (read on demand).</summary>
    internal abstract class XrefSourceNode
    {
        public string Name;
        public string TypeName;
        public string Address;
        public string Path;
        public string Device;

        /// <summary><c>SourceObject.References</c>.</summary>
        public abstract System.Collections.Generic.IEnumerable<XrefReferenceNode> References();

        /// <summary><c>SourceObject.Children</c>.</summary>
        public abstract System.Collections.Generic.IEnumerable<XrefSourceNode> Children();
    }

    /// <summary>One <c>ReferenceObject</c> with its locations.</summary>
    internal sealed class XrefReferenceNode
    {
        public string Name;
        public string TypeName;
        public string Address;
        public string Path;
        public string Device;

        /// <summary><c>ReferenceObject.UnderlyingObject</c> (null when it cannot be read).</summary>
        public IEngineeringObject Underlying;

        public System.Collections.Generic.List<XrefLocationNode> Locations = new System.Collections.Generic.List<XrefLocationNode>();
    }

    /// <summary>One <c>Location</c>.</summary>
    internal sealed class XrefLocationNode
    {
        public string Name;
        public string ReferenceLocation;
        public string Address;
        public string TypeName;
        public string ReferencedAsName;

        /// <summary><c>Access</c> as a stable string (<c>read</c>, <c>write</c>, <c>read_write</c>, <c>call</c>, ...).</summary>
        public string Access;

        /// <summary><c>ReferenceType</c> as a stable string (<c>uses</c>, <c>used_by</c>, ...).</summary>
        public string ReferenceType;
    }
}
