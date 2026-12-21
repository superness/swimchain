//! The node's log file, with a size limit.
//!
//! The app appends everything the node prints to `node.log`. Nothing ever cut
//! that file back, so a chatty node could fill the disk: on 2026-12-21 one grew
//! by about 15 GB an hour. Now the file is set aside as `node.log.1` once it is
//! full, replacing the previous one, so the two together stay within about twice
//! the limit.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Size at which `node.log` is set aside.
const MAX_LOG_BYTES: u64 = 50 * 1024 * 1024;

pub struct NodeLog {
    path: PathBuf,
    limit: u64,
    /// The open file and its size; `None` if it could not be opened.
    file: Mutex<Option<(File, u64)>>,
}

impl NodeLog {
    /// Open the log for appending. One that is already full is set aside first.
    pub fn open(path: PathBuf) -> Self {
        Self::with_limit(path, MAX_LOG_BYTES)
    }

    fn with_limit(path: PathBuf, limit: u64) -> Self {
        let file = Mutex::new(append_to(&path));
        Self { path, limit, file }
    }

    /// Append one line that the node printed.
    pub fn write(&self, line: &str) {
        let timestamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
        let entry = format!("[{} {}] {}\n", timestamp, label(line), line);
        let Ok(mut slot) = self.file.lock() else {
            return;
        };
        if slot.as_ref().is_some_and(|(_, size)| *size >= self.limit) {
            *slot = None; // closed first: Windows will not rename an open file
            set_aside(&self.path);
            *slot = append_to(&self.path);
        }
        if let Some((file, size)) = slot.as_mut() {
            if file.write_all(entry.as_bytes()).is_ok() {
                *size += entry.len() as u64;
            }
        }
    }
}

/// The node writes its whole log to stderr, so the stream says nothing about how
/// serious a line is; the level inside the line does. Lines without a level (a
/// panic, a message from before logging starts) keep the ERROR mark.
fn label(line: &str) -> &'static str {
    let head: String = line.chars().take(48).collect();
    let harmless = [" INFO ", " WARN ", " DEBUG ", " TRACE "];
    if harmless.iter().any(|level| head.contains(level)) {
        "NODE"
    } else {
        "NODE ERROR"
    }
}

fn append_to(path: &Path) -> Option<(File, u64)> {
    match OpenOptions::new().create(true).append(true).open(path) {
        Ok(file) => {
            let size = file.metadata().map(|m| m.len()).unwrap_or(0);
            Some((file, size))
        }
        Err(e) => {
            eprintln!("Failed to open node log file: {}", e);
            None
        }
    }
}

/// Move the full log to `node.log.1`, replacing the one from before. If it cannot
/// be moved, because another program holds it, empty it: the limit comes first.
fn set_aside(path: &Path) {
    let mut old = path.as_os_str().to_owned();
    old.push(".1");
    if std::fs::rename(path, &old).is_err() {
        let _ = OpenOptions::new().write(true).truncate(true).open(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_and_its_predecessor_stay_within_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("node.log");
        let log = NodeLog::with_limit(path.clone(), 10_000);
        for i in 0..2_000 {
            log.write(&format!("[2026-12-21 18:00:00 INFO node] line {i}"));
        }
        let size = |name: &str| std::fs::metadata(dir.path().join(name)).unwrap().len();
        assert!(size("node.log") <= 10_100 && size("node.log.1") <= 10_100);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
        let last = std::fs::read_to_string(&path).unwrap();
        assert!(last.trim_end().ends_with("line 1999"), "the newest line is kept");
    }

    #[test]
    fn a_log_that_is_already_too_big_is_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("node.log");
        std::fs::write(&path, vec![b'x'; 20_000]).unwrap();
        NodeLog::with_limit(path.clone(), 10_000).write("[t INFO node] hello");
        assert!(std::fs::metadata(&path).unwrap().len() < 200);
    }

    #[test]
    fn only_errors_are_marked_as_errors() {
        assert_eq!(label("[2026-12-21 18:05:06 INFO swimchain::node] ok"), "NODE");
        assert_eq!(label("[2026-12-21 18:05:06 WARN swimchain::node] hm"), "NODE");
        assert_eq!(label("[2026-12-21 18:05:06 ERROR swimchain::node] no"), "NODE ERROR");
        assert_eq!(label("thread 'main' panicked at src/main.rs:1"), "NODE ERROR");
    }
}
