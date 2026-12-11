//! DLP transparent encryption (IP-guard SafeDoc and its like). An encrypted file keeps its
//! name, but its content becomes a container that starts with [`HEADER_MAGIC`] and is
//! `4096 + roundup4096(n)` bytes long, always a multiple of [`CIPHER_UNIT`]. Trusted
//! processes get the original content back when they read it; any other process, this one
//! included, reads the container itself. So the header tells an encrypted file from a plain
//! one, with no special API.
//!
//! Folders the driver manages differently list `<name>.IPGSD` containers instead of the
//! originals. Those are recognizable by name and get no badge.
//!
//! Encryption state changes whenever the driver encrypts or decrypts, so every listing
//! reads it again; a watch event on the folder (the size and times change) brings a relist.

use crate::entry::Entry;
use std::io::Read;
use std::path::Path;

/// First bytes of an encrypted file's content (its container header).
pub const HEADER_MAGIC: &[u8] = b"%TSD-Header-###%";

/// Container sizes are this plus the payload rounded up to it (4 KB).
pub const CIPHER_UNIT: u64 = 4096;

/// Whether the file `name` in `dir` is encrypted: `size` (the listing's size, free) is a
/// container size, a multiple of [`CIPHER_UNIT`] and at least one unit, and the content
/// starts with [`HEADER_MAGIC`]. Only about one file in 4096 has such a size, so hardly any
/// is opened, and the header keeps those from being marked by chance.
pub fn encrypted_in_place(dir: &Path, name: &str, size: u64) -> bool {
    size >= CIPHER_UNIT && size % CIPHER_UNIT == 0 && starts_with_header(&dir.join(name))
}

/// Whether `path`'s content starts with [`HEADER_MAGIC`]; `false` when it can't be read.
fn starts_with_header(path: &Path) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut buf = [0u8; HEADER_MAGIC.len()];
    match file.read(&mut buf) {
        Ok(n) if n >= buf.len() => buf == HEADER_MAGIC,
        _ => false,
    }
}

impl Entry {
    /// Encrypted by DLP: an encrypted file that keeps its name (see [`encrypted_in_place`]).
    /// Found while listing on Windows. Other sources (search results, other platforms)
    /// leave it `false`.
    pub fn is_dlp(&self) -> bool {
        self.dlp_container
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::EntryKind;

    #[test]
    fn cipher_header() {
        let dir = std::env::temp_dir().join(format!("arke-dlp-header-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let container = |name: &str, bytes: &[u8]| {
            let mut content = HEADER_MAGIC.to_vec();
            content.extend_from_slice(bytes);
            content.resize(8192, 0);
            std::fs::write(dir.join(name), content).unwrap();
        };
        container("secret.xls", b"cipher text");
        std::fs::write(dir.join("plain.xls"), b"PK\x03\x04plain zip").unwrap();
        std::fs::write(dir.join("tiny.xls"), b"%TSD-Head").unwrap();

        assert!(encrypted_in_place(&dir, "secret.xls", 8192));
        // A file of the same size whose content isn't a container.
        assert!(!encrypted_in_place(&dir, "plain.xls", 8192));
        // Other sizes are never containers, so they aren't even opened.
        assert!(!encrypted_in_place(&dir, "secret.xls", 4097));
        assert!(!encrypted_in_place(&dir, "secret.xls", 0));
        // Missing and shorter-than-header files.
        assert!(!encrypted_in_place(&dir, "missing.xls", 4096));
        assert!(!starts_with_header(&dir.join("tiny.xls")));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn dlp_entry() {
        let plain = Entry::new("report.xlsx", EntryKind::File, 20480, None, 0);
        assert!(!plain.is_dlp());
        // Found while listing.
        let mut secret = Entry::new("report.xlsx", EntryKind::File, 20480, None, 0);
        secret.dlp_container = true;
        assert!(secret.is_dlp());
        // A `.IPGSD` container is recognizable by its name and gets no badge.
        let container = Entry::new("Report.xlsx.IPGSD", EntryKind::File, 24576, None, 0);
        assert!(!container.is_dlp());
    }
}
