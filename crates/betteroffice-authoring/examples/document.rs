use betteroffice_authoring::docx::{Block, create, insert};

fn main() -> Result<(), String> {
    let document = create(
        vec![Block::Title {
            text: "Agenda".into(),
        }],
        None,
    )?;
    let entry = Block::Paragraph {
        text: "Review the budget".into(),
        bold: vec!["budget".into()],
    };
    let updated = insert(&document, vec![entry], Some("Agenda"))?;
    println!("Updated document contains {} bytes", updated.len());
    Ok(())
}
