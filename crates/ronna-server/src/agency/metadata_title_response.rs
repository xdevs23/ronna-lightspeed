use super::{Agency, Projection};

/// A settled title derivation in the metadata ledger (docs/block-agency.md
/// §2.2): no ask, inert — pure record. Its mere presence after the request
/// is what settles the request's `run()`.
#[derive(Debug, Clone, Copy)]
pub struct MetadataTitleResponse;

impl Agency for MetadataTitleResponse {}

/// Lives in the metadata ledger, which never enters the neutral pass —
/// invisible by inertness, nothing special-cased.
impl Projection for MetadataTitleResponse {}
