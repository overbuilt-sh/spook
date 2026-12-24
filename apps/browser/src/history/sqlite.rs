//! Reads tables of SQLite databases, which is where other browsers have their
//! history. It only knows as much of <https://sqlite.org/fileformat2.html> as
//! that takes: whole tables, with their rows as they are on the disk.

const MAGIC: &[u8] = b"SQLite format 3\0";
/// More than any database needs that is not broken.
const DEEPEST: usize = 24;

pub enum Value {
    Null,
    Number(i64),
    Text(String),
    /// What no history has.
    Other,
}

impl Value {
    pub fn number(&self) -> Option<i64> {
        if let Self::Number(number) = self { Some(*number) } else { None }
    }

    pub fn text(&self) -> Option<&str> {
        if let Self::Text(text) = self { Some(text) } else { None }
    }
}

pub struct Database<'a> {
    bytes: &'a [u8],
    page: usize,
    /// How much of each page is used.
    usable: usize,
}

fn number(bytes: &[u8], at: usize, length: usize) -> Option<usize> {
    let bytes = bytes.get(at..at.checked_add(length)?)?;
    Some(bytes.iter().fold(0, |sum, byte| sum << 8 | usize::from(*byte)))
}

/// A number that takes as many bytes as it needs. Moves on to what follows.
fn varint(bytes: &[u8], at: &mut usize) -> Option<u64> {
    let mut value = 0;
    for count in 1..=9 {
        let byte = *bytes.get(*at)?;
        *at += 1;
        if count == 9 {
            return Some(value << 8 | u64::from(byte));
        }
        value = value << 7 | u64::from(byte & 0x7f);
        if byte < 0x80 {
            break;
        }
    }
    Some(value)
}

fn length(bytes: &[u8], at: &mut usize) -> Option<usize> {
    varint(bytes, at)?.try_into().ok()
}

impl<'a> Database<'a> {
    pub fn new(bytes: &'a [u8]) -> Option<Self> {
        let page = match number(bytes, 16, 2)? {
            1 => 65_536,
            size => size,
        };
        let usable = page.checked_sub(number(bytes, 20, 1)?)?;
        let is_known = bytes.starts_with(MAGIC) && page.is_power_of_two() && usable >= 480;
        // Its texts can also be in UTF-16, but not in any browser.
        (is_known && number(bytes, 56, 4)? == 1).then_some(Self { bytes, page, usable })
    }

    fn page(&self, number: usize) -> Option<&'a [u8]> {
        let start = number.checked_sub(1)?.checked_mul(self.page)?;
        self.bytes.get(start..start.checked_add(self.page)?)
    }

    /// Gives the wanted columns of every row of a table, in the order that they
    /// are asked for. `None` if there is no such table.
    pub fn read(&self, table: &str, columns: &[&str], mut each: impl FnMut(&[Value])) -> Option<()> {
        let mut found = None;
        // The type, name and first page of everything, and how it was made.
        self.rows(1, &[0, 1, 3, 4], &mut |row| {
            if row[0].text() == Some("table") && row[1].text() == Some(table) {
                let root = row[2].number().and_then(|root| usize::try_from(root).ok());
                found = root.zip(row[3].text().map(names));
            }
        });
        let (root, names) = found?;
        let place = |column: &&str| names.iter().position(|name| name.eq_ignore_ascii_case(column));
        let places: Vec<usize> = columns.iter().map(place).collect::<Option<_>>()?;
        self.rows(root, &places, &mut each);
        Some(())
    }

    fn rows(&self, root: usize, places: &[usize], each: &mut dyn FnMut(&[Value])) {
        // Pages of a broken file can be inside of themselves.
        let mut left = self.bytes.len() / self.page + 1;
        self.walk(root, places, each, 0, &mut left);
    }

    /// Goes through a page and those below it. Skips what is broken.
    fn walk(
        &self,
        id: usize,
        places: &[usize],
        each: &mut dyn FnMut(&[Value]),
        depth: usize,
        left: &mut usize,
    ) -> Option<()> {
        *left = left.checked_sub(1).filter(|_| depth < DEEPEST)?;
        let page = self.page(id)?;
        // The first one starts with what is about the whole file.
        let head = if id == 1 { 100 } else { 0 };
        let count = number(page, head + 3, 2)?;
        match page.get(head)? {
            5 => {
                for index in 0..count {
                    let child = number(page, head + 12 + 2 * index, 2).and_then(|cell| number(page, cell, 4));
                    child.and_then(|child| self.walk(child, places, each, depth + 1, left));
                }
                self.walk(number(page, head + 8, 4)?, places, each, depth + 1, left)
            }
            13 => {
                for index in 0..count {
                    let cell = number(page, head + 8 + 2 * index, 2);
                    let record = cell.and_then(|cell| self.record(page, cell));
                    if let Some(row) = record.and_then(|record| row(&record, places)) {
                        each(&row);
                    }
                }
                Some(())
            }
            _ => None,
        }
    }

    /// The bytes of a row, which can go on in other pages.
    fn record(&self, page: &[u8], mut at: usize) -> Option<Vec<u8>> {
        let size = length(page, &mut at)?;
        varint(page, &mut at)?;
        if size > self.bytes.len() {
            return None;
        }
        let most = self.usable - 35;
        let here = if size <= most {
            size
        } else {
            let least = (self.usable - 12) * 32 / 255 - 23;
            let fitting = least + (size - least) % (self.usable - 4);
            if fitting <= most { fitting } else { least }
        };
        let mut record = page.get(at..at + here)?.to_vec();
        let mut next = if size > here { number(page, at + here, 4)? } else { 0 };
        while record.len() < size {
            let page = self.page(next)?;
            let part = (size - record.len()).min(self.usable - 4);
            record.extend(page.get(4..4 + part)?);
            next = number(page, 0, 4)?;
        }
        Some(record)
    }
}

