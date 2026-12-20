//! Bound launcher-managed logs without rotating a standalone user's log file.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const SEGMENT_BYTES: u64 = 4 * 1024 * 1024;

pub struct SessionLog {
    file: File,
    path: PathBuf,
    length: u64,
    limit: Option<u64>,
}

impl SessionLog {
    pub fn open(path: &Path, rotate: bool) -> io::Result<Self> {
        let file = Self::append(path)?;
        let length = file.metadata()?.len();
        Ok(Self {
            file,
            path: path.to_owned(),
            length,
            limit: rotate.then_some(SEGMENT_BYTES),
        })
    }

    fn append(path: &Path) -> io::Result<File> {
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        options.open(path)
    }

    fn rotate(&mut self) -> io::Result<()> {
        let mut previous = self.path.as_os_str().to_owned();
        previous.push(".1");
        self.file.flush()?;
        fs::rename(&self.path, previous)?;
        self.file = Self::append(&self.path)?;
        self.length = 0;
        Ok(())
    }
}

impl Write for SessionLog {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        // The tracing formatter hands us an entire record. Keep the newest
        // records together, even if a debug event describes a large payload.
        let mut record = line;
        if let Some(limit) = self.limit {
            if line.len() as u64 > limit {
                record = b"[oversized log event omitted]\n";
            }
            if self.length.saturating_add(record.len() as u64) > limit {
                self.rotate()?;
            }
        }
        self.file.write_all(record)?;
        self.length = self.length.saturating_add(record.len() as u64);
        Ok(line.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_logs_keep_two_bounded_segments_and_resume_an_existing_file() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("session-1.log");
        let previous = dir.path().join("session-1.log.1");
        fs::write(&path, [b'a'; 40])?;
        let mut log = SessionLog::open(&path, true)?;
        log.limit = Some(64);
        log.write_all(&[b'b'; 24])?;
        assert!(!previous.exists());
        log.write_all(&[b'c'; 45])?;
        assert_eq!(fs::metadata(&previous)?.len(), 64);
        log.write_all(&[b'd'; 80])?;
        assert_eq!(fs::read(&previous)?, [b'c'; 45]);
        assert_eq!(fs::read_to_string(&path)?, "[oversized log event omitted]\n");
        assert_eq!(fs::read_dir(dir.path())?.count(), 2);
        Ok(())
    }

    #[test]
    fn standalone_logging_keeps_appending() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("user.log");
        fs::write(&path, b"original\n")?;
        let mut log = SessionLog::open(&path, false)?;
        log.write_all(b"next\n")?;
        assert_eq!(fs::read_to_string(path)?, "original\nnext\n");
        Ok(())
    }
}
