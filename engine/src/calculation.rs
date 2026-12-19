//! Metadata from the same declarations that produce the Rust methods.
//! SQL compilation lives only in the native reader.
use serde::Serialize;

pub enum Calculation {
    Remaining {
        name: &'static str,
        units: &'static str,
        used: &'static str,
    },
    Both {
        name: &'static str,
        left: &'static str,
        right: &'static str,
    },
}

#[derive(Serialize)]
pub struct TargetCount {
    pub into: &'static str,
    pub field: &'static str,
    pub source: &'static str,
    pub key: &'static str,
    pub filter: &'static str,
    pub scope: &'static str,
}