fn row(record: &[u8], places: &[usize]) -> Option<Vec<Value>> {
    let mut at = 0;
    let head = length(record, &mut at)?;
    let mut start = head;
    let mut cells = Vec::new();
    while at < head {
        let kind = length(record, &mut at)?;
        let size = match kind {
            0 | 8 | 9 => 0,
            1..=4 => kind,
            5 => 6,
            6 | 7 => 8,
            _ => (kind - 12.min(kind)) / 2,
        };
        cells.push((kind, start, size));
        start = start.checked_add(size)?;
    }
    let value = |place: &usize| {
        // Columns that were added later are not in rows from before.
        let Some((kind, start, size)) = cells.get(*place).copied() else { return Some(Value::Null) };
        let bytes = record.get(start..start.checked_add(size)?)?;
        Some(match kind {
            0 => Value::Null,
            1..=6 => {
                let first = if bytes[0] >= 0x80 { -1 } else { 0 };
                Value::Number(bytes.iter().fold(first, |sum, byte| sum << 8 | i64::from(*byte)))
            }
            8 | 9 => Value::Number(i64::from(kind == 9)),
            13.. if kind % 2 == 1 => Value::Text(String::from_utf8_lossy(bytes).into_owned()),
            _ => Value::Other,
        })
    };
    places.iter().map(value).collect()
}

/// The names of the columns in the words that made a table.
fn names(sql: &str) -> Vec<String> {
    let inside = sql.split_once('(').map_or("", |(_, rest)| rest);
    let (mut names, mut depth, mut start) = (Vec::new(), 0, 0);
    let mut add = |part: &str| {
        let name = part.split_whitespace().next().unwrap_or("");
        names.push(name.trim_matches(['"', '`', '[', ']', '\'']).to_owned());
    };
    for (at, c) in inside.char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => {
                add(&inside[start..at]);
                break;
            }
            ')' => depth -= 1,
            ',' if depth == 0 => {
                add(&inside[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_have_names() {
        let sql = "CREATE TABLE a(id INTEGER PRIMARY KEY, [b] DECIMAL(1, 2) DEFAULT (3), \"c\" TEXT)";
        assert_eq!(names(sql), ["id", "b", "c"]);
    }

    #[test]
    fn broken_files_do_no_harm() {
        let whole = include_bytes!("files/chrome.sqlite");
        let read = |bytes: &[u8]| {
            let mut count = 0;
            if let Some(database) = Database::new(bytes) {
                _ = database.read("urls", &["url", "title"], |_| count += 1);
            }
            count
        };
        let all = read(whole);
        assert!(all > 20);
        for at in 0..whole.len() {
            let mut bytes = whole.to_vec();
            bytes[at] = 0xff - bytes[at];
            assert!(read(&bytes) <= 100 * all);
        }
        (0..whole.len()).step_by(97).for_each(|end| _ = read(&whole[..end]));
    }
}
