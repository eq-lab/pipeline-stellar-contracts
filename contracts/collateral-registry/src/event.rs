use soroban_sdk::{contractevent, Address, BytesN, String};

use crate::types::{Control, DocKind, Location, LotStage, ReleaseReason};

/// Emitted when a new lot is pledged.
///
/// * topics - `["pledged", loan_id: u32, lot_id: u32]`
#[contractevent]
#[derive(Clone)]
pub struct Pledged {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub lot_id: u32,
}

/// * topics - `["haircut_set", loan_id: u32, lot_id: u32]`
/// * data - `[bps: u32]`
#[contractevent]
#[derive(Clone)]
pub struct HaircutSet {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub lot_id: u32,
    pub bps: u32,
}

/// * topics - `["floor_set", loan_id: u32]`
/// * data - `[bps: u32]`
#[contractevent]
#[derive(Clone)]
pub struct FloorSet {
    #[topic]
    pub loan_id: u32,
    pub bps: u32,
}

/// * topics - `["revalued", loan_id: u32, lot_id: u32]`
/// * data - `[value_per_unit: i128, benchmark: Symbol, report_hash: BytesN<32>]`
#[contractevent]
#[derive(Clone)]
pub struct Revalued {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub lot_id: u32,
    pub value_per_unit: i128,
    pub benchmark: soroban_sdk::Symbol,
    pub report_hash: BytesN<32>,
}

/// * topics - `["stage_updated", loan_id: u32, lot_id: u32]`
/// * data - `[stage: LotStage, location: Option<Location>]`
#[contractevent]
#[derive(Clone)]
pub struct StageUpdated {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub lot_id: u32,
    pub stage: LotStage,
    pub location: Option<Location>,
}

/// * topics - `["control_updated", loan_id: u32, lot_id: u32]`
/// * data - `[control: Control]`
#[contractevent]
#[derive(Clone)]
pub struct ControlUpdated {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub lot_id: u32,
    pub control: Control,
}

/// * topics - `["doc_added", loan_id: u32, lot_id: u32]`
/// * data - `[kind: DocKind, sha256: BytesN<32>]`
#[contractevent]
#[derive(Clone)]
pub struct DocAdded {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub lot_id: u32,
    pub kind: DocKind,
    pub sha256: BytesN<32>,
}

/// * topics - `["quantity_adjusted", loan_id: u32, lot_id: u32]`
/// * data - `[old: i128, new: i128, reason: String, sha256: BytesN<32>]`
#[contractevent]
#[derive(Clone)]
pub struct QuantityAdjusted {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub lot_id: u32,
    pub old: i128,
    pub new: i128,
    pub reason: String,
    pub sha256: BytesN<32>,
}

/// * topics - `["released", loan_id: u32, lot_id: u32]`
/// * data - `[qty: i128, reason: ReleaseReason, ref_hash: BytesN<32>]`
#[contractevent]
#[derive(Clone)]
pub struct Released {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub lot_id: u32,
    pub qty: i128,
    pub reason: ReleaseReason,
    pub ref_hash: BytesN<32>,
}

/// * topics - `["liquidated", loan_id: u32, lot_id: u32]`
/// * data - `[sale_id: u32, qty: i128]`
#[contractevent]
#[derive(Clone)]
pub struct Liquidated {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub lot_id: u32,
    pub sale_id: u32,
    pub qty: i128,
}

/// Emitted whenever `coverage(loan_id)` is below `floor_bps`. Every
/// state-mutating method runs this check at its end; anyone may also call
/// `check_coverage` directly.
///
/// * topics - `["margin_call", loan_id: u32]`
/// * data - `[coverage_bps: u32, floor_bps: u32]`
#[contractevent]
#[derive(Clone)]
pub struct MarginCall {
    #[topic]
    pub loan_id: u32,
    pub coverage_bps: u32,
    pub floor_bps: u32,
}

/// * topics - `["loan_registry_set"]`
/// * data - `[loan_registry: Address]`
#[contractevent]
#[derive(Clone)]
pub struct LoanRegistrySet {
    pub loan_registry: Address,
}
