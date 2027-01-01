//! Files that the user gives to pages.

use serde::{Deserialize, Serialize};
use spook_engine::{ChosenFile, FILE_KINDS, Modifiers};
use std::path::{Path, PathBuf};

/// Files that the user drops on a page, and where.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Dropped {
    pub paths: Vec<PathBuf>,
    /// In the pane, and later in the page.
    pub at: [f32; 2],
    pub modifiers: Modifiers,
}

/// The types of files, as far as pages may know them before they are dropped.
pub fn kinds(paths: &[PathBuf]) -> Vec<String> {
    let kind = |path: &PathBuf| match path.file_name().and_then(|name| name.to_str()) {
        Some(name) if !path.is_dir() => spook_engine::kind_of_file(name).to_owned(),
        _ => String::new(),
    };
    paths.iter().map(kind).collect()
}

/// A path with the same [`kinds`] and nothing else of this one, for processes that
/// must not know more yet.
pub fn stand_in(path: &Path) -> PathBuf {
    if path.is_dir() {
        return PathBuf::new();
    }
    let mut other = PathBuf::from("file");
    if let Some(ending) = path.extension() {
        other.set_extension(ending);
    }
    other
}

/// The endings of files that a page accepts, or none if those are not known
/// and the user can choose any.
pub fn endings(accept: &[String]) -> Vec<String> {
    let mut endings: Vec<String> = Vec::new();
    for wanted in accept {
        if let Some(end) = wanted.strip_prefix('.') {
            endings.push(end.to_owned());
            continue;
        }
        let is_meant = |kind: &str| match wanted.strip_suffix('*') {
            Some(start) => kind.starts_with(start) && start.ends_with('/'),
            None => kind == wanted,
        };
        let known: Vec<_> = FILE_KINDS.iter().filter(|(_, kind)| is_meant(kind)).collect();
        if known.is_empty() {
            return Vec::new();
        }
        endings.extend(known.into_iter().map(|(end, _)| (*end).to_owned()));
    }
    endings.sort();
    endings.dedup();
    endings
}

/// What the user chose, or why that cannot be read. What is in the files is read
/// later, once a page wants it.
pub fn read(paths: &[PathBuf]) -> Result<Vec<ChosenFile>, String> {
    let mut files = Vec::new();
    for path in paths {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let failed = |error: std::io::Error| format!("“{name}” could not be read: {error}");
        let about = std::fs::metadata(path).map_err(failed)?;
        // Now is the time to say so if that is not allowed.
        if about.is_dir() {
            std::fs::read_dir(path).map_err(failed)?;
        } else if about.is_file() {
            std::fs::File::open(path).map_err(failed)?;
        } else {
            return Err(format!("“{name}” is not a file"));
        }
        files.push(ChosenFile::at(path).map_err(failed)?);
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_say_what_they_accept() {
        let endings = |accept: &[&str]| endings(&accept.iter().map(|&a| a.to_owned()).collect::<Vec<_>>());
        assert_eq!(endings(&[".pdf", "image/jpeg"]), ["jpeg", "jpg", "pdf"]);
        assert!(endings(&["image/*"]).contains(&"webp".to_owned()));
        assert!(endings(&["image/png", "application/x-unknown"]).is_empty());
        assert!(endings(&[]).is_empty());
    }

    #[test]
    fn stand_ins_only_tell_the_kind() {
        let paths = ["/home/me/secret.PDF", "/home/me/no-ending", "/"].map(PathBuf::from);
        let others: Vec<PathBuf> = paths.iter().map(|path| stand_in(path)).collect();
        assert_eq!(others, ["file.PDF", "file", ""].map(PathBuf::from));
        assert_eq!(kinds(&others), kinds(&paths));
    }

    #[test]
    fn files_are_read_with_their_kind() {
        let path = std::env::temp_dir().join(format!("spook-files-{}.PDF", std::process::id()));
        std::fs::write(&path, "hello").unwrap();
        let files = read(std::slice::from_ref(&path)).unwrap();
        assert_eq!(files[0].kind, "application/pdf");
        assert_eq!((files[0].bytes.len(), files[0].bytes.read().unwrap()), (5, b"hello".to_vec()));
        assert!(files[0].modified > 1.6e12);
        std::fs::remove_file(&path).unwrap();
        assert!(read(&[path]).is_err());
    }
}
