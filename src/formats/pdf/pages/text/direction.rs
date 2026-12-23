//! Text-direction inference.

use pdf_oxide::text::rtl_detector::is_rtl_text;

use crate::formats::pdf::types::*;
use crate::model::*;

pub(super) fn infer_span_text_direction(chars: &[&RawChar]) -> (TextDirection, ValueOrigin) {
    let mut rtl_chars = 0;
    let mut ltr_chars = 0;
    for ch in chars {
        if is_rtl_text(ch.text as u32) {
            rtl_chars += 1;
        } else if ch.text.is_alphabetic() {
            ltr_chars += 1;
        }
    }

    let direction = match (rtl_chars > 0, ltr_chars > 0) {
        (true, true) => TextDirection::Mixed,
        (true, false) => TextDirection::RightToLeft,
        _ => TextDirection::LeftToRight,
    };
    let origin = if rtl_chars > 0 || ltr_chars > 0 {
        ValueOrigin::Reconstructed
    } else {
        ValueOrigin::Estimated
    };
    (direction, origin)
}
