use napi::{Error, Result, bindgen_prelude::Uint8Array};
use napi_derive::napi;
use xlsx_engine::structure::StructureReplica;

#[napi]
pub struct XlsxStructureReplica {
    inner: Option<StructureReplica>,
}

impl XlsxStructureReplica {
    fn replica(&mut self) -> Result<&mut StructureReplica> {
        self.inner
            .as_mut()
            .ok_or_else(|| Error::from_reason("XlsxStructureReplica was freed"))
    }
}

#[napi]
impl XlsxStructureReplica {
    #[napi(catch_unwind, constructor)]
    pub fn new(source: Uint8Array, actor: String, now_serial: Option<f64>) -> Result<Self> {
        let replica =
            StructureReplica::new(&source, &actor, now_serial).map_err(Error::from_reason)?;
        Ok(Self {
            inner: Some(replica),
        })
    }

    #[napi(catch_unwind)]
    pub fn edit(&mut self, sheet: u32, json: String) -> Result<u32> {
        self.replica()?
            .edit(sheet, &json)
            .map_err(Error::from_reason)
    }

    #[napi(catch_unwind)]
    pub fn state_vector(&mut self) -> Result<Uint8Array> {
        self.replica()?
            .state_vector()
            .map(Into::into)
            .map_err(Error::from_reason)
    }

    #[napi(catch_unwind)]
    pub fn update_since(&mut self, vector: Uint8Array) -> Result<Uint8Array> {
        self.replica()?
            .update_since(&vector)
            .map(Into::into)
            .map_err(Error::from_reason)
    }

    #[napi(catch_unwind)]
    pub fn receive(&mut self, bytes: Uint8Array) -> Result<()> {
        self.replica()?.receive(&bytes).map_err(Error::from_reason)
    }

    #[napi(catch_unwind)]
    pub fn conflicts_json(&mut self) -> Result<String> {
        self.replica()?.conflicts_json().map_err(Error::from_reason)
    }

    #[napi(catch_unwind)]
    pub fn save(&mut self) -> Result<Uint8Array> {
        self.replica()?
            .save()
            .map(Into::into)
            .map_err(Error::from_reason)
    }

    #[napi(catch_unwind)]
    pub fn free(&mut self) {
        self.inner = None;
    }
}
