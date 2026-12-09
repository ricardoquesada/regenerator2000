//! Atomic file writing helpers shared by `unpacker_compare_all` and `unpack_corpus`.

use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::Path;
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};

/// Writes `data` to `path` via a sibling temporary file and atomic rename.
///
/// # Errors
///
/// Returns an [`io::Error`] if the temporary file cannot be created or written,
/// or if renaming the temporary file to `path` fails.
pub fn write_file_atomically(path: &Path, data: &[u8]) -> io::Result<()> {
    static ATOMIC_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
    const MAX_TEMP_ATTEMPTS: usize = 64;

    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("temp");
    let process_id = process::id();

    for _ in 0..MAX_TEMP_ATTEMPTS {
        let sequence = ATOMIC_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let temp_path = parent.join(format!(".{file_name}.{process_id}.{sequence}.tmp"));
        let file = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };

        let write_result = {
            let mut writer = file;
            writer.write_all(data).and_then(|()| writer.flush())
        };
        if let Err(e) = write_result {
            let _ = fs::remove_file(&temp_path);
            return Err(e);
        }

        if let Err(e) = fs::rename(&temp_path, path) {
            let _ = fs::remove_file(&temp_path);
            return Err(e);
        }

        return Ok(());
    }

    Err(io::Error::new(
        ErrorKind::AlreadyExists,
        "exhausted temporary filename slots for atomic write",
    ))
}
