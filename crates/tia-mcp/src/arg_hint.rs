//! Hints for argument errors: an unknown field names the parameters of THAT action (not of the
//! whole tool) and the closest one, plus a word for the mix-ups agents made in the field.

use serde_json::Value;

use crate::tools::input_schema;

/// Characters of an unknown field name repeated in the hint.
const MAX_FIELD_CHARS: usize = 64;

/// `unknown field `x`` in a serde message.
fn unknown_field(msg: &str) -> Option<&str> {
    let rest = msg.split("unknown field `").nth(1)?;
    rest.split('`').next().filter(|f| !f.is_empty())
}

/// Parameter names of `tool(action=...)` from the tool's input schema (`action` excluded),
/// in schema order.
pub(crate) fn action_params(tool: &str, action: &str) -> Option<Vec<String>> {
    let schema = input_schema(tool)?;
    let branch = schema.get("oneOf")?.as_array()?.iter().find(|b| {
        let a = b.pointer("/properties/action");
        a.and_then(|a| a.get("const")).and_then(Value::as_str) == Some(action)
            || a.and_then(|a| a.pointer("/enum/0")).and_then(Value::as_str) == Some(action)
    })?;
    let props = branch.get("properties")?.as_object()?;
    Some(props.keys().filter(|k| *k != "action").cloned().collect())
}

fn levenshtein(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let sub = prev[j] + usize::from(ca != *cb);
            cur.push(sub.min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

/// Words agents used for a parameter that has another name (field-observed mix-ups).
const SYNONYMS: &[(&str, &[&str])] = &[
    ("name", &["block", "path", "file", "tag", "names"]),
    ("block_name", &["block", "name", "path"]),
    ("operand", &["symbol", "name", "block", "path"]),
    ("symbol", &["name", "operand"]),
    ("device", &["path"]),
    ("object", &["path"]),
    ("target", &["path"]),
    ("text", &["document"]),
    ("source", &["document", "file"]),
    ("sd", &["document"]),
    ("filename", &["file"]),
    ("file_path", &["file"]),
    ("table_name", &["table"]),
    ("tag_table", &["table"]),
    ("attributes", &["values", "names"]),
    ("comment", &["values"]),
];

/// Closest valid parameter for `field`: a known synonym, else edit distance <= 2, else a
/// parameter containing the field (or contained in it).
fn closest<'a>(field: &str, valid: &'a [String]) -> Option<&'a str> {
    let f = field.to_ascii_lowercase();
    if let Some((_, cands)) = SYNONYMS.iter().find(|(k, _)| *k == f)
        && let Some(c) = cands.iter().find_map(|c| valid.iter().find(|v| v == c))
    {
        return Some(c);
    }
    let best = valid
        .iter()
        .map(|v| (levenshtein(&f, v), v))
        .min_by_key(|(d, _)| *d)
        .filter(|(d, _)| *d <= 2)
        .map(|(_, v)| v.as_str());
    best.or_else(|| {
        valid
            .iter()
            .find(|v| v.len() > 2 && f.len() > 2 && (v.contains(&f) || f.contains(v.as_str())))
            .map(String::as_str)
    })
}

/// What an agent meant with a field of another action, when the mix-up was seen in the field.
fn specific(tool: &str, action: &str, field: &str) -> Option<&'static str> {
    Some(match (tool, action, field) {
        ("tia_blocks", "lad_check_tia" | "lad_check" | "import_sd", "name") => {
            "the block name comes from the document itself (FUNCTION \"<name>\" ...): pass file= or document="
        }
        ("tia_code", "render", "operand" | "symbol") => {
            "render shows a block (block= or path=, network=); to find where an operand is used: \
             tia_code(action=find_references, ...)"
        }
        ("tia_object", "describe" | "get_attributes", "composition") => {
            "describe has no composition: tia_object(action=list_children, path=..., composition=...) lists its \
             items, tia_object(action=invoke, path=..., composition=..., method=..., dry_run=true) resolves one of \
             its methods"
        }
        ("tia_object", "set_attributes", "comment") => {
            "attributes go in values={\"<Attribute>\": ...}; a tag comment: tia_tags(action=set_tag, ..., comment=...)"
        }
        _ => return None,
    })
}

/// Hint for a parse error of `tool` with `args`, or `None` when the message is not about an
/// unknown field of a known action.
pub(crate) fn unknown_field_hint(tool: &str, args: &Value, msg: &str) -> Option<String> {
    let field = unknown_field(msg)?;
    let action = args.get("action").and_then(Value::as_str)?;
    let valid = action_params(tool, action)?;
    let mut parts = Vec::new();
    if let Some(s) = specific(tool, action, field) {
        parts.push(s.to_owned());
    } else if field.len() <= MAX_FIELD_CHARS
        && let Some(c) = closest(field, &valid)
    {
        parts.push(format!("did you mean `{c}`?"));
    }
    parts.push(format!(
        "{tool}(action={action}) takes: {}",
        if valid.is_empty() {
            "no other parameter".to_owned()
        } else {
            valid.join(", ")
        }
    ));
    // Never echo a huge field name (AC-004: bounded output).
    let shown = crate::core::truncate(field, MAX_FIELD_CHARS);
    Some(format!(
        "`{shown}` is not a parameter of {tool}(action={action}); {}",
        parts.join("; ")
    ))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn hint(tool: &str, args: Value) -> String {
        let msg = match crate::tools::ToolCall::parse(tool, &args) {
            Err(crate::tools::ParseError::Invalid(m)) => m,
            other => panic!("expected a parse error, got {other:?}"),
        };
        unknown_field_hint(tool, &args, &msg).unwrap_or_else(|| panic!("no hint for {msg}"))
    }

    #[test]
    fn field_seen_mix_ups_get_the_parameters_of_that_action() {
        let h = hint(
            "tia_blocks",
            json!({"action":"lad_check_tia","plc":"PLC_1","name":"FC_X","file":"C:/x.s7dcl"}),
        );
        assert!(h.contains("comes from the document"), "{h}");
        assert!(
            h.contains("takes: document, file, group, plc, resources, resources_file, show"),
            "{h}"
        );
        assert!(
            !h.contains("instruction"),
            "only the parameters of lad_check_tia: {h}"
        );

        let h = hint(
            "tia_code",
            json!({"action":"render","plc":"PLC_1","operand":"\"T\""}),
        );
        assert!(h.contains("find_references"), "{h}");

        let h = hint(
            "tia_object",
            json!({"action":"describe","path":"PLC_1/Program blocks","composition":"Blocks"}),
        );
        assert!(h.contains("list_children"), "{h}");
        assert!(h.ends_with("takes: path, service"), "{h}");
    }

    #[test]
    fn typos_get_the_closest_parameter() {
        let h = hint(
            "tia_tags",
            json!({"action":"delete_tag","table":"PLC_1/PLC tags/T","nmae":"a"}),
        );
        assert!(h.contains("did you mean `name`?"), "{h}");
    }

    #[test]
    fn levenshtein_basics() {
        assert_eq!(levenshtein("nmae", "name"), 2);
        assert_eq!(levenshtein("", "ab"), 2);
        assert_eq!(levenshtein("file", "file"), 0);
    }
}
