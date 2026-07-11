use super::Agency;

/// A settled title derivation in the metadata ledger (docs/block-agency.md
/// §2.2): no ask, inert — pure record. Its mere presence after the request
/// is what settles the request's `run()`.
#[derive(Debug, Clone, Copy)]
pub struct MetadataTitleResponse;

impl Agency for MetadataTitleResponse {}
