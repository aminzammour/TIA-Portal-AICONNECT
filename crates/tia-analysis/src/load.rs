//! Loading an export directory into a [`Project`]: files are read, hashed and parsed in parallel
//! (rayon); parse results are cached by content hash, so re-analysing an export set after a small
//! change re-parses only the changed files.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rayon::prelude::*;
use sha2::{Digest, Sha256};

use crate::model::{
    BlockKind, CallTarget, LoadDiagnostic, Project, Scope, SourceDoc, SourceFile, SourceFormat, Unit,
};
use crate::source::{SclDoc, SdDoc};
use crate::tags::TagsJsonDoc;
use crate::xml::XmlDoc;

/// Loader errors.
#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    /// The directory could not be read.
    #[error("cannot read {path}: {message}")]
    Io {
        /// Path.
        path: String,
        /// OS message.
        message: String,
    },
}

/// Format of a file by name, or `None` when it is not an analysis input.
pub fn detect_format(path: &str) -> Option<SourceFormat> {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".xml") {
        Some(SourceFormat::Xml)
    } else if lower.ends_with(".scl") {
        Some(SourceFormat::Scl)
    } else if lower.ends_with(".s7dcl") {
        Some(SourceFormat::Sd)
    } else if lower.ends_with(".json") {
        Some(SourceFormat::TagsJson)
    } else {
        None
    }
}

/// Parses one document with the reader for `format`.
pub fn parse_document(format: SourceFormat, text: &str, file: &str) -> Result<Vec<Unit>, String> {
    match format {
        SourceFormat::Xml => XmlDoc(text).units(file),
        SourceFormat::Scl => SclDoc(text).units(file),
        SourceFormat::Sd => SdDoc(text).units(file),
        SourceFormat::TagsJson => TagsJsonDoc(text).units(file),
    }
}

type Parsed = Arc<Result<Vec<Unit>, String>>;

/// Parser with a content-hash cache. Cheap to share (`&Loader` is `Sync`).
#[derive(Default)]
pub struct Loader {
    cache: Mutex<HashMap<(String, String), Parsed>>,
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn walk(dir: &Path, root: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<(), LoadError> {
    let rd = std::fs::read_dir(dir).map_err(|e| LoadError::Io {
        path: dir.display().to_string(),
        message: e.to_string(),
    })?;
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(&p, root, out)?;
        } else if let Ok(rel) = p.strip_prefix(root) {
            let rel = rel.to_string_lossy().replace('\\', "/");
            if detect_format(&rel).is_some() {
                out.push((rel, p));
            }
        }
    }
    Ok(())
}

impl Loader {
    /// New empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of cached parse results.
    pub fn cached(&self) -> usize {
        self.cache.lock().map(|c| c.len()).unwrap_or(0)
    }

    /// Loads every `.xml`, `.scl`, `.s7dcl` and `.json` file under `dir` (recursively).
    pub fn load_dir(&self, dir: &Path) -> Result<Project, LoadError> {
        let mut paths = Vec::new();
        walk(dir, dir, &mut paths)?;
        let files: Vec<(String, Result<Vec<u8>, String>)> = paths
            .into_par_iter()
            .map(|(rel, p)| (rel, std::fs::read(&p).map_err(|e| e.to_string())))
            .collect();
        let mut ok = Vec::new();
        let mut diags = Vec::new();
        for (rel, r) in files {
            match r {
                Ok(b) => ok.push((rel, b)),
                Err(m) => diags.push(LoadDiagnostic {
                    file: rel,
                    message: m,
                }),
            }
        }
        let mut p = self.load_bytes(ok);
        p.diagnostics.extend(diags);
        p.diagnostics.sort_by(|a, b| a.file.cmp(&b.file));
        Ok(p)
    }

    /// Loads in-memory files `(relative path, content)`.
    pub fn load_files<S: AsRef<str>>(&self, files: &[(S, S)]) -> Project {
        self.load_bytes(
            files
                .iter()
                .map(|(p, t)| (p.as_ref().to_string(), t.as_ref().as_bytes().to_vec()))
                .collect(),
        )
    }

