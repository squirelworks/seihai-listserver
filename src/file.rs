//! File replacement for the text-backed profile and buddy stores.
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::Path;

/// Replace a file using an exclusively created sibling temporary file.
/// Creation uses ordinary OpenOptions permissions, as the previous writer did.
/// This does not synchronize file contents or the containing directory.
pub(crate) fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = tempfile::Builder::new().make_in(dir, |candidate| {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(candidate)
    })?;
    tmp.write_all(bytes)?;
    tmp.persist(path).map(drop).map_err(|error| error.error)
}
