//! Order of the rungs of a LAD network and numbering of its wire points as TIA's SIMATIC SD export
//! writes them (ADR-0025; learned from real V21 exports: lad-loop run 20261209-104312-lad6 and
//! real project exports compared block by block).
//!
//! - A rung that starts at a point (`RUNG wire#wN`, a branch) belongs to that point; a rung from
//!   the power rail that ends at a point (`END_RUNG wire#wN`, an OR input) belongs to that point;
//!   other rungs are main rungs.
//! - Main rungs in walk order; after each rung, for every point it mentions (inline, as an
//!   argument; not its end) in order of appearance, the rungs belonging to that point, recursively.
//! - Points are numbered in the order they first appear inline (`wire#wN` as an element), then the
//!   points never inline (OR junctions used only as an argument or a rung end) in order of
//!   appearance.

use std::collections::HashMap;

use crate::sd::{Element, Rung, WireRef};

fn named(w: &WireRef) -> Option<&str> {
    match w {
        WireRef::Named(n) => Some(n),
        WireRef::Powerrail => None,
    }
}

/// Points mentioned by a rung, in order of appearance (inline elements, arguments, end).
fn mentions(r: &Rung) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    for e in &r.elements {
        match e {
            Element::Wire(w) => {
                if let Some(n) = named(w) {
                    out.push((n.to_owned(), true));
                }
            }
            Element::Call(c) => {
                for o in c.positional.iter().chain(c.args.iter().map(|a| &a.value)) {
                    if let Some(w) = WireRef::parse(&o.text)
                        && let Some(n) = named(&w)
                    {
                        out.push((n.to_owned(), false));
                    }
                }
            }
            Element::Raw(_) => {}
        }
    }
    if let Some(n) = r.end.as_ref().and_then(named) {
        out.push((n.to_owned(), false));
    }
    out
}

fn emit(
    i: usize,
    rungs: &[Rung],
    attached: &HashMap<String, Vec<usize>>,
    done: &mut [bool],
    out: &mut Vec<usize>,
) {
    if done[i] {
        return;
    }
    done[i] = true;
    out.push(i);
    // The end of a rung does not pull in the other rungs of its junction (they follow the rung
    // that mentions the junction inline or as an argument).
    let all = mentions(&rungs[i]);
    let n = all.len() - usize::from(rungs[i].end.as_ref().and_then(named).is_some());
    let pos = |p: &str| all.iter().position(|(x, _)| x == p);
    // Candidates (closing position in this rung, start position, walk order): a rung closes where
    // it joins this rung (its end; an OR input closes at its junction); nested parallels close
    // inside out, so on a tie the one opened later comes first; open branches come last.
    let mut cand: Vec<(usize, std::cmp::Reverse<usize>, usize)> = Vec::new();
    for (k, (p, _)) in all.iter().take(n).enumerate() {
        for &j in attached.get(p).into_iter().flatten() {
            if done[j] || cand.iter().any(|c| c.2 == j) {
                continue;
            }
            let (close, start) = match rungs[j].end.as_ref().and_then(named) {
                // Joins this rung (an OR input or a parallel branch): closes at its end; started
                // here at its start point, else (power rail) after the branches closing there.
                Some(e) if pos(e).is_some() => {
                    let s = named(&rungs[j].start).and_then(pos).map_or(0, |s| s + 1);
                    (pos(e).unwrap_or(k), s)
                }
                // Joins a point of another rung: emitted after that rung.
                Some(_) => continue,
                // An open branch (no end) after everything that closes.
                None => (usize::MAX, k + 1),
            };
            cand.push((close, std::cmp::Reverse(start), j));
        }
    }
    cand.sort();
    for (_, _, j) in cand {
        emit(j, rungs, attached, done, out);
    }
}