    fn load_bytes(&self, files: Vec<(String, Vec<u8>)>) -> Project {
        let parsed: Vec<(SourceFile, Arc<str>, Parsed)> = files
            .into_par_iter()
            .filter_map(|(rel, bytes)| {
                let format = detect_format(&rel)?;
                let sha = sha256_hex(&bytes);
                let decoded = String::from_utf8_lossy(&bytes);
                let bom = decoded.starts_with('\u{feff}');
                let text: Arc<str> = Arc::from(decoded.strip_prefix('\u{feff}').unwrap_or(&decoded));
                let sf = SourceFile {
                    path: rel.clone(),
                    format,
                    sha256: sha.clone(),
                    bytes: bytes.len() as u64,
                    bom,
                };
                let key = (sha, rel.clone());
                if let Some(hit) = self.cache.lock().ok().and_then(|c| c.get(&key).cloned()) {
                    return Some((sf, text, hit));
                }
                let res: Parsed = Arc::new(parse_document(format, &text, &rel));
                if let Ok(mut c) = self.cache.lock() {
                    c.insert(key, res.clone());
                }
                Some((sf, text, res))
            })
            .collect();
        let mut project = Project::default();
        for (sf, text, res) in parsed {
            match res.as_ref() {
                Ok(units) => {
                    for u in units.iter().cloned() {
                        match u {
                            Unit::Block(b) => project.blocks.push(b),
                            Unit::Udt(t) => project.udts.push(t),
                            Unit::TagTable(t) => project.tag_tables.push(t),
                        }
                    }
                }
                Err(m) => project.diagnostics.push(LoadDiagnostic {
                    file: sf.path.clone(),
                    message: m.clone(),
                }),
            }
            project.texts.insert(sf.path.clone(), text);
            project.files.push(sf);
        }
        finalize(&mut project);
        project
    }
}

/// Sorts, removes duplicates (reported), classifies DBs and computes the project hash.
pub fn finalize(p: &mut Project) {
    p.files.sort_by(|a, b| a.path.cmp(&b.path));
    p.blocks
        .sort_by(|a, b| a.name.cmp(&b.name).then(a.file.cmp(&b.file)));
    p.udts
        .sort_by(|a, b| a.name.cmp(&b.name).then(a.file.cmp(&b.file)));
    p.tag_tables
        .sort_by(|a, b| a.name.cmp(&b.name).then(a.file.cmp(&b.file)));
    let mut dups = Vec::new();
    p.blocks.dedup_by(|b, a| {
        let d = a.name == b.name;
        if d {
            dups.push(LoadDiagnostic {
                file: b.file.clone(),
                message: format!("duplicate block {:?} (also in {})", b.name, a.file),
            });
        }
        d
    });
    p.udts.dedup_by(|b, a| {
        let d = a.name == b.name;
        if d {
            dups.push(LoadDiagnostic {
                file: b.file.clone(),
                message: format!("duplicate UDT {:?} (also in {})", b.name, a.file),
            });
        }
        d
    });
    p.diagnostics.extend(dups);
    // Instance DB classification: SCL/SD DB sources name their FB or UDT after the header.
    let fbs: Vec<String> = p
        .blocks
        .iter()
        .filter(|b| b.kind == BlockKind::Fb)
        .map(|b| b.name.clone())
        .collect();
    for b in p.blocks.iter_mut() {
        if b.kind == BlockKind::GlobalDb
            && let Some(t) = &b.db_type
            && fbs.iter().any(|f| f == t)
        {
            b.kind = BlockKind::InstanceDb;
        }
    }
    // SimaticML instance DBs: the FB comes from call sites (`CallInfo/@Name` + global `Instance`).
    let mut idb_of: Vec<(String, String)> = Vec::new();
    for b in &p.blocks {
        for n in &b.networks {
            for c in &n.calls {
                if let (CallTarget::Block { name }, Some(inst)) = (&c.target, &c.instance)
                    && inst.scope == Scope::Global
                    && inst.components.len() == 1
                {
                    idb_of.push((inst.root().to_string(), name.clone()));
                }
            }
        }
    }
    for b in p.blocks.iter_mut() {
        if b.kind == BlockKind::InstanceDb
            && b.db_type.is_none()
            && let Some((_, fb)) = idb_of.iter().find(|(i, _)| *i == b.name)
        {
            b.db_type = Some(fb.clone());
        }
    }
    let mut h = Sha256::new();
    for f in &p.files {
        h.update(f.path.as_bytes());
        h.update([0]);
        h.update(f.sha256.as_bytes());
        h.update([0]);
    }
    p.hash = hex::encode(h.finalize());
}
