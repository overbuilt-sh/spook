//! What things can be: <https://w3c.github.io/aria/#role_definitions>

use serde::{Deserialize, Serialize};

/// Where the name of something comes from, if its author gives it none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Naming {
    /// Nowhere.
    Author,
    /// From what is in it.
    Content,
    /// From the first heading in it.
    Heading,
    /// It cannot have one, not even from its author.
    Never,
}

macro_rules! roles {
    (@leaf) => { false };
    (@leaf leaf) => { true };
    ($($role:ident $name:literal $naming:ident $(+ $leaf:ident)?,)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        pub enum Role {
            $($role,)*
        }

        impl Role {
            /// As tests and developer tools show it:
            /// <https://w3c.github.io/core-aam/#roleMappingComputedRole>
            pub fn name(self) -> &'static str {
                match self {
                    $(Self::$role => $name,)*
                }
            }

            pub fn naming(self) -> Naming {
                match self {
                    $(Self::$role => Naming::$naming,)*
                }
            }

            /// Whether what is in it is only there for its looks.
            pub fn is_leaf(self) -> bool {
                match self {
                    $(Self::$role => roles!(@leaf $($leaf)?),)*
                }
            }

            /// The role that authors mean with this word.
            pub fn from_author(word: &str) -> Option<Self> {
                let known: &[(&str, Self)] = &[$(($name, Self::$role),)*];
                let word = word.to_ascii_lowercase();
                match word.as_str() {
                    "presentation" => return Some(Self::None),
                    "img" => return Some(Self::Image),
                    "directory" => return Some(Self::List),
                    // Those are for what a language has and ARIA has not.
                    word if word.is_empty() || word.starts_with("html-") || word == "#text" => return None,
                    _ => {}
                }
                known.iter().find(|(name, _)| *name == word).map(|(_, role)| *role)
            }
        }
    };
}

