//! Pages that the user keeps, in folders.

use crate::history::{Seen, short};
use serde_json::{Value, json};
use spook_engine::Url;
use std::fmt::Write;

pub const FILE: &str = "bookmarks.json";
/// How deep folders can be in each other.
const DEEPEST: usize = 20;

pub type BookmarkId = u64;

#[derive(Clone, Debug, PartialEq)]
pub struct Bookmark {
    pub id: BookmarkId,
    pub title: String,
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Page(Url),
    Folder(Vec<Bookmark>),
}

impl Bookmark {
    /// What is called like this in the interface.
    pub fn name(&self) -> &str {
        match &self.kind {
            Kind::Page(url) if self.title.is_empty() => short(url),
            Kind::Folder(_) if self.title.is_empty() => "Folder",
            _ => &self.title,
        }
    }

    pub fn url(&self) -> Option<&Url> {
        match &self.kind {
            Kind::Page(url) => Some(url),
            Kind::Folder(_) => None,
        }
    }
}

#[derive(Debug, Default)]
pub struct Bookmarks {
    pub list: Vec<Bookmark>,
    last_id: BookmarkId,
    pub is_changed: bool,
}

type Path = Vec<usize>;

impl Bookmarks {
    fn new_id(&mut self) -> BookmarkId {
        self.last_id += 1;
        self.last_id
    }

    /// All of them, with how many folders they are in.
    pub fn walk(&self) -> Vec<(usize, &Bookmark)> {
        fn go<'a>(list: &'a [Bookmark], depth: usize, all: &mut Vec<(usize, &'a Bookmark)>) {
            for one in list {
                all.push((depth, one));
                if let Kind::Folder(inside) = &one.kind {
                    go(inside, depth + 1, all);
                }
            }
        }
        let mut all = Vec::new();
        go(&self.list, 0, &mut all);
        all
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.walk().iter().filter(|(_, one)| one.url().is_some()).count()
    }

    pub fn get(&self, id: BookmarkId) -> Option<&Bookmark> {
        self.walk().into_iter().map(|(_, one)| one).find(|one| one.id == id)
    }

    pub fn of(&self, url: &Url) -> Option<&Bookmark> {
        self.walk().into_iter().map(|(_, one)| one).find(|one| one.url() == Some(url))
    }

    /// Places in each folder on the way to a bookmark.
    fn path(&self, id: BookmarkId) -> Option<Path> {
        fn go(list: &[Bookmark], id: BookmarkId) -> Option<Path> {
            list.iter().enumerate().find_map(|(at, one)| match &one.kind {
                _ if one.id == id => Some(vec![at]),
                Kind::Folder(inside) => go(inside, id).map(|mut rest| {
                    rest.insert(0, at);
                    rest
                }),
                Kind::Page(_) => None,
            })
        }
        go(&self.list, id)
    }

    /// What is in a folder, or not in any for `None`.
    fn inside(&mut self, folder: Option<BookmarkId>) -> Option<&mut Vec<Bookmark>> {
        let Some(folder) = folder else { return Some(&mut self.list) };
        self.path(folder)?.into_iter().try_fold(&mut self.list, |list, at| {
            match &mut list.get_mut(at)?.kind {
                Kind::Folder(inside) => Some(inside),
                Kind::Page(_) => None,
            }
        })
    }

    /// The folder that something is in.
    pub fn folder_of(&self, id: BookmarkId) -> Option<&Bookmark> {
        let path = self.path(id)?;
        let mut folder = None;
        let mut list = &self.list;
        for at in &path[..path.len() - 1] {
            folder = list.get(*at);
            if let Some(Bookmark { kind: Kind::Folder(inside), .. }) = folder {
                list = inside;
            }
        }
        folder
    }

    /// Adds one at the end.
    pub fn add(&mut self, title: &str, kind: Kind) -> BookmarkId {
        let id = self.new_id();
        self.list.push(Bookmark { id, title: title.to_owned(), kind });
        self.is_changed = true;
        id
    }

