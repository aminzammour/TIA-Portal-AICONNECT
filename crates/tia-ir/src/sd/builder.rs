//! Fluent builder for SD LAD blocks.
//!
//! ```
//! use tia_ir::sd::LadBuilder;
//! let text = LadBuilder::function_block("Motor")
//!     .var("VAR_INPUT", "Start", "Bool")
//!     .var("VAR_INPUT", "Stop", "Bool")
//!     .var("VAR_OUTPUT", "Run", "Bool")
//!     .network()
//!     .title("Self-holding")
//!     .rung()
//!     .contact("#Start")
//!     .wire("w1")
//!     .i_contact("#Stop")
//!     .coil("#Run")
//!     .rung()
//!     .contact("#Run")
//!     .end_at("w1")
//!     .to_text();
//! assert!(text.contains("RUNG wire#powerrail"));
//! ```
//!
//! Only instruction names seen in real exports or the installed help have helpers; anything else
//! goes through [`LadBuilder::call`] / [`LadBuilder::instance_call`].

use super::{
    Arg, ArgDir, BlockKind, Call, Element, Member, Network, NetworkBody, Newline, Operand, Pragma, Rung,
    SdBlock, SdDocument, VarSection, WireRef,
};

/// Builds an [`SdDocument`]: `network()` starts a network, `rung()` / `rung_from()` start a rung
/// in it, element methods append to the current rung (creating a network/rung when needed).
#[derive(Debug, Clone)]
pub struct LadBuilder {
    doc: SdDocument,
    pending_pragma: Option<Pragma>,
}

impl LadBuilder {
    /// Empty LAD block with the header pragma TIA writes for an optimized LAD block
    /// (`S7_Optimized`, `S7_PreferredLanguage`, `S7_Version`).
    pub fn new(kind: BlockKind, name: &str) -> Self {
        let mut doc = SdDocument::new(SdBlock::new(kind, name));
        let mut p = Pragma::new()
            .with("S7_Optimized", "TRUE")
            .with("S7_PreferredLanguage", "LAD")
            .with("S7_Version", "0.1");
        p.multiline = true;
        doc.header_pragmas = Some(p);
        Self {
            doc,
            pending_pragma: None,
        }
    }

    /// `ORGANIZATION_BLOCK "name"`.
    pub fn organization_block(name: &str) -> Self {
        Self::new(BlockKind::OrganizationBlock, name)
    }

    /// `FUNCTION_BLOCK "name"`.
    pub fn function_block(name: &str) -> Self {
        Self::new(BlockKind::FunctionBlock, name)
    }

    /// `FUNCTION "name" : <return_type>`.
    pub fn function(name: &str, return_type: &str) -> Self {
        let mut b = Self::new(BlockKind::Function, name);
        b.doc.block.return_type = Some(return_type.to_string());
        b
    }

    /// Sets a header pragma entry (kept in alphabetical key order, like TIA).
    #[must_use]
    pub fn header_pragma(mut self, key: &str, value: &str) -> Self {
        let p = self.doc.header_pragmas.get_or_insert_with(Pragma::new);
        p.set(key, value);
        p.entries.sort_by(|a, b| a.key.cmp(&b.key));
        p.multiline = true;
        self
    }

    /// Line terminator (default CRLF, like TIA).
    #[must_use]
    pub fn newline(mut self, nl: Newline) -> Self {
        self.doc.newline = nl;
        self
    }

    /// Adds a member to the section with `keyword` (`VAR_INPUT`, `VAR`, `VAR_TEMP`, ...),
    /// creating the section at the end if needed.
    #[must_use]
    pub fn var(self, keyword: &str, name: &str, ty: &str) -> Self {
        self.member(keyword, Member::new(name, ty))
    }

    /// Adds a full member (pragma, init value, struct children).
    #[must_use]
    pub fn member(mut self, keyword: &str, m: Member) -> Self {
        let sections = &mut self.doc.block.sections;
        let found = sections.iter_mut().find_map(|s| match s {
            VarSection::Vars {
                keyword: k, members, ..
            } if k == keyword => Some(members),
            _ => None,
        });
        match found {
            Some(members) => members.push(m),
            None => sections.push(VarSection::Vars {
                keyword: keyword.to_string(),
                members: vec![m],
                blank_before: 0,
                verbatim: None,
            }),
        }
        self
    }

    /// Starts a new LAD network (`{ S7_Language := "LAD" }`).
    #[must_use]
    pub fn network(mut self) -> Self {
        self.push_lad_network();
        self
    }

    fn push_lad_network(&mut self) {
        let mut n = Network::lad(Vec::new());
        // TIA leaves one blank line between the interface and the first network.
        if self.doc.block.networks.is_empty() && !self.doc.block.sections.is_empty() {
            n.blank_before = 1;
        }
        self.doc.block.networks.push(n);
    }

    /// Starts a network of SCL text (kept opaque). `body` lines are written as given; each line
    /// should carry its own indentation (8 spaces in TIA's layout).
    #[must_use]
    pub fn scl_network(mut self, body: &str) -> Self {
        let mut text = body.to_string();
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        let blank_before =
            usize::from(self.doc.block.networks.is_empty() && !self.doc.block.sections.is_empty());
        self.doc.block.networks.push(Network {
            pragmas: Some(Pragma::new().with("S7_Language", "SCL")),
            body: NetworkBody::Raw(text),
            blank_before,
            verbatim: None,
        });
        self
    }

    /// Sets `S7_NetworkTitle` of the current network.
    #[must_use]
    pub fn title(mut self, title: &str) -> Self {
        let n = self.current_network();
        n.pragmas
            .get_or_insert_with(Pragma::new)
            .set("S7_NetworkTitle", title);
        self
    }

