//! Characters of the symbol fonts behind `w:sym`.
//!
//! `w:sym` names a glyph of a font, not a character: in Symbol and the
//! Wingdings family the code says nothing to a reader without the table.

/// The character `code` stands for in `font`, or U+FFFD when it is unknown.
pub(super) fn symbol_char(font: &str, code: u32) -> char {
    // Symbol fonts are addressed through the private use area F000-F0FF.
    let glyph = match code {
        0xF000..=0xF0FF => (code - 0xF000) as u8,
        0x20..=0xFF if is_symbol_font(font) => code as u8,
        _ => return char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER),
    };
    let table = match font.to_ascii_lowercase().as_str() {
        "symbol" => symbol,
        "wingdings" => wingdings,
        "wingdings 2" => wingdings_2,
        _ => |_| None,
    };
    table(glyph).unwrap_or(char::REPLACEMENT_CHARACTER)
}

fn is_symbol_font(font: &str) -> bool {
    font.eq_ignore_ascii_case("symbol")
        || font
            .get(..9)
            .is_some_and(|name| name.eq_ignore_ascii_case("wingdings"))
}

fn symbol(glyph: u8) -> Option<char> {
    const UPPER: [char; 26] = [
        'Α', 'Β', 'Χ', 'Δ', 'Ε', 'Φ', 'Γ', 'Η', 'Ι', 'ϑ', 'Κ', 'Λ', 'Μ', 'Ν', 'Ο', 'Π', 'Θ', 'Ρ',
        'Σ', 'Τ', 'Υ', 'ς', 'Ω', 'Ξ', 'Ψ', 'Ζ',
    ];
    const LOWER: [char; 26] = [
        'α', 'β', 'χ', 'δ', 'ε', 'φ', 'γ', 'η', 'ι', 'ϕ', 'κ', 'λ', 'μ', 'ν', 'ο', 'π', 'θ', 'ρ',
        'σ', 'τ', 'υ', 'ϖ', 'ω', 'ξ', 'ψ', 'ζ',
    ];
    Some(match glyph {
        b'A'..=b'Z' => UPPER[usize::from(glyph - b'A')],
        b'a'..=b'z' => LOWER[usize::from(glyph - b'a')],
        0x22 => '∀',
        0x24 => '∃',
        0x27 => '∋',
        0x2A => '∗',
        0x2D => '−',
        0x40 => '≅',
        0x5C => '∴',
        0x5E => '⊥',
        0x7E => '∼',
        0x20..=0x7D => char::from(glyph),
        0xA0 => '€',
        0xA2 => '′',
        0xA3 => '≤',
        0xA4 => '⁄',
        0xA5 => '∞',
        0xAB => '↔',
        0xAC => '←',
        0xAD => '↑',
        0xAE => '→',
        0xAF => '↓',
        0xB0 => '°',
        0xB1 => '±',
        0xB2 => '″',
        0xB3 => '≥',
        0xB4 => '×',
        0xB5 => '∝',
        0xB6 => '∂',
        0xB7 => '•',
        0xB8 => '÷',
        0xB9 => '≠',
        0xBA => '≡',
        0xBB => '≈',
        0xBC => '…',
        0xC5 => '⊕',
        0xC6 => '∅',
        0xC7 => '∩',
        0xC8 => '∪',
        0xCC => '⊂',
        0xCE => '∈',
        0xCF => '∉',
        0xD0 => '∠',
        0xD1 => '∇',
        0xD2 => '®',
        0xD3 => '©',
        0xD4 => '™',
        0xD5 => '∏',
        0xD6 => '√',
        0xD7 => '⋅',
        0xD8 => '¬',
        0xD9 => '∧',
        0xDA => '∨',
        0xDB => '⇔',
        0xDC => '⇐',
        0xDE => '⇒',
        0xE5 => '∑',
        0xF2 => '∫',
        _ => return None,
    })
}

fn wingdings(glyph: u8) -> Option<char> {
    Some(match glyph {
        0x20 => ' ',
        0x28 => '☎',
        0x2A => '✉',
        0x46 => '☞',
        0x4A => '☺',
        0x4C => '☹',
        0x6C => '●',
        0x6E => '■',
        0x6F => '□',
        0x71 => '❑',
        0x75 => '◆',
        0x76 => '❖',
        0x9F => '•',
        0xA7 => '▪',
        0xA8 => '◻',
        0xD8 => '➢',
        0xDF => '←',
        0xE0 => '→',
        0xE1 => '↑',
        0xE2 => '↓',
        0xE8 => '➔',
        0xF0 => '⇨',
        0xFB => '✗',
        0xFC => '✓',
        0xFD => '☒',
        0xFE => '☑',
        _ => return None,
    })
}

fn wingdings_2(glyph: u8) -> Option<char> {
    Some(match glyph {
        0x20 => ' ',
        0x4F => '✗',
        0x50 => '✓',
        0x52 => '☑',
        0x51 | 0x53 | 0x54 => '☒',
        0xA3 => '☐',
        _ => return None,
    })
}
