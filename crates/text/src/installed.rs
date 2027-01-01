//! Finds the fonts that are installed, without reading all of each file.

use crate::files::FontFile;
use fontdb::{Database, FaceInfo, Source};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// How deep folders with fonts can be in each other.
const MAX_DEPTH: usize = 16;
/// What the name and the looks of a font come from.
const NAMES: [[u8; 4]; 4] = [*b"name", *b"OS/2", *b"post", *b"head"];

/// Where the system and its users keep fonts.
fn folders() -> Vec<PathBuf> {
    let home = std::env::home_dir().unwrap_or_default();
    let mut folders: Vec<PathBuf> = Vec::new();
    if cfg!(target_os = "macos") {
        folders.extend(["/Library/Fonts", "/System/Library/Fonts"].map(PathBuf::from));
        // Those that the system downloads.
        for entry in std::fs::read_dir("/System/Library/AssetsV2").into_iter().flatten().flatten() {
            if entry.file_name().to_string_lossy().starts_with("com_apple_MobileAsset_Font") {
                folders.push(entry.path());
            }
        }
        folders.extend(["/Network/Library/Fonts".into(), home.join("Library/Fonts")]);
    } else {
        folders.extend(["/usr/share/fonts", "/usr/local/share/fonts"].map(PathBuf::from));
        folders.extend([".fonts", ".local/share/fonts"].map(|folder| home.join(folder)));
    }
    folders
}

/// What a process has to read to find and use fonts: their folders, and where
/// links in these lead to.
pub fn font_paths() -> Vec<PathBuf> {
    let home = std::env::home_dir().unwrap_or_default();
    let (mut paths, mut left) = (HashSet::new(), Vec::new());
    left.extend(folders().into_iter().map(|folder| (folder, MAX_DEPTH)));
    while let Some((path, depth)) = left.pop() {
        // Whoever links to all of their files does not mean to show them to pages.
        let Ok(path) = path.canonicalize() else { continue };
        if home.starts_with(&path) || !paths.insert(path.clone()) {
            continue;
        }
        // The system's own do not lead anywhere else.
        if !path.starts_with("/System") {
            links(&path, depth, &mut left);
        }
    }
    paths.into_iter().collect()
}

fn links(folder: &Path, depth: usize, found: &mut Vec<(PathBuf, usize)>) {
    let Some(depth) = depth.checked_sub(1) else { return };
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        match entry.file_type() {
            Ok(kind) if kind.is_symlink() => found.push((entry.path(), depth)),
            Ok(kind) if kind.is_dir() => links(&entry.path(), depth, found),
            _ => {}
        }
    }
}

fn collect(folder: &Path, depth: usize, seen: &mut HashSet<PathBuf>, files: &mut Vec<PathBuf>) {
    let Some(depth) = depth.checked_sub(1) else { return };
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let mut path = entry.path();
        let Ok(mut kind) = entry.file_type() else { continue };
        if kind.is_symlink() {
            let Ok(target) = path.canonicalize() else { continue };
            let Ok(metadata) = target.metadata() else { continue };
            (path, kind) = (target, metadata.file_type());
        }
        if kind.is_dir() {
            if seen.insert(path.clone()) {
                collect(&path, depth, seen, files);
            }
        } else if path.extension().and_then(|end| end.to_str()).is_some_and(|end| {
            ["ttf", "ttc", "otf", "otc"].iter().any(|known| end.eq_ignore_ascii_case(known))
        }) && seen.insert(path.clone())
        {
            files.push(path);
        }
    }
}

fn faces_in(path: &Path) -> impl Iterator<Item = FaceInfo> {
    (0..FontFile::count(path)).filter_map(move |index| {
        let data = FontFile::open(path, index)?.read(|tag| NAMES.contains(tag))?;
        let mut database = Database::new();
        database.load_font_source(Source::Binary(Arc::new(data)));
        let mut face = database.faces().next()?.clone();
        (face.source, face.index) = (Source::File(path.into()), index);
        Some(face)
    })
}

pub fn faces() -> Vec<FaceInfo> {
    let (mut seen, mut files) = (HashSet::new(), Vec::new());
    for folder in folders() {
        collect(&folder, MAX_DEPTH, &mut seen, &mut files);
    }
    files.iter().flat_map(|path| faces_in(path)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_what_reading_whole_files_does() {
        let mut database = Database::new();
        database.load_system_fonts();
        let show = |face: &FaceInfo| {
            let Source::File(path) = &face.source else { unreachable!() };
            let looks = (face.style, face.weight, face.stretch, face.monospaced);
            let path = path.canonicalize().unwrap();
            format!("{path:?} {} {:?} {} {looks:?}", face.index, face.families, face.post_script_name)
        };
        let mut whole: Vec<_> = database.faces().map(show).collect();
        let mut parts: Vec<_> = faces().iter().map(show).collect();
        whole.sort();
        whole.dedup();
        parts.sort();
        assert_eq!(parts, whole);
    }
}