/// Reorders `rungs` and renumbers their points (`w1`, `w2`, ...).
pub(crate) fn reorder(rungs: Vec<Rung>) -> Vec<Rung> {
    let mut attached: HashMap<String, Vec<usize>> = HashMap::new();
    let mut roots = Vec::new();
    for (i, r) in rungs.iter().enumerate() {
        // A rung belongs to its start point and to its end point (it follows the rung that
        // mentions them, see `emit`).
        let points: Vec<&str> = named(&r.start)
            .into_iter()
            .chain(r.end.as_ref().and_then(named))
            .collect();
        for p in &points {
            attached.entry((*p).to_owned()).or_default().push(i);
        }
        if points.is_empty() {
            roots.push(i);
        }
    }
    let mut done = vec![false; rungs.len()];
    let mut order = Vec::with_capacity(rungs.len());
    for i in roots.into_iter().chain(0..rungs.len()) {
        emit(i, &rungs, &attached, &mut done, &mut order);
    }
    // Numbering: inline first, then the rest in order of appearance.
    let mut map: HashMap<String, String> = HashMap::new();
    let mut next = 1;
    for pass_inline in [true, false] {
        for &i in &order {
            let r = &rungs[i];
            let start = named(&r.start).map(|n| (n.to_owned(), false));
            for (n, inline) in start.into_iter().chain(mentions(r)) {
                if (inline || !pass_inline) && !map.contains_key(&n) {
                    map.insert(n, format!("w{next}"));
                    next += 1;
                }
            }
        }
    }
    let re = |w: &WireRef| match w {
        WireRef::Named(n) => WireRef::Named(map.get(n).cloned().unwrap_or_else(|| n.clone())),
        WireRef::Powerrail => WireRef::Powerrail,
    };
    let mut slots: Vec<Option<Rung>> = rungs.into_iter().map(Some).collect();
    order
        .into_iter()
        .filter_map(|i| slots[i].take())
        .map(|mut r| {
            r.start = re(&r.start);
            r.end = r.end.as_ref().map(re);
            for e in &mut r.elements {
                match e {
                    Element::Wire(w) => *w = re(w),
                    Element::Call(c) => {
                        for o in c
                            .positional
                            .iter_mut()
                            .chain(c.args.iter_mut().map(|a| &mut a.value))
                        {
                            if let Some(w) = WireRef::parse(&o.text) {
                                o.text = re(&w).to_string();
                            }
                        }
                    }
                    Element::Raw(_) => {}
                }
            }
            r
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sd::{self, NetworkBody};

    fn rungs(body: &str) -> Vec<Rung> {
        let src = format!("FUNCTION \"F\" : Void\n    NETWORK\n{body}    END_NETWORK\nEND_FUNCTION\n");
        let d = sd::parse(&src).unwrap();
        match &d.block.networks[0].body {
            NetworkBody::Lad(r) => r.clone(),
            NetworkBody::Raw(t) => panic!("not LAD: {t}"),
        }
    }

    fn shape(r: &[Rung]) -> Vec<String> {
        r.iter()
            .map(|r| {
                let first = r.elements.iter().find_map(|e| match e {
                    Element::Call(c) => Some(c.positional.first().map_or(c.name.clone(), |o| o.text.clone())),
                    _ => None,
                });
                format!(
                    "{} {} {}",
                    r.start,
                    first.unwrap_or_default(),
                    r.end.as_ref().map(ToString::to_string).unwrap_or_default()
                )
            })
            .collect()
    }

    /// Patterns of real V21 exports (anonymised): rungs given in walk order come out in TIA's order.
    #[test]
    fn nested_parallels_close_inside_out_and_power_rail_inputs_come_last() {
        // A main rung with two fanout points w2, w3 whose branches both close at w1 (in rung 1):
        // the inner branch (from w3) first; a power-rail OR input after the branches.
        let walked = rungs(
            "        RUNG wire#powerrail\n            Contact( #a )\n            wire#w1\n            Coil( #q )\n        END_RUNG\n\
             \x20       RUNG wire#powerrail\n            Contact( #b )\n            wire#w2\n            Contact( #c )\n            wire#w3\n            Contact( #d )\n        END_RUNG wire#w1\n\
             \x20       RUNG wire#w2\n            Contact( #e )\n        END_RUNG wire#w1\n\
             \x20       RUNG wire#w3\n            Contact( #f )\n        END_RUNG wire#w1\n",
        );
        let r = reorder(walked);
        assert_eq!(
            shape(&r),
            [
                "wire#powerrail #a ",
                "wire#powerrail #b wire#w1",
                "wire#w3 #f wire#w1",
                "wire#w2 #e wire#w1"
            ]
        );
    }

    #[test]
    fn a_branch_closing_in_a_sibling_rung_follows_that_rung_and_junctions_are_numbered_last() {
        // OR junction j only used as an argument and rung end: numbered after the inline points.
        let walked = rungs(
            "        RUNG wire#powerrail\n            Move(\n                en := wire#j,\n                in := #x,\n                out1 => #y\n            )\n        END_RUNG\n\
             \x20       RUNG wire#powerrail\n            Contact( #a )\n            wire#p\n            Contact( #b )\n        END_RUNG wire#j\n\
             \x20       RUNG wire#powerrail\n            Contact( #c )\n        END_RUNG wire#j\n\
             \x20       RUNG wire#p\n            Contact( #d )\n        END_RUNG wire#j\n",
        );
        let r = reorder(walked);
        assert_eq!(
            shape(&r),
            [
                "wire#powerrail Move ",
                "wire#powerrail #a wire#w2",
                "wire#w1 #d wire#w2",
                "wire#powerrail #c wire#w2"
            ]
        );
    }
}
