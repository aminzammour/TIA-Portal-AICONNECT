//! Path safety (SPEC §9.8): only paths under allowed roots, no traversal.
//!
//! The check is purely lexical (the filesystem is never touched): `.` and `..` are resolved,
//! separators unified, the `\\?\` and `\\?\UNC\` prefixes stripped, and the result compared
//! component-wise with the allowed roots (case-insensitively for Windows paths). Rejected:
//! relative and drive-relative paths, `..` above the root, alternate data streams and any other
//! `:` inside a component, reserved characters, trailing dots/spaces (Windows aliasing),
//! DOS device names (`CON`, `NUL`, `COM1`, `LPT1`, ...), the `\\.\` / `\??\` device namespaces.
//!
//! Callers must use the returned path, not the input. Symlinks and junctions inside an allowed
//! root are not resolved; roots should not contain links that point elsewhere.

use std::path::{Path, PathBuf};

use tia_protocol::ErrorCode;

use crate::denial::Denial;

/// Path syntax the guard applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathStyle {
    /// Drive letters, UNC, `\` and `/` separators, case-insensitive, Win32 name rules.
    Windows,
    /// `/` only, case-sensitive; backslashes are refused as ambiguous.
    Posix,
}

impl PathStyle {
    pub const fn native() -> Self {
        if cfg!(windows) {
            PathStyle::Windows
        } else {
            PathStyle::Posix
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Prefix {
    /// Upper-case drive letter.
    Drive(char),
    Unc {
        server: String,
        share: String,
    },
    /// POSIX `/`.
    Root,
}

#[derive(Debug, Clone)]
struct Norm {
    prefix: Prefix,
    comps: Vec<String>,
}

/// Validates filesystem arguments against a fixed set of allowed roots.
#[derive(Debug, Clone)]
pub struct PathGuard {
    style: PathStyle,
    roots: Vec<Norm>,
}

const HINT: &str = "use an absolute path inside one of the allowed roots (see get_capabilities), without `..`, \
     alternate data streams or device names";

fn deny(input: &str, why: &str) -> Denial {
    Denial::new(
        ErrorCode::ValidationFailed,
        format!("path `{}` rejected: {why}", truncate(input)),
        HINT,
    )
}

fn truncate(s: &str) -> String {
    const MAX: usize = 200;
    if s.chars().count() <= MAX {
        s.to_owned()
    } else {
        let mut t: String = s.chars().take(MAX).collect();
        t.push('…');
        t
    }
}

impl PathGuard {
    /// Guard with the platform's native path style. Every root must be an absolute, valid path;
    /// an invalid root is a configuration error (`VALIDATION_FAILED`).
    pub fn new(allowed_roots: Vec<PathBuf>) -> Result<Self, Denial> {
        Self::with_style(allowed_roots, PathStyle::native())
    }

    pub fn with_style(allowed_roots: Vec<PathBuf>, style: PathStyle) -> Result<Self, Denial> {
        let roots = allowed_roots
            .iter()
            .map(|r| {
                let s = r.to_string_lossy();
                parse(&s, style).map_err(|why| deny(&s, &format!("invalid allowed root: {why}")))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(PathGuard { style, roots })
    }

    pub fn style(&self) -> PathStyle {
        self.style
    }

    /// The normalized allowed roots.
    pub fn roots(&self) -> Vec<PathBuf> {
        self.roots
            .iter()
            .map(|r| PathBuf::from(render(&r.prefix, &r.comps, self.style)))
            .collect()
    }

    /// Returns the normalized path (spelled with the matching root's spelling as prefix) if it
    /// lies inside an allowed root (the root itself included), else `VALIDATION_FAILED`.
    pub fn check(&self, path: &Path) -> Result<PathBuf, Denial> {
        let raw = path.to_string_lossy();
        if matches!(raw, std::borrow::Cow::Owned(_)) {
            return Err(deny(&raw, "not valid Unicode"));
        }
        let n = parse(&raw, self.style).map_err(|why| deny(&raw, why))?;
        for root in &self.roots {
            if self.within(root, &n) {
                let mut comps = root.comps.clone();
                comps.extend_from_slice(&n.comps[root.comps.len()..]);
                return Ok(PathBuf::from(render(&root.prefix, &comps, self.style)));
            }
        }
        Err(deny(&raw, "outside the allowed roots"))
    }

    fn within(&self, root: &Norm, n: &Norm) -> bool {
        let eq = |a: &str, b: &str| match self.style {
            PathStyle::Windows => a == b || a.to_uppercase() == b.to_uppercase(),
            PathStyle::Posix => a == b,
        };
        let prefix_ok = match (&root.prefix, &n.prefix) {
            (Prefix::Drive(a), Prefix::Drive(b)) => a == b,
            (
                Prefix::Unc {
                    server: s1,
                    share: h1,
                },
                Prefix::Unc {
                    server: s2,
                    share: h2,
                },
            ) => eq(s1, s2) && eq(h1, h2),
            (Prefix::Root, Prefix::Root) => true,
            _ => false,
        };
        prefix_ok
            && n.comps.len() >= root.comps.len()
            && root.comps.iter().zip(&n.comps).all(|(a, b)| eq(a, b))
    }
}

fn render(prefix: &Prefix, comps: &[String], style: PathStyle) -> String {
    match style {
        PathStyle::Windows => {
            let head = match prefix {
                Prefix::Drive(d) => format!("{d}:"),
                Prefix::Unc { server, share } => format!(r"\\{server}\{share}"),
                Prefix::Root => String::new(),
            };
            if comps.is_empty() {
                format!("{head}\\")
            } else {
                format!("{head}\\{}", comps.join("\\"))
            }
        }
        PathStyle::Posix => format!("/{}", comps.join("/")),
    }
}

fn parse(input: &str, style: PathStyle) -> Result<Norm, &'static str> {
    if input.is_empty() {
        return Err("empty path");
    }
    if input.contains('\0') {
        return Err("contains a NUL character");
    }
    match style {
        PathStyle::Posix => {
            if input.contains('\\') {
                return Err("contains a backslash");
            }
            let rest = input.strip_prefix('/').ok_or("not an absolute path")?;
            Ok(Norm {
                prefix: Prefix::Root,
                comps: resolve(rest.split('/'), |_| Ok(()))?,
            })
        }
        PathStyle::Windows => parse_windows(&input.replace('/', "\\")),
    }
}

fn parse_windows(p: &str) -> Result<Norm, &'static str> {
    let (prefix, rest): (Prefix, &str) = if let Some(r) = p.strip_prefix(r"\\?\") {
        if let Some(unc) = strip_prefix_ci(r, r"UNC\") {
            parse_unc(unc)?
        } else if let Some((d, rest)) = drive(r) {
            (Prefix::Drive(d), rest)
        } else {
            return Err("unsupported `\\\\?\\` path (only drive and UNC forms are allowed)");
        }
    } else if p.starts_with(r"\\.\") || p.starts_with(r"\??\") || p == r"\\." || p == r"\\?" {
        return Err("device namespace paths are not allowed");
    } else if let Some(r) = p.strip_prefix(r"\\") {
        parse_unc(r)?
    } else if let Some((d, rest)) = drive(p) {
        (Prefix::Drive(d), rest)
    } else if p.len() >= 2 && p.as_bytes()[1] == b':' {
        return Err("drive-relative or malformed drive path");
    } else if p.starts_with('\\') {
        return Err("root-relative path without a drive letter");
    } else {
        return Err("not an absolute path");
    };
    Ok(Norm {
        prefix,
        comps: resolve(rest.split('\\'), check_windows_component)?,
    })
}

/// `X:` followed by `\` or end of string. A bare `X:` is drive-relative and refused.
fn drive(p: &str) -> Option<(char, &str)> {
    let b = p.as_bytes();
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\' {
        Some(((b[0] as char).to_ascii_uppercase(), &p[3..]))
    } else {
        None
    }
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len()
        && s.is_char_boundary(prefix.len())
        && s[..prefix.len()].eq_ignore_ascii_case(prefix)
    {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn parse_unc(r: &str) -> Result<(Prefix, &str), &'static str> {
    let mut it = r.splitn(3, '\\');
    let server = it.next().unwrap_or("");
    let share = it.next().unwrap_or("");
    let rest = it.next().unwrap_or("");
    if server.is_empty() || share.is_empty() {
        return Err("incomplete UNC path (need \\\\server\\share)");
    }
    for c in [server, share] {
        if c == "." || c == ".." || c == "?" {
            return Err("invalid UNC server or share");
        }
        check_windows_component(c)?;
    }
    Ok((
        Prefix::Unc {
            server: server.to_owned(),
            share: share.to_owned(),
        },
        rest,
    ))
}

/// Resolves `.`/`..`/empty components; `..` above the prefix is an escape.
fn resolve<'a>(
    parts: impl Iterator<Item = &'a str>,
    check: impl Fn(&str) -> Result<(), &'static str>,
) -> Result<Vec<String>, &'static str> {
    let mut out: Vec<String> = Vec::new();
    for c in parts {
        match c {
            "" | "." => {}
            ".." => {
                if out.pop().is_none() {
                    return Err("`..` escapes above the root");
                }
            }
            _ => {
                check(c)?;
                out.push(c.to_owned());
            }
        }
    }
    Ok(out)
}

const DEVICE_NAMES: &[&str] = &["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "CLOCK$"];

fn check_windows_component(c: &str) -> Result<(), &'static str> {
    if c.contains(':') {
        return Err("`:` inside a path component (alternate data stream)");
    }
    if c.chars()
        .any(|ch| matches!(ch, '<' | '>' | '"' | '|' | '?' | '*') || (ch as u32) < 0x20)
    {
        return Err("reserved character in a path component");
    }
    if c.ends_with('.') || c.ends_with(' ') {
        return Err("path component ends with a dot or space");
    }
    let base = c
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_uppercase();
    let is_numbered = |p: &str| {
        base.strip_prefix(p).is_some_and(|n| {
            let mut ch = n.chars();
            matches!((ch.next(), ch.next()), (Some('0'..='9' | '¹' | '²' | '³'), None))
        })
    };
    if DEVICE_NAMES.contains(&base.as_str()) || is_numbered("COM") || is_numbered("LPT") {
        return Err("reserved device name");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn win(roots: &[&str]) -> PathGuard {
        PathGuard::with_style(roots.iter().map(PathBuf::from).collect(), PathStyle::Windows).unwrap()
    }

    fn ok(g: &PathGuard, p: &str) -> String {
        match g.check(Path::new(p)) {
            Ok(x) => x.to_string_lossy().into_owned(),
            Err(d) => panic!("{p:?} unexpectedly rejected: {d}"),
        }
    }

    fn starts_with_root(out: &str, root: &str, sep: char) -> bool {
        out == root || out.strip_prefix(root).is_some_and(|r| r.starts_with(sep))
    }

    #[test]
    fn attack_strings_rejected() {
        let g = win(&[r"C:\allowed", r"\\srv\share\proj"]);
        let attacks = [
            r"..\..\Windows",
            r"..\allowed\x",
            r"allowed\x",
            r"C:\allowed\..\x",
            r"C:\allowed\..\allowed2\x",
            r"C:\allowed\sub\..\..\x",
            r"C:\..\allowed\x",
            r"C:/allowed/../x",
            r"C:\allowed/..\x",
            r"\\?\C:\x",
            r"\\?\C:\allowed\..\x",
            r"\\?\GLOBALROOT\Device\HarddiskVolume1\allowed",
            r"\\?\Volume{12345678-1234-1234-1234-123456789abc}\allowed",
            r"\\.\C:\allowed\x",
            r"\\.\PhysicalDrive0",
            r"\??\C:\allowed\x",
            r"C:\allowed\file.txt:stream",
            r"C:\allowed\file.txt::$DATA",
            r"C:\allowed:stream\x",
            r"C:\allowed\NUL",
            r"C:\allowed\nul.txt",
            r"C:\allowed\CON",
            r"C:\allowed\Con.log",
            r"C:\allowed\sub\COM1",
            r"C:\allowed\lpt9.dat",
            r"C:\allowed\COM¹",
            r"C:\allowed\AUX ",
            r"C:\allowed\PRN",
            r"C:\allowed\CONOUT$",
            r"C:\allowed\x.",
            r"C:\allowed\x ",
            r"C:\allowed.\x",
            r"C:\allowed\a*b",
            r"C:\allowed\a?b",
            r"C:\allowed\a|b",
            "C:\\allowed\\a\u{1}b",
            "C:\\allowed\\a\0b",
            r"C:allowed\x",
            r"C:",
            r"\allowed\x",
            r"/allowed/x",
            r"D:\allowed\x",
            r"C:\allowedx\y",
            r"C:\allowe",
            r"C:\",
            r"\\srv\share\other",
            r"\\srv\share\proj\..\other",
            r"\\srv\other\proj",
            r"\\srv",
            r"\\srv\\proj",
            r"\\?\UNC\srv\share\x",
            "",
        ];
        for a in attacks {
            let d = g.check(Path::new(a)).expect_err(a);
            assert_eq!(d.code, ErrorCode::ValidationFailed, "{a}");
            assert!(!d.hint.is_empty());
        }
    }

    #[test]
    fn accepted_paths_are_normalized() {
        let g = win(&[r"C:\allowed", r"\\srv\share\proj"]);
        let cases = [
            (r"C:\allowed", r"C:\allowed"),
            (r"C:\allowed\", r"C:\allowed"),
            (r"C:\allowed\x.txt", r"C:\allowed\x.txt"),
            (r"c:\ALLOWED\Sub\x.txt", r"C:\allowed\Sub\x.txt"),
            (r"C:/allowed/sub/x", r"C:\allowed\sub\x"),
            (r"C:\allowed/sub\x", r"C:\allowed\sub\x"),
            (r"C:\allowed\.\sub\\x", r"C:\allowed\sub\x"),
            (r"C:\allowed\sub\..\x", r"C:\allowed\x"),
            (r"C:\allowed\a\b\..\..\x", r"C:\allowed\x"),
            (r"\\?\C:\allowed\x", r"C:\allowed\x"),
            (r"\\?\c:\Allowed\x", r"C:\allowed\x"),
            (r"\\?\UNC\srv\share\proj\x", r"\\srv\share\proj\x"),
            (r"\\SRV\Share\Proj\x", r"\\srv\share\proj\x"),
            (r"//srv/share/proj/a/b", r"\\srv\share\proj\a\b"),
            (r"C:\allowed\console.txt", r"C:\allowed\console.txt"),
            (r"C:\allowed\COM10", r"C:\allowed\COM10"),
            (r"C:\allowed\nullable", r"C:\allowed\nullable"),
            (r"C:\allowed\.hidden", r"C:\allowed\.hidden"),
        ];
        for (input, want) in cases {
            assert_eq!(ok(&g, input), want, "{input}");
        }
    }

    #[test]
    fn root_spelling_and_drive_root() {
        let g = win(&[r"d:\Work\TIA\"]);
        assert_eq!(g.roots(), vec![PathBuf::from(r"D:\Work\TIA")]);
        assert_eq!(ok(&g, r"D:\work\tia\p.ap21"), r"D:\Work\TIA\p.ap21");
        let g = win(&[r"E:\"]);
        assert_eq!(ok(&g, r"e:\x\y"), r"E:\x\y");
        assert!(g.check(Path::new(r"E:\..\x")).is_err());
    }

    #[test]
    fn invalid_roots_rejected() {
        for r in [r"relative\x", r"C:", r"C:\a\NUL", r"\\.\x", ""] {
            let e = PathGuard::with_style(vec![PathBuf::from(r)], PathStyle::Windows).unwrap_err();
            assert_eq!(e.code, ErrorCode::ValidationFailed, "{r}");
        }
    }

    #[test]
    fn no_roots_rejects_everything() {
        let g = win(&[]);
        assert!(g.check(Path::new(r"C:\x")).is_err());
    }

    #[test]
    fn posix_style() {
        let g = PathGuard::with_style(vec![PathBuf::from("/srv/tia")], PathStyle::Posix).unwrap();
        assert_eq!(
            g.check(Path::new("/srv/tia/a/../b")).unwrap(),
            PathBuf::from("/srv/tia/b")
        );
        for a in [
            "/srv/tia/../etc",
            "/srv/TIA/x",
            "srv/tia/x",
            "/srv/tia\\x",
            "/../srv/tia",
            "/srv/tiax",
        ] {
            assert!(g.check(Path::new(a)).is_err(), "{a}");
        }
    }

    #[test]
    fn native_guard_works() {
        let dir = std::env::temp_dir();
        let g = PathGuard::new(vec![dir.clone()]).unwrap();
        let p = g.check(&dir.join("x").join("..").join("y.txt")).unwrap();
        assert!(p.starts_with(&g.roots()[0]));
        assert!(
            g.check(
                &dir.join("..")
                    .join("..")
                    .join("..")
                    .join("..")
                    .join("..")
                    .join("z")
            )
            .is_err()
        );
    }

    fn piece() -> impl Strategy<Value = &'static str> {
        prop::sample::select(vec![
            "allowed", "ALLOWED", "Allowed", "allowed2", "sub", "x.txt", "..", ".", "", "NUL", "con.txt",
            "a:b", "C:", "c:", "D:", "?", "srv", "share", "UNC", "proj", "~1", " ", "x.", "COM3",
        ])
    }

    fn sep() -> impl Strategy<Value = &'static str> {
        prop::sample::select(vec!["\\", "/", "\\\\", "//"])
    }

    fn lead() -> impl Strategy<Value = &'static str> {
        prop::sample::select(vec![
            "",
            "C:\\",
            "c:/",
            "D:\\",
            "\\\\?\\",
            "\\\\",
            "\\\\?\\UNC\\",
            "\\",
            "\\\\.\\",
        ])
    }

    proptest! {
        #[test]
        fn success_implies_inside_allowed_root(
            lead in lead(),
            parts in prop::collection::vec((piece(), sep()), 0..10),
            tail in piece(),
        ) {
            let roots = [r"C:\allowed", r"\\srv\share\proj"];
            let g = win(&roots);
            let mut s = lead.to_owned();
            for (p, sp) in &parts {
                s.push_str(p);
                s.push_str(sp);
            }
            s.push_str(tail);
            if let Ok(out) = g.check(Path::new(&s)) {
                let out = out.to_string_lossy().into_owned();
                prop_assert!(
                    roots.iter().any(|r| starts_with_root(&out, r, '\\')),
                    "{s:?} -> {out:?}"
                );
                prop_assert!(!out.split('\\').any(|c| c == ".." || c == "."));
                // idempotent
                prop_assert_eq!(ok(&g, &out), out.clone());
            }
        }

        #[test]
        fn arbitrary_strings_never_escape(s in "[a-zA-Z0-9:\\\\/. ?$]{0,40}") {
            let g = win(&[r"C:\allowed"]);
            if let Ok(out) = g.check(Path::new(&s)) {
                let out = out.to_string_lossy().into_owned();
                prop_assert!(starts_with_root(&out, r"C:\allowed", '\\'), "{s:?} -> {out:?}");
            }
        }
    }
}
