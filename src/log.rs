//! Tiny append-only log in the settings folder (`switchboard.log`), trimmed when it grows large.

use std::{
    io::Write,
    time::{SystemTime, UNIX_EPOCH},
};

pub fn line(msg: impl AsRef<str>) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = now.as_secs();
    let stamp = format!(
        "{:02}:{:02}:{:02}.{:03}Z",
        secs / 3600 % 24,
        secs / 60 % 60,
        secs % 60,
        now.subsec_millis()
    );
    let path = crate::config::dir().join("switchboard.log");
    let _ = std::fs::create_dir_all(crate::config::dir());
    if std::fs::metadata(&path).map(|m| m.len() > 256 * 1024).unwrap_or(false) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{stamp} {}", msg.as_ref());
    }
}
