#[test]
fn decode_web_fonts_without_changing_registered_fonts() {
    let raw = include_bytes!("fonts/LiberationSans-Regular.ttf");
    for font in [
        include_bytes!("fonts/LiberationSans-Regular.woff").as_slice(),
        include_bytes!("fonts/LiberationSans-Regular.woff2").as_slice(),
    ] {
        let decoded = docx_edit::decode_resident_font(font).unwrap();
        let mut registry = ooxml_text::FontStore::new();
        registry.register(decoded).unwrap();
        assert_eq!(registry.font_count(), 1);
    }
    assert_eq!(docx_edit::decode_resident_font(raw).unwrap(), raw);
    for font in [b"wOF2".as_slice(), b"wOFF".as_slice(), &[1, 2, 3]] {
        assert!(docx_edit::decode_resident_font(font).is_err());
    }
}

#[test]
fn decoding_rejects_the_same_invalid_sfnt_as_registration() {
    let font = include_bytes!("fonts/LiberationSans-Regular.ttf");
    for table in [b"head", b"hhea", b"OS/2"] {
        let mut bytes = font.to_vec();
        let start = bytes[12..]
            .as_chunks::<16>()
            .0
            .iter()
            .position(|row| &row[..4] == table)
            .unwrap()
            * 16
            + 12;
        bytes[start..start + 4].copy_from_slice(b"xxxx");
        let registered = ooxml_text::FontStore::new()
            .register(bytes.clone())
            .unwrap_err();
        assert_eq!(
            docx_edit::decode_resident_font(&bytes),
            Err(docx_edit::ResidentFontError::InvalidFont(
                registered.to_string()
            ))
        );
    }
}
