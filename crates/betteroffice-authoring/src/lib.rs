//! Native OOXML composition with no filesystem or transport.
pub mod docx;
pub mod package;
pub mod pptx;
pub mod xlsx;

fn err(e: impl ToString) -> String {
    e.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn insert_escapes_text_and_rejects_missing_anchors() {
        let title = docx::Block::Title {
            text: "Hello".into(),
        };
        let file = docx::create(vec![title], None).unwrap();
        let block = docx::Block::Paragraph {
            text: "A & B".into(),
            bold: vec![],
        };
        let edited = docx::insert(&file, vec![block], Some("Hello")).unwrap();
        let xml = package::xml(&mut package::open(&edited).unwrap(), "word/document.xml").unwrap();
        assert!(xml.contains("A &amp; B"));
        assert!(docx::insert(&file, vec![docx::Block::PageBreak], Some("missing")).is_err());
    }
    #[test]
    fn compose_requires_every_page() {
        let mut plan = pptx::Plan {
            titles: vec!["Title".into()],
            accent: "123456".into(),
            pages: Default::default(),
        };
        assert!(pptx::compose(&plan).is_err());
        plan.pages.insert(
            1,
            pptx::Page {
                slide: 1,
                text: "Body".into(),
                notes: None,
                table: None,
                chart: None,
                source: None,
            },
        );
        let file = pptx::compose(&plan).unwrap();
        assert!(
            package::xml(&mut package::open(&file).unwrap(), "ppt/slides/slide1.xml")
                .unwrap()
                .contains("Body")
        );
    }
}
