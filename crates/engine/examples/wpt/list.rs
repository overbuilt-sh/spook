//! Finds the tests in a checkout:
//! <https://web-platform-tests.org/writing-tests/file-names.html>

use crate::page::{parse, references};
use std::path::Path;

/// Finds all tests as addresses without the leading slash. Files with several
/// variants are as many tests.
pub fn find_tests(root: &Path) -> std::io::Result<Vec<String>> {
    let (mut files, mut tests) = (Vec::new(), Vec::new());
    find_files(root, root, &mut files)?;
    files.iter().for_each(|path| tests.extend(tests_in(root, path)));
    Ok(tests)
}

fn find_files(root: &Path, directory: &Path, out: &mut Vec<String>) -> std::io::Result<()> {
    // Not tests, or tests of the test tools. Some are so only at the top.
    const SKIPPED: [&str; 4] = ["support", "resources", "tools", "reference"];
    const SKIPPED_AT_TOP: [&str; 4] = ["common", "infrastructure", "docs", "conformance-checkers"];
    let is_top = root == directory;
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let kind = entry.file_type()?;
        let is_skipped = SKIPPED.contains(&name.as_str())
            || (is_top && SKIPPED_AT_TOP.contains(&name.as_str()))
            || name.starts_with('.');
        if kind.is_dir() && !is_skipped {
            find_files(root, &entry.path(), out)?;
        } else if kind.is_file()
            && let Ok(path) = entry.path().strip_prefix(root)
        {
            out.push(path.to_string_lossy().into_owned());
        }
    }
    Ok(())
}

fn tests_in(root: &Path, path: &str) -> Vec<String> {
    let read = || std::fs::read(root.join(path)).map(|b| String::from_utf8_lossy(&b).into_owned());
    if [".any.js", ".window.js", ".worker.js"].iter().any(|end| path.ends_with(end)) {
        let Ok(text) = read() else { return Vec::new() };
        let mut variants: Vec<&str> = metadata(&text, "variant").collect();
        if variants.is_empty() {
            variants.push("");
        }
        let pages = pages(path, metadata(&text, "global").next().unwrap_or(""));
        return pages.iter().flat_map(|page| variants.iter().map(move |v| format!("{page}{v}"))).collect();
    }
    let is_page = [".html", ".htm", ".xht", ".xhtml", ".svg"].iter().any(|end| path.ends_with(end));
    if !is_page || path.contains("-manual.") {
        return Vec::new();
    }
    let Ok(text) = read() else { return Vec::new() };
    let document = std::cell::LazyCell::new(|| parse(path, &text));
    let is_crash = path.contains("/crashtests/") || path.contains("-crash.");
    let is_drawn = || text.contains("rel=") && !references(&document).is_empty();
    if text.contains("testharness.js") || (!is_crash && is_drawn()) {
        let variants =
            crate::page::elements(&document, "meta").filter(|meta| meta.attr("name") == Some("variant"));
        let tests: Vec<_> = variants.map(|v| format!("{path}{}", v.attr("content").unwrap_or(""))).collect();
        return if tests.is_empty() { vec![path.to_owned()] } else { tests };
    }
    if is_crash { vec![path.to_owned()] } else { Vec::new() }
}

/// The values of `// META: name=value` lines at the start of a script.
pub fn metadata<'a>(text: &'a str, name: &'a str) -> impl Iterator<Item = &'a str> {
    text.lines()
        .take_while(|line| line.starts_with("//") || line.trim().is_empty())
        .filter_map(|line| line.trim_start_matches('/').trim().strip_prefix("META:")?.trim().split_once('='))
        .filter_map(move |(key, value)| (key.trim() == name).then_some(value.trim()))
}

/// The pages that are made for a script, one for each kind of global object.
fn pages(path: &str, globals: &str) -> Vec<String> {
    let Some(base) = path.strip_suffix(".any.js") else {
        return vec![format!("{}.html", path.strip_suffix(".js").unwrap_or(path))];
    };
    let globals = if globals.is_empty() { "window,dedicatedworker" } else { globals };
    let mut pages = Vec::new();
    for global in globals.split(',').map(str::trim) {
        let kinds: &[&str] = match global {
            "worker" => &["dedicatedworker", "sharedworker", "serviceworker"],
            "shadowrealm" => &[
                "shadowrealm-in-window",
                "shadowrealm-in-shadowrealm",
                "shadowrealm-in-dedicatedworker",
                "shadowrealm-in-sharedworker",
                "shadowrealm-in-serviceworker",
                "shadowrealm-in-audioworklet",
            ],
            // Not a browser.
            "jsshell" => &[],
            _ => &[global],
        };
        pages.extend(kinds.iter().map(|kind| match *kind {
            "window" => format!("{base}.any.html"),
            "dedicatedworker" => format!("{base}.any.worker.html"),
            "dedicatedworker-module" => format!("{base}.any.worker-module.html"),
            kind => format!("{base}.any.{kind}.html"),
        }));
    }
    pages.sort();
    pages.dedup();
    pages
}
