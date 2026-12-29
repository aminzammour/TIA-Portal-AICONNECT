//! Argument redaction for the audit log: no secrets, no project source.

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

/// Strings longer than this (in chars) are replaced by a digest placeholder.
pub const MAX_LOGGED_STRING_CHARS: usize = 512;

/// Object keys longer than this (in chars) are replaced by a digest placeholder, and so is
/// their value.
pub const MAX_LOGGED_KEY_CHARS: usize = 128;

/// Key-name tokens (see [`key_tokens`]) whose values are replaced by `"***"`. Plurals are listed
/// so that e.g. `passwords` is not missed.
const SECRET_TOKENS: &[&str] = &[
    "password",
    "passwords",
    "passwd",
    "pwd",
    "secret",
    "secrets",
    "token",
    "tokens",
    "credential",
    "credentials",
    "apikey",
    "apikeys",
];

/// Adjacent token pairs whose values are replaced by `"***"` (`api_key`, `privateKey`, ...).
const SECRET_PAIRS: &[(&str, &str)] = &[("api", "key"), ("private", "key"), ("access", "key")];

/// Keys (case-insensitive, exact) that carry project source; values become a digest placeholder.
const SOURCE_KEYS: &[&str] = &[
    "source",
    "content",
    "xml",
    "scl",
    "text",
    "code",
    "document",
    "resources",
];