    pub fn remove(&mut self, id: BookmarkId) -> Option<Bookmark> {
        let at = *self.path(id)?.last()?;
        let folder = self.folder_of(id).map(|folder| folder.id);
        self.is_changed = true;
        Some(self.inside(folder)?.remove(at))
    }

    pub fn change(&mut self, id: BookmarkId, title: Option<&str>, url: Option<Url>) {
        let Some(path) = self.path(id) else { return };
        let folder = self.folder_of(id).map(|folder| folder.id);
        let place = path[path.len() - 1];
        let Some(one) = self.inside(folder).and_then(|list| list.get_mut(place)) else { return };
        if let Some(title) = title {
            title.trim().clone_into(&mut one.title);
        }
        if let (Some(url), Kind::Page(old)) = (url, &mut one.kind) {
            *old = url;
        }
        self.is_changed = true;
    }

    /// Whether something can be put into a folder: not into itself.
    pub fn can_be_in(&self, id: BookmarkId, folder: BookmarkId) -> bool {
        match (self.path(id), self.path(folder)) {
            (Some(path), Some(into)) => !into.starts_with(&path) && into.len() < DEEPEST,
            _ => false,
        }
    }

    pub fn put_in(&mut self, id: BookmarkId, folder: Option<BookmarkId>) {
        if folder.is_none_or(|folder| self.can_be_in(id, folder))
            && let Some(one) = self.remove(id)
            && let Some(list) = self.inside(folder)
        {
            list.push(one);
        }
    }

    /// Moves something among those next to it.
    pub fn shift(&mut self, id: BookmarkId, by: isize) {
        let Some(at) = self.path(id).and_then(|path| path.last().copied()) else { return };
        let folder = self.folder_of(id).map(|folder| folder.id);
        let Some(list) = self.inside(folder) else { return };
        if let Some(to) = at.checked_add_signed(by).filter(|to| *to < list.len()) {
            list.swap(at, to);
            self.is_changed = true;
        }
    }

    /// Those that match what someone types.
    pub fn suggest(&self, words: &[String], most: usize) -> Vec<&Bookmark> {
        let matches = |one: &Bookmark| {
            one.url().is_some_and(|url| {
                let text = Seen::text_of(url, &one.title);
                words.iter().all(|word| text.contains(word))
            })
        };
        self.walk().into_iter().map(|(_, one)| one).filter(|one| matches(one)).take(most).collect()
    }

    // Files.

    pub fn to_text(&self) -> String {
        fn one(bookmark: &Bookmark) -> Value {
            match &bookmark.kind {
                Kind::Page(url) => json!({ "title": bookmark.title, "url": url.as_str() }),
                Kind::Folder(inside) => json!({ "title": bookmark.title, "folder": all(inside) }),
            }
        }
        fn all(list: &[Bookmark]) -> Vec<Value> {
            list.iter().map(one).collect()
        }
        json!({ "version": 1, "bookmarks": all(&self.list) }).to_string()
    }

    pub fn from_text(text: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(text).ok()?;
        let list = value.get("bookmarks")?.as_array()?;
        let mut new = Self::default();
        new.list = new.read(list, 0);
        Some(new)
    }

    fn read(&mut self, list: &[Value], depth: usize) -> Vec<Bookmark> {
        let mut found = Vec::new();
        for value in list {
            let kind = match (value["url"].as_str().map(Url::parse), value["folder"].as_array()) {
                (Some(Ok(url)), _) => Kind::Page(url),
                (_, Some(inside)) if depth < DEEPEST => Kind::Folder(self.read(inside, depth + 1)),
                _ => continue,
            };
            let title = value["title"].as_str().unwrap_or("").to_owned();
            found.push(Bookmark { id: self.new_id(), title, kind });
        }
        found
    }

