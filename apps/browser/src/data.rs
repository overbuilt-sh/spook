//! Where the browser keeps its data.

use std::path::PathBuf;

/// The directory for the user's profile. `SPOOK_PROFILE` names another one.
pub fn profile() -> Option<PathBuf> {
    let variable = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from);
    if let Some(path) = variable("SPOOK_PROFILE") {
        return Some(path);
    }
    let directory = if cfg!(target_os = "macos") {
        std::env::home_dir()?.join("Library/Application Support/Spook")
    } else if cfg!(windows) {
        variable("LOCALAPPDATA")?.join("Spook")
    } else {
        // <https://specifications.freedesktop.org/basedir-spec/latest/>
        let data = variable("XDG_DATA_HOME").filter(|path| path.is_absolute());
        data.or_else(|| Some(std::env::home_dir()?.join(".local/share")))?.join("spook")
    };
    Some(directory.join("Profile"))
}