    fn current_network(&mut self) -> &mut Network {
        if self
            .doc
            .block
            .networks
            .last()
            .is_none_or(|n| !matches!(n.body, NetworkBody::Lad(_)))
        {
            self.push_lad_network();
        }
        self.doc.block.networks.last_mut().expect("network exists")
    }

    fn rungs(&mut self) -> &mut Vec<Rung> {
        match &mut self.current_network().body {
            NetworkBody::Lad(r) => r,
            NetworkBody::Raw(_) => unreachable!("current_network returns a LAD network"),
        }
    }

    /// Starts a rung at the power rail.
    #[must_use]
    pub fn rung(self) -> Self {
        self.rung_at(WireRef::Powerrail)
    }

    /// Starts a rung at branch wire `id` (`RUNG wire#<id>`).
    #[must_use]
    pub fn rung_from(self, id: &str) -> Self {
        self.rung_at(WireRef::named(id))
    }

    fn rung_at(mut self, start: WireRef) -> Self {
        self.rungs().push(Rung {
            start,
            elements: Vec::new(),
            end: None,
        });
        self
    }

    /// Ends the current rung on wire `id` (`END_RUNG wire#<id>`).
    #[must_use]
    pub fn end_at(mut self, id: &str) -> Self {
        self.current_rung().end = Some(WireRef::named(id));
        self
    }

    fn current_rung(&mut self) -> &mut Rung {
        if self.rungs().is_empty() {
            self.rungs().push(Rung {
                start: WireRef::Powerrail,
                elements: Vec::new(),
                end: None,
            });
        }
        self.rungs().last_mut().expect("rung exists")
    }

    fn push(mut self, e: Element) -> Self {
        let e = match e {
            Element::Call(mut c) => {
                if c.pragma.is_none() {
                    c.pragma = self.pending_pragma.take();
                }
                Element::Call(c)
            }
            other => other,
        };
        self.current_rung().elements.push(e);
        self
    }

    fn positional(self, name: &str, op: &str) -> Self {
        self.push(Element::Call(Call {
            name: name.to_string(),
            positional: vec![Operand::new(op)],
            ..Call::default()
        }))
    }

    /// Normally open contact `Contact( op )`.
    #[must_use]
    pub fn contact(self, op: &str) -> Self {
        self.positional("Contact", op)
    }

    /// Normally closed contact `I_Contact( op )`.
    #[must_use]
    pub fn i_contact(self, op: &str) -> Self {
        self.positional("I_Contact", op)
    }

    /// Coil `Coil( op )`.
    #[must_use]
    pub fn coil(self, op: &str) -> Self {
        self.positional("Coil", op)
    }

    /// Negated coil `I_Coil( op )`.
    #[must_use]
    pub fn i_coil(self, op: &str) -> Self {
        self.positional("I_Coil", op)
    }

    /// Positive edge on the RLO `P_Trig( bit )`.
    #[must_use]
    pub fn p_trig(self, bit: &str) -> Self {
        self.positional("P_Trig", bit)
    }

    /// Invert RLO `Not()`.
    #[must_use]
    pub fn not_(self) -> Self {
        self.push(Element::Call(Call {
            name: "Not".to_string(),
            ..Call::default()
        }))
    }

    /// Branch point `wire#<id>` inside the rung.
    #[must_use]
    pub fn wire(self, id: &str) -> Self {
        self.push(Element::Wire(WireRef::named(id)))
    }

    /// Pragma for the next call element, e.g. `templates("time_type := Time")` →
    /// `{ S7_Templates := "time_type := Time" }`.
    #[must_use]
    pub fn templates(mut self, value: &str) -> Self {
        self.pending_pragma = Some(Pragma::new().with("S7_Templates", value));
        self
    }

    /// Box with named parameters: `call("Move", &[("in", In, "0"), ("out1", Out, "#x")])`.
    #[must_use]
    pub fn call(self, name: &str, args: &[(&str, ArgDir, &str)]) -> Self {
        self.push(Element::Call(Call {
            name: name.to_string(),
            args: to_args(args),
            ..Call::default()
        }))
    }

    /// Call on an instance: `instance_call("#Timers.T1", "TON", ...)` →
    /// `#Timers.T1.TON( ... )`; with an empty `name`, a direct instance call `#Inst( ... )`.
    #[must_use]
    pub fn instance_call(self, instance: &str, name: &str, args: &[(&str, ArgDir, &str)]) -> Self {
        self.push(Element::Call(Call {
            instance: Some(Operand::new(instance)),
            name: name.to_string(),
            args: to_args(args),
            ..Call::default()
        }))
    }

    /// `Move( in := value, out1 => dest )`.
    #[must_use]
    pub fn move_(self, value: &str, dest: &str) -> Self {
        self.call("Move", &[("in", ArgDir::In, value), ("out1", ArgDir::Out, dest)])
    }

    /// Any element, as is.
    #[must_use]
    pub fn element(self, e: Element) -> Self {
        self.push(e)
    }

    /// Finished document.
    pub fn build(self) -> SdDocument {
        self.doc
    }

    /// Finished document as text (BOM + CRLF unless changed).
    pub fn to_text(self) -> String {
        self.doc.print()
    }
}

fn to_args(args: &[(&str, ArgDir, &str)]) -> Vec<Arg> {
    args.iter()
        .map(|(n, d, v)| Arg {
            name: (*n).to_string(),
            dir: *d,
            value: Operand::new(v),
        })
        .collect()
}