    /// The file that all browsers can read.
    pub fn to_html(&self) -> String {
        fn all(list: &[Bookmark], html: &mut String) {
            *html += "<DL><p>\n";
            for one in list {
                let title = crate::ui::escape(&one.title);
                match &one.kind {
                    Kind::Page(url) => {
                        let url = crate::ui::escape(url.as_str());
                        let _ = writeln!(html, "<DT><A HREF=\"{url}\">{title}</A>");
                    }
                    Kind::Folder(inside) => {
                        let _ = writeln!(html, "<DT><H3>{title}</H3>");
                        all(inside, html);
                    }
                }
            }
            *html += "</DL><p>\n";
        }
        let mut html = "<!DOCTYPE NETSCAPE-Bookmark-file-1>\n\
             <META HTTP-EQUIV=\"Content-Type\" CONTENT=\"text/html; charset=UTF-8\">\n\
             <TITLE>Bookmarks</TITLE>\n<H1>Bookmarks</H1>\n"
            .to_owned();
        all(&self.list, &mut html);
        html
    }

    /// Adds what another browser wrote to such a file, in a folder of its own if
    /// there are bookmarks already. Returns how many there were.
    pub fn import(&mut self, html: &str) -> usize {
        // The lists that are open, and which folders they are.
        let mut folders: Vec<Option<Bookmark>> = Vec::new();
        let mut top: Vec<Bookmark> = Vec::new();
        // What the next list is the inside of.
        let mut named: Option<String> = None;
        let mut count = 0;
        let mut rest = html;
        while let Some(start) = rest.find('<') {
            rest = &rest[start + 1..];
            let Some(end) = rest.find('>') else { break };
            let tag = &rest[..end];
            rest = &rest[end + 1..];
            let name = tag.split(|c: char| c.is_whitespace()).next().unwrap_or("").to_ascii_lowercase();
            let text = || unescape(rest[..rest.find('<').unwrap_or(rest.len())].trim());
            match name.as_str() {
                "h3" => named = Some(text()),
                "dl" => {
                    let title = named.take().filter(|_| folders.len() < DEEPEST);
                    let id = self.new_id();
                    folders.push(title.map(|title| Bookmark { id, title, kind: Kind::Folder(Vec::new()) }));
                }
                "/dl" => {
                    if let Some(Some(folder)) = folders.pop() {
                        put(&mut folders, &mut top, folder);
                    }
                }
                "a" => {
                    let Some(url) = attribute(tag, "href").and_then(|href| Url::parse(&unescape(href)).ok())
                    else {
                        continue;
                    };
                    // Scripts and what other browsers have for themselves.
                    if !matches!(url.scheme(), "http" | "https" | "file") {
                        continue;
                    }
                    count += 1;
                    let one = Bookmark { id: self.new_id(), title: text(), kind: Kind::Page(url) };
                    put(&mut folders, &mut top, one);
                }
                _ => {}
            }
        }
        while let Some(folder) = folders.pop() {
            if let Some(folder) = folder {
                put(&mut folders, &mut top, folder);
            }
        }
        if count > 0 {
            self.is_changed = true;
            if self.list.is_empty() {
                self.list = top;
            } else {
                self.add("Imported", Kind::Folder(top));
            }
        }
        count
    }
}

fn put(folders: &mut [Option<Bookmark>], top: &mut Vec<Bookmark>, one: Bookmark) {
    match folders.iter_mut().rev().flatten().next() {
        Some(Bookmark { kind: Kind::Folder(inside), .. }) => inside.push(one),
        _ => top.push(one),
    }
}

/// The value of an attribute in the text of a tag.
fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let lower = tag.to_ascii_lowercase();
    let at = lower.find(&format!(" {name}=")).map(|at| at + name.len() + 2)?;
    let value = &tag[at..];
    match value.chars().next()? {
        quote @ ('"' | '\'') => value[1..].split(quote).next(),
        _ => value.split_whitespace().next(),
    }
}

fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out += &rest[..at];
        rest = &rest[at..];
        let end = rest.char_indices().take(12).find(|(_, c)| *c == ';').map(|(end, _)| end);
        let known = end.and_then(|end| {
            let name = &rest[1..end];
            Some(match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => ' ',
                _ => {
                    let number = name.strip_prefix('#')?;
                    let code = match number.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16),
                        None => number.parse(),
                    };
                    char::from_u32(code.ok()?)?
                }
            })
        });
        match (known, end) {
            (Some(c), Some(end)) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(address: &str) -> Kind {
        Kind::Page(Url::parse(address).unwrap())
    }

    fn outline(bookmarks: &Bookmarks) -> Vec<String> {
        bookmarks.walk().iter().map(|(depth, one)| format!("{}{}", "-".repeat(*depth), one.name())).collect()
    }

    #[test]
    fn bookmarks_move_between_folders() {
        let mut all = Bookmarks::default();
        let one = all.add("One", page("https://example.org/1"));
        let folder = all.add("Folder", Kind::Folder(Vec::new()));
        let inner = all.add("Inner", Kind::Folder(Vec::new()));
        all.put_in(one, Some(folder));
        all.put_in(inner, Some(folder));
        assert_eq!(outline(&all), ["Folder", "-One", "-Inner"]);
        // Not into itself.
        all.put_in(folder, Some(inner));
        assert_eq!(outline(&all), ["Folder", "-One", "-Inner"]);
        all.shift(inner, -1);
        all.shift(inner, -1);
        assert_eq!(outline(&all), ["Folder", "-Inner", "-One"]);
        assert_eq!(all.folder_of(one).map(|folder| folder.id), Some(folder));
        all.change(one, Some(" New "), Some(Url::parse("https://example.org/2").unwrap()));
        assert_eq!(all.of(&Url::parse("https://example.org/2").unwrap()).unwrap().name(), "New");
        all.put_in(one, None);
        all.remove(folder);
        assert_eq!((outline(&all), all.len()), (vec!["New".to_owned()], 1));
    }

    #[test]
    fn files_keep_everything() {
        let mut all = Bookmarks::default();
        let folder = all.add("A & <b>", Kind::Folder(Vec::new()));
        let one = all.add("“One”", page("https://example.org/?a=1&b=2"));
        all.put_in(one, Some(folder));
        all.add("", page("https://www.example.org/"));
        let outline_before = outline(&all);
        assert_eq!(outline_before, ["A & <b>", "-“One”", "example.org"]);
        assert_eq!(outline(&Bookmarks::from_text(&all.to_text()).unwrap()), outline_before);
        let mut back = Bookmarks::default();
        assert_eq!(back.import(&all.to_html()), 2);
        assert_eq!(outline(&back), outline_before);
        assert!(Bookmarks::from_text("[]").is_none());
    }

    #[test]
    fn files_of_other_browsers_can_be_imported() {
        let html = r#"<!DOCTYPE NETSCAPE-Bookmark-file-1>
            <H1>Bookmarks</H1><DL><p>
            <DT><H3 ADD_DATE="1" PERSONAL_TOOLBAR_FOLDER="true">Bar</H3>
            <DL><p>
                <DT><A HREF="https://example.org/a?x=1&amp;y=2" ICON="data:image/png;base64,AA==">It&#39;s</A>
                <DT><H3>Deep</H3><DL><p><DT><a add_date="1" href='http://example.net/'>Net</a></DL><p>
            </DL><p>
            <DT><A HREF="javascript:alert(1)">Script</A>
            <DT><A HREF="place:sort=8">Recent</A>
            <DT><A HREF="https://example.com/">Last</A>
            </DL>"#;
        let mut all = Bookmarks::default();
        assert_eq!(all.import(html), 3);
        assert_eq!(outline(&all), ["Bar", "-It's", "-Deep", "--Net", "Last"]);
        assert_eq!(all.walk()[1].1.url().unwrap().as_str(), "https://example.org/a?x=1&y=2");
        // The second time, they are kept apart.
        all.import(html);
        assert_eq!(outline(&all)[5], "Imported");
        assert_eq!(all.import("<DL><DL><A><H3></DL></DL></DL> <"), 0);
    }
}
