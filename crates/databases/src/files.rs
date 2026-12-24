//! Where the files of storage keys are.
//!
//! What stores things only gets files that are open, and never learns their
//! paths, so another process can be the one that opens them.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::path::PathBuf;
use std::sync::Arc;

/// Files by storage key. A key has either one file or many `parts`, which have
/// names of lowercase letters and digits.
pub trait Archive: Send + Sync {
    /// Opens a file for reading and writing, and makes it if there is none.
    fn open(&self, key: &str, part: Option<&str>) -> io::Result<File>;

    /// Removes a file if there is one. Without a part, that is all of the key.
    fn remove(&self, key: &str, part: Option<&str>) -> io::Result<()>;

    /// Gives a file that is damaged another name.
    fn put_aside(&self, key: &str, part: Option<&str>) -> io::Result<()>;

    /// Opens an empty file that [`Archive::replace`] puts in place of that of a key.
    fn draft(&self, key: &str) -> io::Result<File>;

    /// Makes the draft the file of a key. Whatever happens, either all of it is
    /// there afterwards or what was there before.
    fn replace(&self, key: &str) -> io::Result<()>;

    /// How many bytes a key has, or `None` if it has no files.
    fn size(&self, key: &str) -> Option<u64>;

    /// The same for all keys.
    fn sizes(&self) -> BTreeMap<String, u64>;

    /// The parts of a key and how many bytes each has.
    fn parts(&self, key: &str) -> io::Result<Vec<(String, u64)>>;
}

/// What one storage key has in an archive.
#[derive(Clone)]
pub struct Drawer {
    archive: Arc<dyn Archive>,
    key: String,
}

impl Drawer {
    /// There is none for keys that are too long, whose things are only in memory.
    pub fn new(archive: Option<&Arc<dyn Archive>>, key: &str) -> Option<Self> {
        let archive = archive.filter(|_| file_name(key).is_some())?.clone();
        Some(Self { archive, key: key.to_owned() })
    }

    pub fn open(&self, part: Option<&str>) -> io::Result<File> {
        self.archive.open(&self.key, part)
    }

    /// Removes a file, or all of them. Nobody could do anything about it if that
    /// fails.
    pub fn remove(&self, part: Option<&str>) {
        if let Err(error) = self.archive.remove(&self.key, part) {
            eprintln!("could not remove what {self} stored: {error}");
        }
    }

    /// All of the only file, or nothing if there is none.
    pub fn read(&self) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        if self.size().is_some() {
            self.open(None)?.read_to_end(&mut bytes)?;
        }
        Ok(bytes)
    }

    pub fn put_aside(&self, part: Option<&str>) -> io::Result<()> {
        self.archive.put_aside(&self.key, part)
    }

    /// Replaces the only file, so that it is never half written.
    pub fn write(&self, bytes: &[u8]) -> io::Result<()> {
        let mut file = self.archive.draft(&self.key)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        self.archive.replace(&self.key)
    }

    pub fn size(&self) -> Option<u64> {
        self.archive.size(&self.key)
    }

    pub fn parts(&self) -> io::Result<Vec<(String, u64)>> {
        self.archive.parts(&self.key)
    }
}

impl std::fmt::Display for Drawer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.key)
    }
}

/// An archive in a directory, which has to be there.
pub struct Folder(PathBuf);

/// Goes before the name of what is damaged. No name for a key has it.
const ASIDE: char = '~';
/// The same for what is not complete.
const DRAFT: char = '+';

impl Folder {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self(directory.into())
    }

    /// Who asks may be lying, so nothing leads out of the directory.
    fn path(&self, key: &str, part: Option<&str>, prefix: &str) -> io::Result<PathBuf> {
        let is_good = |part: &str| {
            !part.is_empty()
                && part.len() <= 32
                && part.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9'))
        };
        let name = file_name(key).filter(|_| part.is_none_or(is_good)).ok_or(ErrorKind::InvalidInput)?;
        Ok(match part {
            None => self.0.join(format!("{prefix}{name}")),
            Some(part) => self.0.join(name).join(format!("{prefix}{part}")),
        })
    }
}

fn remove(path: &std::path::Path) -> io::Result<()> {
    let result = match fs::symlink_metadata(path) {
        Ok(data) if data.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(error) => Err(error),
    };
    result.or_else(|error| if error.kind() == ErrorKind::NotFound { Ok(()) } else { Err(error) })
}

/// How many bytes a file has, or all files in a directory.
fn size_of(path: &std::path::Path) -> io::Result<u64> {
    let data = path.metadata()?;
    if !data.is_dir() {
        return Ok(data.len());
    }
    Ok(fs::read_dir(path)?.flatten().map(|file| file.metadata().map_or(0, |data| data.len())).sum())
}

impl Archive for Folder {
    fn open(&self, key: &str, part: Option<&str>) -> io::Result<File> {
        let path = self.path(key, part, "")?;
        if part.is_some() {
            // Whoever is late must not bring a directory back that was removed
            // along with all that is around it.
            match fs::create_dir(self.path(key, None, "")?) {
                Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
                _ => {}
            }
        }
        File::options().read(true).write(true).create(true).truncate(false).open(path)
    }

