// Sheet protection and workbook structure protection are independent in Excel.
// Refuse rearranging tabs if the package cannot prove that it is unlocked.
pub fn tabs_unlocked(bytes: &[u8]) -> Result<bool, String> {
    use quick_xml::{Reader, events::Event};
    use std::io::{Cursor, Read};
    let invalid = || "cannot verify workbook protection".to_string();
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| invalid())?;
    let mut part = archive.by_name("xl/workbook.xml").map_err(|_| invalid())?;
    if part.size() > 8 * 1024 * 1024 {
        return Err(invalid());
    }
    let mut xml = Vec::new();
    part.read_to_end(&mut xml).map_err(|_| invalid())?;
    let mut reader = Reader::from_reader(xml.as_slice());
    loop {
        match reader.read_event().map_err(|_| invalid())? {
            Event::Start(e) | Event::Empty(e)
                if e.local_name().as_ref() == b"workbookProtection" =>
            {
                for attribute in e.attributes() {
                    let attribute = attribute.map_err(|_| invalid())?;
                    if attribute.key.as_ref() == b"lockStructure"
                        && !matches!(attribute.value.as_ref(), b"false" | b"0")
                    {
                        return Ok(false);
                    }
                }
            }
            Event::Eof => return Ok(true),
            _ => (),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    #[test]
    fn tab_edits_refuse_workbook_protection_even_with_unprotected_sheets() {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("xl/workbook.xml", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(br#"<x:workbook xmlns:x="urn:example"><x:workbookProtection lockStructure="1"/></x:workbook>"#).unwrap();
        assert!(!super::tabs_unlocked(&zip.finish().unwrap().into_inner()).unwrap());
        assert!(super::tabs_unlocked(b"corrupt").is_err());
    }
}
