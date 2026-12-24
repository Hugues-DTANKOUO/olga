use crate::formats::xlsx::workbook_support::parse_style_profile;

#[test]
fn parse_style_profile_marks_date_styles() {
    let xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <numFmts count="1">
    <numFmt numFmtId="165" formatCode="yyyy-mm-dd"/>
  </numFmts>
  <cellXfs count="2">
    <xf numFmtId="0"/>
    <xf numFmtId="165"/>
  </cellXfs>
</styleSheet>"#;

    let profile = parse_style_profile(xml).unwrap();
    assert!(profile.is_date_style(Some(1)));
    assert!(!profile.is_date_style(Some(0)));
}
