//! Mount points, from the kernel.

use std::path::PathBuf;

/// Every mount point; `None` if the kernel's list can't be read.
#[cfg(target_os = "linux")]
pub(crate) fn mount_points() -> Option<Vec<PathBuf>> {
    let info = std::fs::read_to_string("/proc/self/mountinfo").ok()?;
    Some(
        info.lines()
            .filter_map(|l| l.split(' ').nth(4))
            .map(|m| PathBuf::from(unescape_mountinfo(m)))
            .collect(),
    )
}

/// Only Linux lists them; no Docker engine runs natively anywhere else.
#[cfg(not(target_os = "linux"))]
pub(crate) fn mount_points() -> Option<Vec<PathBuf>> {
    Some(Vec::new())
}

#[cfg(target_os = "linux")]
fn unescape_mountinfo(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 4], 8) {
                out.push(v);
                i += 4;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
