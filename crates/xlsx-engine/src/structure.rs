use betteroffice_xlsx::structure_merge::{Change, Replica, StateVector};
use betteroffice_xlsx::{CalculationOptions, SheetId};

fn error(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// Offline journal for a fixed sheet set, separate from the live cell room.
pub struct StructureReplica(Replica);

impl StructureReplica {
    pub fn new(source: &[u8], actor: &str, now_serial: Option<f64>) -> Result<Self, String> {
        Replica::open(
            source,
            actor.parse().map_err(error)?,
            CalculationOptions { now_serial },
        )
        .map(Self)
        .map_err(error)
    }

    pub fn edit(&mut self, sheet: u32, json: &str) -> Result<u32, String> {
        let change: Change = serde_json::from_str(json).map_err(error)?;
        self.0
            .edit(SheetId(sheet), change)
            .map(|id| id.sequence)
            .map_err(error)
    }

    pub fn state_vector(&self) -> Result<Vec<u8>, String> {
        serde_json::to_vec(self.0.state_vector()).map_err(error)
    }

    pub fn update_since(&self, vector: &[u8]) -> Result<Vec<u8>, String> {
        let remote = if vector.is_empty() {
            StateVector::default()
        } else {
            serde_json::from_slice(vector).map_err(error)?
        };
        self.0.update_since(&remote).map_err(error)
    }

    pub fn receive(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.0.receive(bytes).map_err(error)
    }

    pub fn conflicts_json(&self) -> Result<String, String> {
        serde_json::to_string(self.0.conflicts()).map_err(error)
    }

    pub fn save(&self) -> Result<Vec<u8>, String> {
        let (bytes, warnings) = self.0.workbook().save_with_warnings().map_err(error)?;
        if !warnings.is_empty() {
            return Err(error(format!("unsafe structure export: {warnings:?}")));
        }
        Ok(bytes)
    }
}

pub fn editor_input(input: &str) -> Result<String, String> {
    serde_json::to_string(&betteroffice_xlsx::EditorInput::parse(input)).map_err(error)
}
