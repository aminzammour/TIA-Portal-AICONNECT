/// Matches `text` against a glob `pattern` where `*` matches any (possibly empty) sequence and
/// `?` matches exactly one character. All other characters match literally (no escaping).
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || (p[pi] != '*' && p[pi] == t[ti])) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ti));
            pi += 1;
        } else if let Some((sp, st)) = star {
            pi = sp + 1;
            ti = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

#[cfg(test)]
mod tests {
    use super::glob_match;

    #[test]
    fn glob_basics() {
        assert!(glob_match(
            "M:*.GetHashCode()",
            "M:Siemens.Engineering.Sample.Foo.GetHashCode()"
        ));
        assert!(!glob_match(
            "M:*.GetHashCode()",
            "M:Siemens.Engineering.Sample.Foo.GetHashCode(System.Int32)"
        ));
        assert!(glob_match("M:*.Equals(*)", "M:A.B.Equals(System.Object)"));
        assert!(glob_match("?:Ns.*", "P:Ns.Type.Name"));
        assert!(!glob_match("?:Ns.*", "P:Other.Type"));
        assert!(glob_match("*", ""));
        assert!(glob_match("a*b*c", "aXXbYYc"));
        assert!(!glob_match("a*b*c", "aXXbYY"));
    }
}
