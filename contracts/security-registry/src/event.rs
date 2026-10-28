use soroban_sdk::{contractevent, Address, BytesN};

use crate::types::{DocKind, Protection, Terms};

/// * topics - `["record_registered", loan_id: u32, record_id: u32]`
/// * data - `[lot_id: u32, protection: Protection]`
#[contractevent]
#[derive(Clone)]
pub struct RecordRegistered {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub record_id: u32,
    pub lot_id: u32,
    pub protection: Protection,
}

/// * topics - `["record_perfected", loan_id: u32, record_id: u32]`
/// * data - `[evidence_hash: BytesN<32>]`
#[contractevent]
#[derive(Clone)]
pub struct RecordPerfected {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub record_id: u32,
    pub evidence_hash: BytesN<32>,
}

/// `to_record_id` takes over from `from_record_id` on their lot: `to` is
/// now `Active`, `from` `Released`.
///
/// * topics - `["record_handed_over", loan_id: u32, from_record_id: u32, to_record_id: u32]`
/// * data - `[evidence_hash: BytesN<32>]`
#[contractevent]
#[derive(Clone)]
pub struct RecordHandedOver {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub from_record_id: u32,
    #[topic]
    pub to_record_id: u32,
    pub evidence_hash: BytesN<32>,
}

/// * topics - `["record_attested", loan_id: u32, record_id: u32]`
/// * data - `[attested_by: Address]`
#[contractevent]
#[derive(Clone)]
pub struct RecordAttested {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub record_id: u32,
    pub attested_by: Address,
}

/// * topics - `["doc_added", loan_id: u32, record_id: u32]`
/// * data - `[kind: DocKind, sha256: BytesN<32>]`
#[contractevent]
#[derive(Clone)]
pub struct DocAdded {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub record_id: u32,
    pub kind: DocKind,
    pub sha256: BytesN<32>,
}

/// `by_consent` marks the Risk Council's `release_with_consent`;
/// `reason_hash` is then the consent hash.
///
/// * topics - `["record_released", loan_id: u32, record_id: u32]`
/// * data - `[reason_hash: BytesN<32>, by_consent: bool]`
#[contractevent]
#[derive(Clone)]
pub struct RecordReleased {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub record_id: u32,
    pub reason_hash: BytesN<32>,
    pub by_consent: bool,
}

/// * topics - `["mandate_breach", loan_id: u32]`
/// * data - `[evidence_hash: BytesN<32>]`
#[contractevent]
#[derive(Clone)]
pub struct MandateBreach {
    #[topic]
    pub loan_id: u32,
    pub evidence_hash: BytesN<32>,
}

/// * topics - `["enforcement_started", loan_id: u32, record_id: u32]`
#[contractevent]
#[derive(Clone)]
pub struct EnforcementStarted {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub record_id: u32,
}

/// The proceeds are booked by the minter's `repay` with `sale_id = record_id`.
///
/// * topics - `["record_enforced", loan_id: u32, record_id: u32]`
/// * data - `[proceeds_hash: BytesN<32>]`
#[contractevent]
#[derive(Clone)]
pub struct RecordEnforced {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub record_id: u32,
    pub proceeds_hash: BytesN<32>,
}

/// * topics - `["terms_set", loan_id: u32]`
/// * data - `[terms: Terms]`
#[contractevent]
#[derive(Clone)]
pub struct TermsSet {
    #[topic]
    pub loan_id: u32,
    pub terms: Terms,
}

/// * topics - `["revalued", loan_id: u32, record_id: u32]`
/// * data - `[value_per_unit: i128, benchmark: Symbol, report_hash: BytesN<32>]`
#[contractevent]
#[derive(Clone)]
pub struct Revalued {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub record_id: u32,
    pub value_per_unit: i128,
    pub benchmark: soroban_sdk::Symbol,
    pub report_hash: BytesN<32>,
}

/// Emitted when LTV first goes above `margin_call_ratio_bps` with no stale
/// price, opening a margin call. Every write with a loan runs this check at
/// its end; anyone may also call `check_coverage` directly.
///
/// * topics - `["margin_call", loan_id: u32]`
/// * data - `[ltv_bps: u32, margin_call_ratio_bps: u32, cure_by: u64]`
#[contractevent]
#[derive(Clone)]
pub struct MarginCall {
    #[topic]
    pub loan_id: u32,
    pub ltv_bps: u32,
    pub margin_call_ratio_bps: u32,
    pub cure_by: u64,
}

/// Emitted instead of [`MarginCall`] when LTV is above
/// `margin_call_ratio_bps` but a counted goods record's price is stale: no
/// margin call opens until it is revalued.
///
/// * topics - `["price_stale", loan_id: u32]`
/// * data - `[ltv_bps: u32, margin_call_ratio_bps: u32]`
#[contractevent]
#[derive(Clone)]
pub struct PriceStale {
    #[topic]
    pub loan_id: u32,
    pub ltv_bps: u32,
    pub margin_call_ratio_bps: u32,
}

/// Emitted when LTV is back at or below `advance_ratio_bps` on an open
/// margin call.
///
/// * topics - `["margin_call_cured", loan_id: u32]`
/// * data - `[ltv_bps: u32]`
#[contractevent]
#[derive(Clone)]
pub struct MarginCallCured {
    #[topic]
    pub loan_id: u32,
    pub ltv_bps: u32,
}

/// * topics - `["loan_registry_set"]`
/// * data - `[loan_registry: Address]`
#[contractevent]
#[derive(Clone)]
pub struct LoanRegistrySet {
    pub loan_registry: Address,
}
