//! Pages on paper. The engine makes sheets, which become a PDF file here. The
//! system prints that, or it is saved.

use spook_engine::{Rasterizer, Sheet};
use std::panic::{AssertUnwindSafe, catch_unwind};

/// What to do with a page once it is a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Purpose {
    Print,
    Save,
}

/// Where people print on paper of the size "Letter". Everyone else has A4.
const LETTER: [&str; 13] = ["US", "CA", "MX", "PH", "CL", "CO", "VE", "GT", "CR", "PA", "DO", "PR", "SV"];

/// The usual size of paper where the user is, in CSS pixels.
pub fn paper() -> [f32; 2] {
    paper_for(&sys_locale::get_locale().unwrap_or_default())
}

fn paper_for(locale: &str) -> [f32; 2] {
    let is_letter = locale.split(['-', '_', '.', '@']).skip(1).any(|part| LETTER.contains(&part));
    let inches = if is_letter { [8.5, 11.0] } else { [210.0 / 25.4, 297.0 / 25.4] };
    inches.map(|side: f32| side * 96.0)
}

/// Writes a file, which can take a while.
pub fn write(rasterizer: Rasterizer, sheets: &[Sheet], title: &str) -> Result<Vec<u8>, String> {
    let write = || {
        let mut writer = spook_pdf::Writer::new(rasterizer, title);
        sheets.iter().for_each(|sheet| writer.add(sheet.size, &sheet.list));
        writer.finish()
    };
    catch_unwind(AssertUnwindSafe(write)).unwrap_or_else(|_| Err("something went wrong".to_owned()))
}

/// What to call the file of a page with this title.
pub fn file_name(title: &str) -> String {
    const MAX: usize = 100;
    let usual = |c: char| if c.is_control() || "/\\:*?\"<>|".contains(c) { ' ' } else { c };
    let name: String = title.chars().map(usual).take(MAX).collect();
    // Files with a dot at the start are hidden.
    let words: Vec<&str> = name.trim_start_matches(['.', ' ']).split_whitespace().collect();
    if words.is_empty() { "Page.pdf".to_owned() } else { format!("{}.pdf", words.join(" ")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paper_depends_on_the_country() {
        for locale in ["en-US", "es_MX.UTF-8", "zh-Hant-US"] {
            assert_eq!(paper_for(locale), [816.0, 1056.0]);
        }
        for locale in ["de-DE", "en-GB", "ca", ""] {
            assert_eq!(paper_for(locale).map(f32::round), [794.0, 1123.0]);
        }
    }

    #[test]
    fn titles_become_names() {
        assert_eq!(file_name("A: b/c\n  d"), "A b c d.pdf");
        assert_eq!(file_name("../.."), "Page.pdf");
        assert_eq!(file_name(""), "Page.pdf");
    }
}
