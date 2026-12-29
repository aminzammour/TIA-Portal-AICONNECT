//! Minimal ZIP reader for the worker's `.s7dcl.zip` SD exports: [`tia_ir::zip`] (shared with the
//! server, which resolves the texts of an SD export).

use anyhow::Result;

pub use tia_ir::zip::ZipEntry;

/// Reads every file entry (directories are skipped) in central-directory order.
pub fn read_zip(bytes: &[u8]) -> Result<Vec<ZipEntry>> {
    tia_ir::zip::read_zip(bytes).map_err(anyhow::Error::msg)
}

#[cfg(test)]
pub(crate) mod tests {
    /// Builds a zip like .NET `ZipArchive` does.
    pub(crate) fn make_zip(files: &[(&str, &[u8])], deflate: bool) -> Vec<u8> {
        tia_ir::zip::write_zip(files, deflate)
    }
}