    fn remove(&self, key: &str, part: Option<&str>) -> io::Result<()> {
        remove(&self.path(key, part, &ASIDE.to_string())?)?;
        remove(&self.path(key, part, &DRAFT.to_string())?)?;
        remove(&self.path(key, part, "")?)
    }

    fn put_aside(&self, key: &str, part: Option<&str>) -> io::Result<()> {
        fs::rename(self.path(key, part, "")?, self.path(key, part, &ASIDE.to_string())?)
    }

    fn draft(&self, key: &str) -> io::Result<File> {
        let path = self.path(key, None, &DRAFT.to_string())?;
        File::options().read(true).write(true).create(true).truncate(true).open(path)
    }

    fn replace(&self, key: &str) -> io::Result<()> {
        fs::rename(self.path(key, None, &DRAFT.to_string())?, self.path(key, None, "")?)
    }

    fn size(&self, key: &str) -> Option<u64> {
        size_of(&self.path(key, None, "").ok()?).ok()
    }

    fn sizes(&self) -> BTreeMap<String, u64> {
        let known =
            |file: fs::DirEntry| Some((key_of(file.file_name().to_str()?)?, size_of(&file.path()).ok()?));
        fs::read_dir(&self.0).into_iter().flatten().flatten().filter_map(known).collect()
    }

    fn parts(&self, key: &str) -> io::Result<Vec<(String, u64)>> {
        let files = match fs::read_dir(self.path(key, None, "")?) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            files => files?,
        };
        let known =
            |file: fs::DirEntry| Some((file.file_name().into_string().ok()?, file.metadata().ok()?.len()));
        Ok(files.flatten().filter_map(known).collect())
    }
}

/// The name of the file for a storage key, which has characters that file names
/// should not, unless that would be too long.
pub fn file_name(key: &str) -> Option<String> {
    // These lead to other directories.
    if matches!(key, "" | "." | "..") {
        return None;
    }
    let mut name = String::new();
    for byte in key.bytes() {
        match byte {
            b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-' => name.push(byte.into()),
            byte => name += &format!("%{byte:02x}"),
        }
    }
    (name.len() <= 250).then_some(name)
}

/// The storage key that a file is for, if it is one of these.
pub fn key_of(name: &str) -> Option<String> {
    let mut parts = name.split('%');
    let mut key = parts.next()?.to_owned();
    for part in parts {
        key.push(u8::from_str_radix(part.get(..2)?, 16).ok()?.into());
        key += &part[2..];
    }
    (file_name(&key)? == name).then_some(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_stand_for_keys() {
        let key = "https://a-b.example:8443 https://c.example";
        let name = file_name(key).unwrap();
        assert_eq!(name, "https%3a%2f%2fa-b.example%3a8443%20https%3a%2f%2fc.example");
        assert_eq!(key_of(&name).as_deref(), Some(key));
        assert_eq!((key_of("~a"), key_of("a.damaged%"), file_name(&"a".repeat(251))), (None, None, None));
    }

    #[test]
    fn nothing_leads_out_of_a_folder() {
        let directory = std::env::temp_dir().join(format!("spook-folder-{}", std::process::id()));
        let inside = directory.join("inside");
        fs::create_dir_all(&inside).unwrap();
        fs::write(directory.join("secret"), "secret").unwrap();
        let folder = Folder::new(&inside);
        for (key, part) in [("..", None), (".", None), ("", None), ("..", Some("secret")), ("a", Some(".."))]
        {
            assert!(folder.open(key, part).is_err(), "{key} {part:?}");
            assert!(folder.remove(key, part).is_err() && folder.put_aside(key, part).is_err());
            assert_eq!(folder.size(key).filter(|_| part.is_none()), None);
        }
        for (key, part) in [("../secret", None), ("a", Some("../../secret")), ("a", Some("/secret"))] {
            if let Ok(file) = folder.open(key, part) {
                assert_eq!(file.metadata().unwrap().len(), 0);
            }
        }
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 2);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn folders_keep_files() {
        let directory = std::env::temp_dir().join(format!("spook-folder-keeps-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        let folder = Folder::new(&directory);
        assert_eq!((folder.size("a"), folder.parts("a").unwrap().len()), (None, 0));
        folder.remove("a", None).unwrap();
        for (key, part) in [("one", None), ("many", Some("1")), ("many", Some("index"))] {
            io::Write::write_all(&mut folder.open(key, part).unwrap(), b"abc").unwrap();
        }
        assert_eq!(folder.sizes(), [("many".to_owned(), 6), ("one".to_owned(), 3)].into());
        // What is damaged is not found, but goes along with the rest.
        folder.put_aside("one", None).unwrap();
        folder.put_aside("many", Some("index")).unwrap();
        assert_eq!((folder.size("one"), fs::read_dir(&directory).unwrap().count()), (None, 2));
        folder.remove("one", None).unwrap();
        folder.remove("many", None).unwrap();
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 0);
        fs::remove_dir_all(directory).unwrap();
    }
}
