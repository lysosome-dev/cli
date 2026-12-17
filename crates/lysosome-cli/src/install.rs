//! How this binary was installed, for the `--version` line and issue reports.
//! Best effort: `None` when it can't be told, and then nothing is printed.

use std::path::Path;

/// `Homebrew`, `cargo` or `release binary`, or `None` when unknown.
pub fn method() -> Option<&'static str> {
    let exe = std::env::current_exe().ok()?;
    let home = dirs::home_dir();
    classify(&exe, home.as_deref())
}

fn classify(exe: &Path, home: Option<&Path>) -> Option<&'static str> {
    let exe = std::fs::canonicalize(exe).unwrap_or_else(|_| exe.to_path_buf());
    let text = exe.to_string_lossy();
    if text.contains("/Cellar/") || text.contains("/homebrew/") || text.contains("/linuxbrew/") {
        return Some("Homebrew");
    }
    let home = home?;
    let cargo_home = std::env::var_os("CARGO_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| home.join(".cargo"));
    let canonical = std::fs::canonicalize(&cargo_home).unwrap_or_else(|_| cargo_home.clone());
    if !exe.starts_with(canonical.join("bin")) {
        return None;
    }
    // `cargo install` records the crate; the release installer leaves a receipt.
    let crates = std::fs::read_to_string(cargo_home.join(".crates.toml")).unwrap_or_default();
    if crates.contains("\"lysosome ") {
        return Some("cargo");
    }
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".config"));
    config
        .join("lysosome/lysosome-receipt.json")
        .exists()
        .then_some("release binary")
}

#[cfg(test)]
mod tests {
    use super::classify;
    use std::path::Path;

    #[test]
    fn homebrew_by_path() {
        assert_eq!(
            classify(
                Path::new("/opt/homebrew/Cellar/lysosome/1/bin/lysosome"),
                None
            ),
            Some("Homebrew")
        );
    }

    #[test]
    fn unknown_elsewhere() {
        assert_eq!(
            classify(Path::new("/tmp/x/lysosome"), Some(Path::new("/home/u"))),
            None
        );
    }
}
