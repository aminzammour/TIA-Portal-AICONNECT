//! Tag lists. The protocol has no tag-table file export; tables are read through `tags.list_tags`
//! (`{tags:[{name,datatype,address,comment?}]}`), so the analysis input is that JSON, saved as
//! `<table>.tags.json` (optionally with a top-level `name` for the table).

use serde::Deserialize;

use crate::model::{SourceDoc, SourceFormat, Tag, TagTable, Unit};

/// A `*.tags.json` document.
pub struct TagsJsonDoc<'a>(pub &'a str);

#[derive(Deserialize)]
struct Raw {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    table: Option<String>,
    tags: Vec<Tag>,
}

/// Table name from a file path: file stem without `.tags`.
pub fn table_name_from_path(file: &str) -> String {
    let base = file.rsplit('/').next().unwrap_or(file);
    let base = base.strip_suffix(".json").unwrap_or(base);
    base.strip_suffix(".tags").unwrap_or(base).to_string()
}

impl SourceDoc for TagsJsonDoc<'_> {
    fn format(&self) -> SourceFormat {
        SourceFormat::TagsJson
    }
    fn units(&self, file: &str) -> Result<Vec<Unit>, String> {
        let raw: Raw = serde_json::from_str(self.0).map_err(|e| format!("tags JSON: {e}"))?;
        let name = raw
            .name
            .or(raw.table)
            .unwrap_or_else(|| table_name_from_path(file));
        Ok(vec![Unit::TagTable(TagTable {
            name,
            file: file.into(),
            tags: raw.tags,
        })])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_list_tags_shape() {
        let src =
            r#"{"name":"Default tag table","tags":[{"name":"Start","datatype":"Bool","address":"%I0.0"}]}"#;
        let u = TagsJsonDoc(src).units("t/Default tag table.tags.json").unwrap();
        let Unit::TagTable(t) = &u[0] else { panic!() };
        assert_eq!(t.name, "Default tag table");
        assert_eq!(t.tags[0].address, "%I0.0");
        let u = TagsJsonDoc(r#"{"tags":[]}"#).units("x/Motors.tags.json").unwrap();
        let Unit::TagTable(t) = &u[0] else { panic!() };
        assert_eq!(t.name, "Motors");
    }
}