roles! {
    // ARIA.
    Alert "alert" Author,
    AlertDialog "alertdialog" Heading,
    Application "application" Author,
    Article "article" Heading,
    Banner "banner" Author,
    Blockquote "blockquote" Author,
    Button "button" Content + leaf,
    Caption "caption" Never,
    Cell "cell" Content,
    Checkbox "checkbox" Content + leaf,
    Code "code" Never,
    ColumnHeader "columnheader" Content,
    ComboBox "combobox" Author,
    Comment "comment" Content,
    Complementary "complementary" Author,
    ContentInfo "contentinfo" Author,
    Definition "definition" Never,
    Deletion "deletion" Never,
    Dialog "dialog" Heading,
    Document "document" Author,
    Emphasis "emphasis" Never,
    Feed "feed" Author,
    Figure "figure" Author,
    Form "form" Author,
    Generic "generic" Never,
    Grid "grid" Author,
    GridCell "gridcell" Content,
    Group "group" Author,
    Heading "heading" Content,
    Image "image" Author + leaf,
    Insertion "insertion" Never,
    Link "link" Content,
    List "list" Author,
    ListBox "listbox" Author,
    ListItem "listitem" Author,
    Log "log" Author,
    Main "main" Author,
    Mark "mark" Never,
    Marquee "marquee" Author,
    Math "math" Author,
    Menu "menu" Author,
    MenuBar "menubar" Author,
    MenuItem "menuitem" Content,
    MenuItemCheckbox "menuitemcheckbox" Content + leaf,
    MenuItemRadio "menuitemradio" Content + leaf,
    Meter "meter" Author + leaf,
    Navigation "navigation" Author,
    None "none" Never,
    Note "note" Author,
    Option "option" Content + leaf,
    Paragraph "paragraph" Never,
    ProgressBar "progressbar" Author + leaf,
    Radio "radio" Content + leaf,
    RadioGroup "radiogroup" Author,
    Region "region" Author,
    Row "row" Content,
    RowGroup "rowgroup" Author,
    RowHeader "rowheader" Content,
    ScrollBar "scrollbar" Author + leaf,
    Search "search" Author,
    SearchBox "searchbox" Author,
    SectionFooter "sectionfooter" Author,
    SectionHeader "sectionheader" Author,
    Separator "separator" Author + leaf,
    Slider "slider" Author + leaf,
    SpinButton "spinbutton" Author,
    Status "status" Author,
    Strong "strong" Never,
    Subscript "subscript" Never,
    Suggestion "suggestion" Never,
    Superscript "superscript" Never,
    Switch "switch" Content + leaf,
    Tab "tab" Content + leaf,
    Table "table" Author,
    TabList "tablist" Author,
    TabPanel "tabpanel" Author,
    Term "term" Never,
    TextBox "textbox" Author,
    Time "time" Never,
    Timer "timer" Author,
    ToolBar "toolbar" Author,
    Tooltip "tooltip" Content,
    Tree "tree" Author,
    TreeGrid "treegrid" Author,
    TreeItem "treeitem" Content,
    // Graphics.
    GraphicsDocument "graphics-document" Author,
    GraphicsObject "graphics-object" Author,
    GraphicsSymbol "graphics-symbol" Author + leaf,
    // Parts of books.
    DocAbstract "doc-abstract" Author,
    DocAcknowledgments "doc-acknowledgments" Author,
    DocAfterword "doc-afterword" Author,
    DocAppendix "doc-appendix" Author,
    DocBacklink "doc-backlink" Content,
    DocBiblioentry "doc-biblioentry" Author,
    DocBibliography "doc-bibliography" Author,
    DocBiblioref "doc-biblioref" Content,
    DocChapter "doc-chapter" Author,
    DocColophon "doc-colophon" Author,
    DocConclusion "doc-conclusion" Author,
    DocCover "doc-cover" Author + leaf,
    DocCredit "doc-credit" Author,
    DocCredits "doc-credits" Author,
    DocDedication "doc-dedication" Author,
    DocEndnote "doc-endnote" Author,
    DocEndnotes "doc-endnotes" Author,
    DocEpigraph "doc-epigraph" Author,
    DocEpilogue "doc-epilogue" Author,
    DocErrata "doc-errata" Author,
    DocExample "doc-example" Author,
    DocFootnote "doc-footnote" Author,
    DocForeword "doc-foreword" Author,
    DocGlossary "doc-glossary" Author,
    DocGlossref "doc-glossref" Content,
    DocIndex "doc-index" Author,
    DocIntroduction "doc-introduction" Author,
    DocNoteref "doc-noteref" Content,
    DocNotice "doc-notice" Author,
    DocPagebreak "doc-pagebreak" Author + leaf,
    DocPagefooter "doc-pagefooter" Author,
    DocPageheader "doc-pageheader" Author,
    DocPagelist "doc-pagelist" Author,
    DocPart "doc-part" Author,
    DocPreface "doc-preface" Author,
    DocPrologue "doc-prologue" Author,
    DocPullquote "doc-pullquote" Author,
    DocQna "doc-qna" Author,
    DocSubtitle "doc-subtitle" Content,
    DocTip "doc-tip" Author,
    DocToc "doc-toc" Author,
    // What HTML has and ARIA has not.
    HtmlAbbr "html-abbr" Author,
    HtmlAudio "html-audio" Author,
    HtmlCanvas "html-canvas" Author,
    HtmlCite "html-cite" Author,
    HtmlEmbed "html-embed" Author,
    HtmlIframe "html-iframe" Author,
    HtmlInputColor "html-input-color" Author,
    HtmlInputDate "html-input-date" Author,
    HtmlInputDatetimeLocal "html-input-datetime-local" Author,
    HtmlInputFile "html-input-file" Author,
    HtmlInputMonth "html-input-month" Author,
    HtmlInputPassword "html-input-password" Author,
    HtmlInputTime "html-input-time" Author,
    HtmlInputWeek "html-input-week" Author,
    HtmlKbd "html-kbd" Author,
    HtmlLabel "html-label" Author,
    HtmlLegend "html-legend" Content,
    HtmlMap "html-map" Author,
    HtmlObject "html-object" Author,
    HtmlRp "html-rp" Author,
    HtmlRt "html-rt" Author,
    HtmlRuby "html-ruby" Author,
    HtmlSummary "html-summary" Content,
    HtmlVar "html-var" Author,
    HtmlVideo "html-video" Author,
    // What is not an element.
    Text "#text" Author + leaf,
}

impl Role {
    /// Whether this says nothing about what it is.
    pub fn is_plain(self) -> bool {
        matches!(self, Self::Generic | Self::None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authors_have_words_for_roles() {
        let of = Role::from_author;
        assert_eq!([of("BUTTON"), of("doc-toc")], [Some(Role::Button), Some(Role::DocToc)]);
        assert_eq!(
            [of("img"), of("presentation"), of("directory")],
            [Role::Image, Role::None, Role::List].map(Some)
        );
        assert_eq!([of("html-abbr"), of("#text"), of(""), of("widget"), of("button\u{301}")], [None; 5]);
    }

    #[test]
    fn what_is_in_a_button_is_only_for_looks() {
        assert!(Role::Button.is_leaf() && Role::Image.is_leaf());
        assert!(!Role::Link.is_leaf() && !Role::HtmlSummary.is_leaf());
    }
}
