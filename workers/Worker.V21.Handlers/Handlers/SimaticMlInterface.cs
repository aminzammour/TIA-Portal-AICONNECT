using System;
using System.IO;
using System.Linq;
using System.Xml;
using Tia.Worker.Common;

namespace Tia.Worker.Handlers
{
    /// <summary>
    /// Reads the block interface from a SimaticML block export. Element and attribute names are taken from
    /// <c>PublicAPI\V21\Schemas\SW.InterfaceSections_v5.xsd</c> (<c>Sections</c>/<c>Section@Name</c>/<c>Member@Name,
    /// @Datatype, @Remanence</c>, child <c>StartValue</c> text, child <c>Comment</c>/<c>MultiLanguageText@Lang</c> from
    /// <c>SW.Common_v3.xsd</c>). The XSD declares no target namespace (chameleon include); exports put the
    /// sections into a versioned namespace, so elements are matched by local name only.
    /// Only top-level members of each section are returned (nested struct members are not flattened).
    /// No Siemens types: unit-testable without TIA.
    /// </summary>
    internal static class SimaticMlInterface
    {
        public static BlockInterface Parse(string xmlFile, string preferredCulture)
        {
            var doc = new XmlDocument { XmlResolver = null };
            var settings = new XmlReaderSettings { DtdProcessing = DtdProcessing.Prohibit, XmlResolver = null };
            using (var stream = File.OpenRead(xmlFile))
            using (var reader = XmlReader.Create(stream, settings))
                doc.Load(reader);
            return Parse(doc, preferredCulture);
        }

        public static BlockInterface Parse(XmlDocument doc, string preferredCulture)
        {
            var result = new BlockInterface();
            var sections = FindInterfaceSections(doc.DocumentElement);
            if (sections == null)
                return result;
            foreach (var section in Children(sections, "Section"))
            {
                var s = new InterfaceSection { Name = section.GetAttribute("Name") };
                foreach (var m in Children(section, "Member"))
                {
                    var member = new InterfaceMember
                    {
                        Name = m.GetAttribute("Name"),
                        Datatype = m.GetAttribute("Datatype"),
                    };
                    var start = Children(m, "StartValue").FirstOrDefault();
                    if (start != null)
                        member.StartValue = start.InnerText;
                    var comment = Children(m, "Comment").FirstOrDefault();
                    if (comment != null)
                        member.Comment = PickText(comment, preferredCulture);
                    if (m.HasAttribute("Remanence"))
                    {
                        switch (m.GetAttribute("Remanence"))
                        {
                            case "Retain": member.Retain = true; break;
                            case "NonRetain": member.Retain = false; break;
                            // "SetInIDB": decided by the instance; unknown here.
                        }
                    }
                    s.Members.Add(member);
                }
                result.Sections.Add(s);
            }
            return result;
        }

        /// <summary>The <c>Sections</c> element of the block's own <c>Interface</c> (first in document order).</summary>
        private static XmlElement FindInterfaceSections(XmlElement root)
        {
            if (root == null)
                return null;
            foreach (XmlNode n in root.GetElementsByTagName("*"))
            {
                if (n is XmlElement e && e.LocalName == "Interface")
                {
                    var sections = Children(e, "Sections").FirstOrDefault();
                    if (sections != null)
                        return sections;
                }
            }
            return null;
        }

        private static System.Collections.Generic.IEnumerable<XmlElement> Children(XmlElement parent, string localName) =>
            parent.ChildNodes.OfType<XmlElement>().Where(c => c.LocalName == localName);

        /// <summary>Text of the preferred culture, else the first non-empty text (by culture name).</summary>
        private static string PickText(XmlElement comment, string preferredCulture)
        {
            var texts = Children(comment, "MultiLanguageText")
                .Select(t => new { Lang = t.GetAttribute("Lang"), Text = t.InnerText })
                .Where(t => !string.IsNullOrEmpty(t.Text))
                .ToList();
            if (texts.Count == 0)
                return null;
            var pref = preferredCulture == null ? null : texts.FirstOrDefault(t => string.Equals(t.Lang, preferredCulture, StringComparison.OrdinalIgnoreCase));
            return (pref ?? texts.OrderBy(t => t.Lang, StringComparer.Ordinal).First()).Text;
        }
    }
}
