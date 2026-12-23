use scraper::node::Element;

use crate::error::WarningKind;
use crate::model::{TextDirection, ValueOrigin};

use super::types::{HtmlRenderContext, HtmlWhitespaceMode, Reporter};

/// The global attributes the walk looks at on every element, read in one pass.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct GlobalAttrs<'a> {
    pub hidden: bool,
    pub style: Option<&'a str>,
    pub lang: Option<&'a str>,
    pub dir: Option<&'a str>,
    pub role: Option<&'a str>,
}

impl<'a> GlobalAttrs<'a> {
    pub fn of(element: &'a Element) -> Self {
        let mut attrs = Self::default();
        for (name, value) in element.attrs() {
            match name {
                "hidden" => attrs.hidden = true,
                "style" => attrs.style = Some(value),
                "lang" => attrs.lang = Some(value),
                "xml:lang" if attrs.lang.is_none() => attrs.lang = Some(value),
                "dir" => attrs.dir = Some(value),
                "role" => attrs.role = Some(value),
                _ => {}
            }
        }
        attrs
    }
}

pub(crate) fn derive_render_context(
    tag: &str,
    attrs: &GlobalAttrs,
    parent: &HtmlRenderContext,
    report: &mut Reporter,
) -> Option<HtmlRenderContext> {
    if is_hidden(attrs) {
        return None;
    }

    let mut context = HtmlRenderContext {
        lang: parent.lang.clone(),
        lang_origin: parent.lang.as_ref().map(|_| ValueOrigin::Reconstructed),
        text_direction: parent.text_direction,
        text_direction_origin: inherited_direction_origin(parent),
        auto_direction: parent.auto_direction,
        whitespace_mode: derive_whitespace_mode(tag, attrs.style, parent.whitespace_mode),
        // Browsers give every native list its own marker style, so an
        // inherited one stops there.
        list_ordered_hint: match tag {
            "ul" | "ol" | "menu" | "dir" => None,
            _ => parent.list_ordered_hint,
        },
    };

    if let Some(lang) = attrs.lang.map(str::trim).filter(|lang| !lang.is_empty()) {
        context.lang = Some(lang.into());
        context.lang_origin = Some(ValueOrigin::Observed);
    }

    let mut saw_direction_override = false;
    if let Some(dir) = attrs.dir {
        match dir.trim().to_ascii_lowercase().as_str() {
            "rtl" => {
                context.text_direction = TextDirection::RightToLeft;
                context.text_direction_origin = ValueOrigin::Observed;
                context.auto_direction = false;
                saw_direction_override = true;
            }
            "ltr" => {
                context.text_direction = TextDirection::LeftToRight;
                context.text_direction_origin = ValueOrigin::Observed;
                context.auto_direction = false;
                saw_direction_override = true;
            }
            "auto" => {
                context.auto_direction = true;
                context.text_direction_origin = ValueOrigin::Estimated;
                saw_direction_override = true;
            }
            other => report_render_limitation(
                report,
                format!("dir:{other}"),
                format!(
                    "HTML dir='{}' is not supported by the rendered subset and was ignored",
                    other
                ),
            ),
        }
    }

    for_each_style_declaration(attrs.style, |property, value| match property {
        "direction" => match value {
            "rtl" => {
                context.text_direction = TextDirection::RightToLeft;
                context.text_direction_origin = ValueOrigin::Observed;
                context.auto_direction = false;
                saw_direction_override = true;
            }
            "ltr" => {
                context.text_direction = TextDirection::LeftToRight;
                context.text_direction_origin = ValueOrigin::Observed;
                context.auto_direction = false;
                saw_direction_override = true;
            }
            other => report_render_limitation(
                report,
                format!("direction:{other}"),
                format!(
                    "HTML CSS direction:{} is outside the supported rendered subset and was ignored",
                    other
                ),
            ),
        },
        "writing-mode" => match value {
            "vertical-rl" | "vertical-lr" | "tb" | "tb-rl" => {
                context.text_direction = TextDirection::TopToBottom;
                context.text_direction_origin = ValueOrigin::Observed;
                context.auto_direction = false;
                saw_direction_override = true;
            }
            "horizontal-tb" => {
                context.text_direction = TextDirection::LeftToRight;
                context.text_direction_origin = ValueOrigin::Observed;
                context.auto_direction = false;
                saw_direction_override = true;
            }
            "sideways-rl" | "sideways-lr" => report_render_limitation(
                report,
                format!("writing-mode:{value}"),
                format!(
                    "HTML CSS writing-mode:{} is not supported by the rendered subset and was ignored",
                    value
                ),
            ),
            _ => {}
        },
        "display"
            if matches!(
                value,
                "flex" | "inline-flex" | "grid" | "inline-grid" | "contents"
            ) =>
        {
            report_render_limitation(
                report,
                format!("display:{value}"),
                format!(
                    "HTML CSS display:{} is outside the supported rendered subset; content order is preserved but layout is not",
                    value
                ),
            );
        }
        "position" if value != "static" => {
            report_render_limitation(
                report,
                format!("position:{value}"),
                format!(
                    "HTML CSS position:{} is outside the supported rendered subset; geometry remains DOM-flow synthetic",
                    value
                ),
            );
        }
        "float" if value != "none" => {
            report_render_limitation(
                report,
                format!("float:{value}"),
                format!(
                    "HTML CSS float:{} is outside the supported rendered subset; geometry remains DOM-flow synthetic",
                    value
                ),
            );
        }
        "transform" if value != "none" => {
            report_render_limitation(
                report,
                    format!("transform:{value}"),
                    "HTML CSS transform is outside the supported rendered subset; geometry remains DOM-flow synthetic"
                        .to_string(),
                );
        }
        "column-count" | "column-width" | "columns" => {
            report_render_limitation(
                report,
                format!("{property}:{value}"),
                format!(
                    "HTML multicolumn CSS ({}) is outside the supported rendered subset; content order is preserved but layout is not",
                    property
                ),
            );
        }
        "list-style-type" => {
            if let Some(ordered) = classify_list_style_type(value) {
                context.list_ordered_hint = Some(ordered);
            } else {
                report_render_limitation(
                    report,
                    format!("list-style-type:{value}"),
                    format!(
                        "HTML CSS list-style-type:{} is outside the supported rendered subset and was ignored for list ordering",
                        value
                    ),
                );
            }
        }
        _ => {}
    });

    if !saw_direction_override
        && context.auto_direction
        && context.text_direction_origin == ValueOrigin::Synthetic
    {
        context.text_direction_origin = ValueOrigin::Estimated;
    }

    Some(context)
}

