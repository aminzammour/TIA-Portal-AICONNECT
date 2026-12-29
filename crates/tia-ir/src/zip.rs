//! Minimal ZIP reader for the worker's `.s7dcl.zip` SIMATIC SD exports (stored or DEFLATE entries,
//! no ZIP64, no encryption). The V21 worker packs `ExportAsDocuments` output (`.s7dcl` + `.s7res`)
//! with .NET `ZipArchive`; anything outside that shape is rejected with an error, never guessed.
//! Used by the server (texts of an SD export) and by tia-verify (lad-loop).

/// Upper bound for one inflated entry (SD documents are text; this guards against bombs).
pub const MAX_ENTRY: usize = 64 * 1024 * 1024;

/// One file of the archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipEntry {
    /// Name as stored (`/` separators).
    pub name: String,
    pub data: Vec<u8>,
}

fn u16_at(b: &[u8], at: usize) -> Result<u16, String> {
    let s = b.get(at..at + 2).ok_or("zip: truncated")?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

fn u32_at(b: &[u8], at: usize) -> Result<u32, String> {
    let s = b.get(at..at + 4).ok_or("zip: truncated")?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

/// Reads every file entry (directories are skipped) in central-directory order.
pub fn read_zip(bytes: &[u8]) -> Result<Vec<ZipEntry>, String> {
    const EOCD: u32 = 0x0605_4b50;
    const CEN: u32 = 0x0201_4b50;
    const LOC: u32 = 0x0403_4b50;
    if bytes.len() < 22 {
        return Err("zip: file too short".into());
    }
    // End of central directory: last occurrence, comment at most 64 KiB.
    let min = bytes.len().saturating_sub(22 + 0xFFFF);
    let eocd = (min..=bytes.len() - 22)
        .rev()
        .find(|&i| u32_at(bytes, i).is_ok_and(|s| s == EOCD))
        .ok_or("zip: end of central directory not found")?;
    let count = usize::from(u16_at(bytes, eocd + 10)?);
    let mut at = u32_at(bytes, eocd + 16)? as usize;
    if at == 0xFFFF_FFFF {
        return Err("zip: ZIP64 archives are not supported".into());
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        if u32_at(bytes, at)? != CEN {
            return Err("zip: bad central directory entry".into());
        }
        let flags = u16_at(bytes, at + 8)?;
        let method = u16_at(bytes, at + 10)?;
        let csize = u32_at(bytes, at + 20)? as usize;
        let usize_ = u32_at(bytes, at + 24)? as usize;
        let nlen = usize::from(u16_at(bytes, at + 28)?);
        let elen = usize::from(u16_at(bytes, at + 30)?);
        let clen = usize::from(u16_at(bytes, at + 32)?);
        let local = u32_at(bytes, at + 42)? as usize;
        let name_bytes = bytes.get(at + 46..at + 46 + nlen).ok_or("zip: truncated name")?;
        let name =
            String::from_utf8(name_bytes.to_vec()).map_err(|_| "zip: entry name is not UTF-8".to_owned())?;
        at += 46 + nlen + elen + clen;
        if name.ends_with('/') {
            continue;
        }
        if flags & 1 != 0 {
            return Err(format!("zip: encrypted entry `{name}`"));
        }
        if usize_ > MAX_ENTRY {
            return Err(format!("zip: entry `{name}` is too large"));
        }
        if u32_at(bytes, local)? != LOC {
            return Err(format!("zip: bad local header for `{name}`"));
        }
        let lnlen = usize::from(u16_at(bytes, local + 26)?);
        let lelen = usize::from(u16_at(bytes, local + 28)?);
        let start = local + 30 + lnlen + lelen;
        let raw = bytes
            .get(start..start + csize)
            .ok_or("zip: truncated entry data")?;
        let data = match method {
            0 => raw.to_vec(),
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(raw, MAX_ENTRY)
                .map_err(|e| format!("zip: inflating `{name}` failed: {e:?}"))?,
            m => {
                return Err(format!(
                    "zip: entry `{name}` uses unsupported compression method {m}"
                ));
            }
        };
        if data.len() != usize_ {
            return Err(format!("zip: size mismatch for `{name}`"));
        }
        out.push(ZipEntry { name, data });
    }
    Ok(out)
}

/// Builds a zip like .NET `ZipArchive` does (local headers, central directory, EOCD; CRC not
/// computed, the reader does not check it). Stored entries unless `deflate`. For tests and for the
/// fake worker's SD exports.
pub fn write_zip(files: &[(&str, &[u8])], deflate: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    let len32 = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    let len16 = |n: usize| u16::try_from(n).unwrap_or(u16::MAX);
    for (name, data) in files {
        let (method, payload) = if deflate {
            (8u16, miniz_oxide::deflate::compress_to_vec(data, 6))
        } else {
            (0u16, data.to_vec())
        };
        let offset = len32(out.len());
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&[20, 0, 0, 0]);
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&[0; 8]); // time, date, crc (unchecked)
        out.extend_from_slice(&len32(payload.len()).to_le_bytes());
        out.extend_from_slice(&len32(data.len()).to_le_bytes());
        out.extend_from_slice(&len16(name.len()).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&payload);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&[20, 0, 20, 0, 0, 0]);
        central.extend_from_slice(&method.to_le_bytes());
        central.extend_from_slice(&[0; 8]);
        central.extend_from_slice(&len32(payload.len()).to_le_bytes());
        central.extend_from_slice(&len32(data.len()).to_le_bytes());
        central.extend_from_slice(&len16(name.len()).to_le_bytes());
        central.extend_from_slice(&[0; 12]); // extra len, comment len, disk, int attr, ext attr
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let cd_offset = len32(out.len());
    let cd_len = len32(central.len());
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&len16(files.len()).to_le_bytes());
    out.extend_from_slice(&len16(files.len()).to_le_bytes());
    out.extend_from_slice(&cd_len.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_stored_and_deflated_entries() {
        let doc = "\u{feff}FUNCTION \"X\" : Void\r\nEND_FUNCTION\r\n".repeat(20);
        for deflate in [false, true] {
            let z = write_zip(&[("X.s7dcl", doc.as_bytes()), ("X.s7res", b"res")], deflate);
            let e = read_zip(&z).unwrap();
            assert_eq!(e.len(), 2);
            assert_eq!(e[0].name, "X.s7dcl");
            assert_eq!(e[0].data, doc.as_bytes());
            assert_eq!(e[1].data, b"res");
        }
    }

    #[test]
    fn rejects_garbage_and_truncation() {
        assert!(read_zip(b"not a zip at all, definitely not").is_err());
        let z = write_zip(&[("a.s7dcl", b"hello hello hello")], true);
        assert!(read_zip(&z[..z.len() - 30]).is_err());
        let mut bad = z.clone();
        bad[0] = 0; // local header signature
        assert!(read_zip(&bad).is_err());
    }
}
