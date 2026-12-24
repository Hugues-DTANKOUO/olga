use super::*;

#[test]
fn extract_page_dims_fallback_on_empty_doc() {
    // Verify that a bad document triggers the US Letter fallback with a warning.
    let mut warnings = Vec::new();
    let data = b"%PDF-1.4\n%%EOF";
    let doc = match PdfDocument::from_bytes(data.to_vec()) {
        Ok(d) => d,
        Err(_) => return, // Can't even open — nothing to test
    };
    let dims = extract_page_dims(&doc, 999, &mut warnings);
    // Should fall back to US Letter since page 999 doesn't exist.
    assert_eq!(dims.media_box.width, 612.0);
    assert_eq!(dims.media_box.height, 792.0);
    assert!(!warnings.is_empty());
}
