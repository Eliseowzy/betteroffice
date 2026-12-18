use wasm_bindgen::prelude::*;
use xlsx_engine::structure::StructureReplica;

fn error(message: String) -> JsError {
    JsError::new(&message)
}

/// Offline journal for a fixed sheet set, separate from the live cell room.
#[wasm_bindgen]
pub struct XlsxStructureReplica(StructureReplica);

#[wasm_bindgen]
impl XlsxStructureReplica {
    #[wasm_bindgen(js_name = parseEditorInput)]
    pub fn parse_editor_input(input: &str) -> Result<String, JsError> {
        xlsx_engine::structure::editor_input(input).map_err(error)
    }

    #[wasm_bindgen(constructor)]
    pub fn new(source: &[u8], actor: &str, now_serial: Option<f64>) -> Result<Self, JsError> {
        StructureReplica::new(source, actor, now_serial)
            .map(Self)
            .map_err(error)
    }

    pub fn edit(&mut self, sheet: u32, json: &str) -> Result<u32, JsError> {
        self.0.edit(sheet, json).map_err(error)
    }

    #[wasm_bindgen(js_name = stateVector)]
    pub fn state_vector(&self) -> Result<Vec<u8>, JsError> {
        self.0.state_vector().map_err(error)
    }

    #[wasm_bindgen(js_name = updateSince)]
    pub fn update_since(&self, vector: &[u8]) -> Result<Vec<u8>, JsError> {
        self.0.update_since(vector).map_err(error)
    }

    pub fn receive(&mut self, bytes: &[u8]) -> Result<(), JsError> {
        self.0.receive(bytes).map_err(error)
    }

    #[wasm_bindgen(js_name = conflictsJson)]
    pub fn conflicts_json(&self) -> Result<String, JsError> {
        self.0.conflicts_json().map_err(error)
    }

    pub fn save(&self) -> Result<Vec<u8>, JsError> {
        self.0.save().map_err(error)
    }
}
