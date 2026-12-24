//! Classification of HTML elements: what an element means for the walk,
//! from its ARIA role, its tag, or its inline CSS `display`.

use super::render::{GlobalAttrs, for_each_style_declaration, report_render_limitation};
use super::types::Reporter;

/// What a block of text is, once emitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextRole {
    Paragraph,
    /// The visible label of a `<details>`: a bold paragraph, not a heading,
    /// since the author gave it no outline level.
    Summary,
    Heading(u8),
    BlockQuote,
    CodeBlock,
    Sidebar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ItemRole {
    ListItem,
    Term,
    Detail,
}

/// Structure that ARIA roles and CSS `display` can also express.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StructureRole {
    List { ordered: bool },
    ListItem,
    Table,
    RowGroup { is_header: bool },
    TableCaption,
    Row,
    Cell { is_header: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ElementKind {
    /// Contributes its text to the block it sits in.
    Inline,
    LineBreak,
    Rule,
    Image,
    Input,
    TextArea,
    /// A block that may hold loose text and further blocks.
    Container(TextRole),
    Section,
    /// A block whose content is one text.
    Text(TextRole),
    /// A block when it stands alone, inline inside a text.
    Control,
    Structure(StructureRole),
    DefinitionList,
    Item(ItemRole),
    OptionGroup,
    /// A table its author marked as layout only.
    LayoutTable,
}

/// Elements whose subtree is not rendered text.
pub(crate) fn is_skipped(tag: &str) -> bool {
    matches!(
        tag,
        "script"
            | "style"
            | "noscript"
            | "noembed"
            | "noframes"
            | "svg"
            | "template"
            | "iframe"
            | "object"
            | "embed"
            | "applet"
            | "audio"
            | "video"
            | "canvas"
            | "link"
            | "meta"
            | "head"
            | "title"
            | "datalist"
            | "annotation"
            | "annotation-xml"
    )
}

/// The meaning of an element by its tag, or by its text-level ARIA role when
/// the tag itself says nothing.
pub(crate) fn native_kind(tag: &str, attrs: &GlobalAttrs, aria_level: Option<&str>) -> ElementKind {
    use ElementKind::*;
    match tag {
        "h1" => Text(TextRole::Heading(1)),
        "h2" => Text(TextRole::Heading(2)),
        "h3" => Text(TextRole::Heading(3)),
        "h4" => Text(TextRole::Heading(4)),
        "h5" => Text(TextRole::Heading(5)),
        "h6" => Text(TextRole::Heading(6)),
        "p" | "legend" | "figcaption" => Text(TextRole::Paragraph),
        "summary" => Text(TextRole::Summary),
        "blockquote" => Text(TextRole::BlockQuote),
        "pre" | "listing" | "xmp" | "plaintext" => Text(TextRole::CodeBlock),
        "label" | "button" => Control,
        "input" => Input,
        "textarea" => TextArea,
        "br" => LineBreak,
        "hr" => Rule,
        "img" => Image,
        "article" | "section" => Section,
        "dl" => DefinitionList,
        "dt" => Item(ItemRole::Term),
        "dd" => Item(ItemRole::Detail),
        "li" | "option" => Item(ItemRole::ListItem),
        "optgroup" => OptionGroup,
        "ul" | "menu" | "dir" | "select" => Structure(StructureRole::List { ordered: false }),
        "ol" => Structure(StructureRole::List { ordered: true }),
        "table" => Structure(StructureRole::Table),
        "thead" => Structure(StructureRole::RowGroup { is_header: true }),
        "tbody" | "tfoot" => Structure(StructureRole::RowGroup { is_header: false }),
        "tr" => Structure(StructureRole::Row),
        "td" => Structure(StructureRole::Cell { is_header: false }),
        "th" => Structure(StructureRole::Cell { is_header: true }),
        "caption" => Structure(StructureRole::TableCaption),
        "a" => Inline,
        _ => match text_role(attrs.role, aria_level) {
            Some(TextRole::Sidebar) => Container(TextRole::Sidebar),
            Some(role) => Text(role),
            None if tag == "aside" => Container(TextRole::Sidebar),
            None if is_block_tag(tag) || has_block_display(attrs.style) => {
                Container(TextRole::Paragraph)
            }
            None => Inline,
        },
    }
}

fn is_block_tag(tag: &str) -> bool {
    matches!(
        tag,
        "html"
            | "body"
            | "div"
            | "main"
            | "header"
            | "footer"
            | "nav"
            | "form"
            | "address"
            | "center"
            | "details"
            | "dialog"
            | "fieldset"
            | "figure"
            | "hgroup"
            | "search"
            | "frameset"
    )
}

fn has_block_display(style: Option<&str>) -> bool {
    matches!(
        display_value(style).as_deref(),
        Some("block" | "flow-root" | "flex" | "grid")
    )
}

fn text_role(role: Option<&str>, aria_level: Option<&str>) -> Option<TextRole> {
    match role?.trim().to_ascii_lowercase().as_str() {
        "heading" => Some(TextRole::Heading(
            aria_level
                .and_then(|level| level.trim().parse::<u8>().ok())
                .unwrap_or(1)
                .clamp(1, 6),
        )),
        "paragraph" => Some(TextRole::Paragraph),
        "blockquote" => Some(TextRole::BlockQuote),
        "code" => Some(TextRole::CodeBlock),
        "note" | "doc-note" | "complementary" => Some(TextRole::Sidebar),
        _ => None,
    }
}

pub(crate) fn is_presentational(role: Option<&str>) -> bool {
    role.is_some_and(|role| {
        let role = role.trim();
        role.eq_ignore_ascii_case("presentation") || role.eq_ignore_ascii_case("none")
    })
}

pub(crate) fn aria_structure_role(tag: &str, role: Option<&str>) -> Option<StructureRole> {
    match role?.trim().to_ascii_lowercase().as_str() {
        "list" => Some(StructureRole::List {
            ordered: tag == "ol",
        }),
        "listitem" => Some(StructureRole::ListItem),
        "table" | "grid" | "treegrid" => Some(StructureRole::Table),
        "rowgroup" => Some(StructureRole::RowGroup {
            is_header: tag == "thead",
        }),
        "row" => Some(StructureRole::Row),
        "columnheader" => Some(StructureRole::Cell { is_header: true }),
        "cell" | "gridcell" | "rowheader" => Some(StructureRole::Cell { is_header: false }),
        _ => None,
    }
}

/// Structure given to an otherwise meaningless element by CSS `display`,
/// with the value that gave it.
pub(crate) fn display_structure_role(
    tag: &str,
    style: Option<&str>,
) -> Option<(StructureRole, String)> {
    let has_native_structure = matches!(
        tag,
        "table"
            | "caption"
            | "thead"
            | "tbody"
            | "tfoot"
            | "tr"
            | "td"
            | "th"
            | "ul"
            | "ol"
            | "menu"
            | "dir"
            | "li"
            | "dl"
            | "dt"
            | "dd"
    );
    if has_native_structure {
        return None;
    }
    let value = display_value(style)?;
    let role = match value.as_str() {
        "list-item" => StructureRole::ListItem,
        "table" | "inline-table" => StructureRole::Table,
        "table-header-group" => StructureRole::RowGroup { is_header: true },
        "table-row-group" | "table-footer-group" => StructureRole::RowGroup { is_header: false },
        "table-caption" => StructureRole::TableCaption,
        "table-row" => StructureRole::Row,
        "table-cell" => StructureRole::Cell { is_header: false },
        _ => return None,
    };
    Some((role, value))
}

fn display_value(style: Option<&str>) -> Option<String> {
    let mut display = None;
    for_each_style_declaration(style, |property, value| {
        if property == "display" {
            display = Some(value.to_string());
        }
    });
    display
}

/// Whether a table caption is placed under the table.
pub(crate) fn is_bottom_caption(style: Option<&str>, report: &mut Reporter) -> bool {
    let mut bottom = false;
    for_each_style_declaration(style, |property, value| {
        if property == "caption-side" {
            bottom = value == "bottom";
            if !matches!(value, "top" | "bottom") {
                report_render_limitation(
                    report,
                    format!("caption-side:{value}"),
                    format!(
                        "HTML CSS caption-side:{} is outside the supported rendered subset and was ignored",
                        value
                    ),
                );
            }
        }
    });
    bottom
}