pub(crate) fn derive_whitespace_mode(
    tag: &str,
    style: Option<&str>,
    inherited: HtmlWhitespaceMode,
) -> HtmlWhitespaceMode {
    let mut mode = match tag {
        "pre" | "listing" | "xmp" | "plaintext" => HtmlWhitespaceMode::Preserve,
        _ => inherited,
    };
    for_each_style_declaration(style, |property, value| {
        if property == "white-space" {
            mode = match value {
                "pre" | "pre-wrap" | "break-spaces" => HtmlWhitespaceMode::Preserve,
                "pre-line" => HtmlWhitespaceMode::PreserveLineBreaks,
                "normal" | "nowrap" => HtmlWhitespaceMode::Collapse,
                _ => mode,
            };
        }
    });
    mode
}

pub(crate) fn report_render_limitation(report: &mut Reporter, key: String, message: String) {
    report.once(WarningKind::UnsupportedElement, key, || message);
}

/// Decide whether an element is visually hidden and should be skipped.
///
/// We use the same contract as mainstream document extractors — pandoc,
/// Apache Tika, Readability, html2text — which respect *visual* hiding
/// signals but NOT accessibility-tree hints.
///
/// Specifically:
///
/// * `hidden` HTML attribute → hides the element entirely (W3C HTML § 3.2.6)
/// * inline `display:none` → element is not rendered
/// * inline `visibility:hidden`/`collapse` → box is reserved but content is
///   invisible; extractors conventionally skip it
/// * inline `content-visibility:hidden` → same semantics as display:none
///   for rendering
///
/// `aria-hidden="true"` is intentionally NOT treated as a visibility signal.
/// Per the WAI-ARIA spec (§ 6.8), aria-hidden removes an element from the
/// accessibility tree — screen readers skip it — but has NO effect on visual
/// rendering. It is commonly used on decorative icons that duplicate nearby
/// text, but it is ALSO used on visible content that authors don't want
/// announced (e.g. FAQ internal notes, visible debugging markers, the
/// "aria-hidden" badge on the initial DOM element of React trees during
/// transitions). Treating it as a hide signal causes us to drop authored
/// content that every other mainstream extractor surfaces.
///
/// Stylesheet-based `display:none` (via `<style>` or external CSS) is not
/// detected because we don't evaluate stylesheets; authors relying on CSS
/// class hiding must additionally set the `hidden` attribute or an inline
/// style to guarantee extraction behaviour. This matches pandoc / Tika.
pub(crate) fn is_hidden(attrs: &GlobalAttrs) -> bool {
    if attrs.hidden {
        return true;
    }

    let mut not_displayed = false;
    let mut invisible = false;
    let mut content_hidden = false;
    for_each_style_declaration(attrs.style, |property, value| match property {
        "display" => not_displayed = value == "none",
        "visibility" => invisible = matches!(value, "hidden" | "collapse"),
        "content-visibility" => content_hidden = value == "hidden",
        _ => {}
    });
    not_displayed || invisible || content_hidden
}

/// Visit the declarations of a `style` attribute, lowercased, in the order in
/// which they take effect: `!important` ones last.
pub(crate) fn for_each_style_declaration(style: Option<&str>, mut f: impl FnMut(&str, &str)) {
    let Some(style) = style else {
        return;
    };

    let mut important = Vec::new();
    for declaration in style.split(';') {
        let Some((property, value)) = declaration.split_once(':') else {
            continue;
        };
        let property = property.trim().to_ascii_lowercase();
        let mut value = value.trim().to_ascii_lowercase();
        let normal_len = value
            .strip_suffix("important")
            .and_then(|rest| rest.trim_end().strip_suffix('!'))
            .map(|rest| rest.trim_end().len());
        if let Some(len) = normal_len {
            value.truncate(len);
        }
        if property.is_empty() || value.is_empty() {
            continue;
        }
        if normal_len.is_some() {
            important.push((property, value));
        } else {
            f(&property, &value);
        }
    }
    for (property, value) in &important {
        f(property, value);
    }
}

pub(crate) fn classify_list_style_type(value: &str) -> Option<bool> {
    match value {
        "disc" | "circle" | "square" | "none" | "disclosure-open" | "disclosure-closed" => {
            Some(false)
        }
        "decimal"
        | "decimal-leading-zero"
        | "lower-roman"
        | "upper-roman"
        | "lower-alpha"
        | "upper-alpha"
        | "lower-latin"
        | "upper-latin"
        | "lower-greek"
        | "armenian"
        | "georgian" => Some(true),
        _ => None,
    }
}

fn inherited_direction_origin(parent: &HtmlRenderContext) -> ValueOrigin {
    match parent.text_direction_origin {
        ValueOrigin::Observed => ValueOrigin::Reconstructed,
        other => other,
    }
}