/// Lowercase tokens of a key name: split on `_`, `-`, `.`, whitespace and camelCase boundaries
/// (`PlcPassword` -> `plc`,`password`; `APIKey` -> `api`,`key`; `confirm_token` -> `confirm`,`token`).
fn key_tokens(k: &str) -> Vec<String> {
    let chars: Vec<char> = k.chars().collect();
    let mut tokens = Vec::new();
    let mut cur = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if c == '_' || c == '-' || c == '.' || c.is_whitespace() {
            if !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
            continue;
        }
        if c.is_uppercase() && !cur.is_empty() {
            let prev = chars[i - 1];
            let next_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            // aB -> a|B ; 1B -> 1|B ; ABc -> A|Bc (end of an acronym)
            if prev.is_lowercase() || prev.is_ascii_digit() || (prev.is_uppercase() && next_lower) {
                tokens.push(std::mem::take(&mut cur));
            }
        }
        cur.extend(c.to_lowercase());
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

fn is_secret_key(k: &str) -> bool {
    let t = key_tokens(k);
    // A key named just `key` (any case) is treated as a secret; `capability_key` is not.
    if t.len() == 1 && t[0] == "key" {
        return true;
    }
    t.iter().any(|x| SECRET_TOKENS.contains(&x.as_str()))
        || t.windows(2)
            .any(|w| SECRET_PAIRS.iter().any(|(a, b)| w[0] == *a && w[1] == *b))
}

fn is_source_key(k: &str) -> bool {
    SOURCE_KEYS.iter().any(|s| k.eq_ignore_ascii_case(s))
}

/// `<redacted N bytes sha256=XXXXXXXX>`; N is the UTF-8 length of a string, or of the compact
/// JSON text of any other value.
fn placeholder(v: &Value) -> Value {
    let bytes = match v {
        Value::String(s) => s.as_bytes().to_vec(),
        other => serde_json::to_vec(other).unwrap_or_default(),
    };
    Value::String(placeholder_text(&bytes))
}

fn placeholder_text(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    format!(
        "<redacted {} bytes sha256={}>",
        bytes.len(),
        hex::encode(&digest[..4])
    )
}

/// Returns a copy of `v` safe for the audit log:
/// - any object key whose name tokens (split on `_ - .` and camelCase, lowercased) include
///   `password|passwd|pwd|secret|token|credential(s)|apikey` (or a plural of these), or the
///   adjacent pair `api key|private key|access key`, or that is exactly `key` → `"***"`;
/// - any key equal to `source|content|xml|scl|text|code`, or any string longer than
///   [`MAX_LOGGED_STRING_CHARS`] chars → `"<redacted N bytes sha256=…>"` (first 8 hex digits).
///
/// Applied recursively through objects and arrays.
pub fn redact(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut out = Map::with_capacity(m.len());
            for (k, val) in m {
                // Over-long key names are hashed too (a key can carry content as well as a value).
                if k.chars().count() > MAX_LOGGED_KEY_CHARS {
                    out.insert(placeholder_text(k.as_bytes()), placeholder(val));
                    continue;
                }
                let r = if is_secret_key(k) {
                    Value::String("***".to_owned())
                } else if is_source_key(k) {
                    placeholder(val)
                } else {
                    redact(val)
                };
                out.insert(k.clone(), r);
            }
            Value::Object(out)
        }
        Value::Array(a) => Value::Array(a.iter().map(redact).collect()),
        Value::String(s) if s.chars().count() > MAX_LOGGED_STRING_CHARS => placeholder(v),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ph(s: &str) -> String {
        let d = Sha256::digest(s.as_bytes());
        format!("<redacted {} bytes sha256={}>", s.len(), hex::encode(&d[..4]))
    }

    #[test]
    fn redaction_table() {
        let long = "a".repeat(513);
        let exactly = "b".repeat(512);
        let cases: Vec<(Value, Value)> = vec![
            (json!({"password": "hunter2"}), json!({"password": "***"})),
            (json!({"PlcPassword": "x"}), json!({"PlcPassword": "***"})),
            (json!({"passwd": 1}), json!({"passwd": "***"})),
            (json!({"PWD": "x"}), json!({"PWD": "***"})),
            (json!({"client_secret": "x"}), json!({"client_secret": "***"})),
            (json!({"confirm_token": "abc"}), json!({"confirm_token": "***"})),
            (json!({"Credentials": {"u": "a"}}), json!({"Credentials": "***"})),
            (
                json!({"api_key": "x", "KEY": null}),
                json!({"api_key": "***", "KEY": "***"}),
            ),
            (
                json!({"source": "FUNCTION_BLOCK x"}),
                json!({"source": ph("FUNCTION_BLOCK x")}),
            ),
            (json!({"SCL": "x := 1;"}), json!({"SCL": ph("x := 1;")})),
            (
                json!({"xml": "<a/>", "text": "", "Content": "c"}),
                json!({"xml": ph("<a/>"), "text": ph(""), "Content": ph("c")}),
            ),
            (json!({"code": "y"}), json!({"code": ph("y")})),
            // SD / SimaticML documents and their .s7res (ADR-0030).
            (
                json!({"document": "FUNCTION \"T\"", "resources": "MultiLingualTexts:"}),
                json!({"document": ph("FUNCTION \"T\""), "resources": ph("MultiLingualTexts:")}),
            ),
            // Token-based matching: only whole tokens / token pairs count.
            (
                json!({"capability_key": "tags.create"}),
                json!({"capability_key": "tags.create"}),
            ),
            (json!({"keyboard": "de"}), json!({"keyboard": "de"})),
            (
                json!({"monkey": 1, "keys": 2, "tokenizer": 3}),
                json!({"monkey": 1, "keys": 2, "tokenizer": 3}),
            ),
            (json!({"apiKey": "x"}), json!({"apiKey": "***"})),
            (json!({"APIKey": "x"}), json!({"APIKey": "***"})),
            (json!({"apikey": "x"}), json!({"apikey": "***"})),
            (json!({"privateKey": "x"}), json!({"privateKey": "***"})),
            (json!({"access-key": "x"}), json!({"access-key": "***"})),
            (json!({"plc.password": "x"}), json!({"plc.password": "***"})),
            (json!({"authToken": "x"}), json!({"authToken": "***"})),
            (json!({"userCredentials": "x"}), json!({"userCredentials": "***"})),
            (json!({"old_passwords": ["x"]}), json!({"old_passwords": "***"})),
            (json!({"code": {"a": 1}}), json!({"code": ph("{\"a\":1}")})),
            (
                json!({"error_code": "NOT_FOUND", "path": "Plc_1/Program blocks/FB"}),
                json!({"error_code": "NOT_FOUND", "path": "Plc_1/Program blocks/FB"}),
            ),
            (json!({"name": long.clone()}), json!({"name": ph(&long)})),
            (json!({"name": exactly.clone()}), json!({"name": exactly.clone()})),
            (json!([long.clone(), 1, true]), json!([ph(&long), 1, true])),
            (
                json!({"nested": [{"password": "p", "ok": 1}]}),
                json!({"nested": [{"password": "***", "ok": 1}]}),
            ),
            (
                json!({"a": {"b": {"scl": "x"}}}),
                json!({"a": {"b": {"scl": ph("x")}}}),
            ),
            (json!("plain"), json!("plain")),
            (json!(42), json!(42)),
            (json!(null), json!(null)),
        ];
        for (input, want) in cases {
            assert_eq!(redact(&input), want, "{input}");
        }
    }

    #[test]
    fn long_keys_are_hashed_with_their_values() {
        let k = "k".repeat(129);
        let out = redact(&json!({ k.clone(): "v", "ok": 1, "k".repeat(128): 2 }));
        let m = out.as_object().unwrap();
        assert!(!m.contains_key(&k));
        assert_eq!(m[&ph(&k)], json!(ph("v")));
        assert_eq!(m["ok"], 1);
        assert_eq!(m[&"k".repeat(128)], 2);
    }

    #[test]
    fn key_tokenization() {
        assert_eq!(key_tokens("capability_key"), ["capability", "key"]);
        assert_eq!(key_tokens("PlcPassword"), ["plc", "password"]);
        assert_eq!(key_tokens("APIKey"), ["api", "key"]);
        assert_eq!(key_tokens("PWD"), ["pwd"]);
        assert_eq!(key_tokens("privateKey"), ["private", "key"]);
        assert_eq!(key_tokens("a.b-c_d"), ["a", "b", "c", "d"]);
        assert_eq!(key_tokens("plc2Name"), ["plc2", "name"]);
        assert!(key_tokens("").is_empty());
    }

    #[test]
    fn long_multibyte_counted_in_chars() {
        let s = "ä".repeat(300); // 300 chars, 600 bytes
        assert_eq!(redact(&json!(s.clone())), json!(s));
        let s = "ä".repeat(513);
        assert_eq!(redact(&json!(s.clone())), json!(ph(&s)));
        assert!(ph(&s).contains("1026 bytes"));
    }
}
