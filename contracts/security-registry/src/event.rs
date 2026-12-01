use soroban_sdk::{contractevent, Address, BytesN, Vec};

use crate::types::{DocKind, FlagOutcome, InspectionKind, Protection, Terms};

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
/// `reason_hash` is then the consent hash. After a `pay_down` to 0 it is
/// that call's evidence hash, and [`RecordPaidDown`] precedes it.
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

/// Part of a USD record's money has been collected or applied to the debt:
/// its face went from `previous_quantity` to `new_quantity`. At 0 the record
/// is closed, and [`RecordReleased`] follows.
///
/// * topics - `["record_paid_down", loan_id: u32, record_id: u32]`
/// * data - `[previous_quantity: i128, new_quantity: i128, evidence_hash: BytesN<32>]`
#[contractevent]
#[derive(Clone)]
pub struct RecordPaidDown {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub record_id: u32,
    pub previous_quantity: i128,
    pub new_quantity: i128,
    pub evidence_hash: BytesN<32>,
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

/// Emitted when LTV first goes above `default_ratio_bps` with no stale
/// price. A signal for the Risk Council only: nothing else changes.
///
/// * topics - `["default_breach", loan_id: u32]`
/// * data - `[ltv_bps: u32, default_ratio_bps: u32]`
#[contractevent]
#[derive(Clone)]
pub struct DefaultBreach {
    #[topic]
    pub loan_id: u32,
    pub ltv_bps: u32,
    pub default_ratio_bps: u32,
}

/// Emitted instead of [`DefaultBreach`] when LTV is above `default_ratio_bps`
/// but a counted goods record's price is stale: no breach is signalled until
/// it is revalued. Unlike [`PriceStale`], emitted whether or not a margin
/// call is open.
///
/// * topics - `["default_breach_price_stale", loan_id: u32]`
/// * data - `[ltv_bps: u32, default_ratio_bps: u32]`
#[contractevent]
#[derive(Clone)]
pub struct DefaultBreachPriceStale {
    #[topic]
    pub loan_id: u32,
    pub ltv_bps: u32,
    pub default_ratio_bps: u32,
}

/// Emitted when LTV is back at or below `default_ratio_bps` after a
/// [`DefaultBreach`], whatever the age of the prices.
///
/// * topics - `["default_breach_cleared", loan_id: u32]`
/// * data - `[ltv_bps: u32]`
#[contractevent]
#[derive(Clone)]
pub struct DefaultBreachCleared {
    #[topic]
    pub loan_id: u32,
    pub ltv_bps: u32,
}

/// * topics - `["inspection_recorded", loan_id: u32, record_id: u32, inspection_id: u32]`
/// * data - `[lot_id: u32, inspector: Address, kind: InspectionKind]`
#[contractevent]
#[derive(Clone)]
pub struct InspectionRecorded {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub record_id: u32,
    #[topic]
    pub inspection_id: u32,
    pub lot_id: u32,
    pub inspector: Address,
    pub kind: InspectionKind,
}

/// The variances are against `record_id`; `out_of_tolerance` marks one above
/// its tolerance. The records the approval flagged are the [`RecordFlagged`]
/// events that follow.
///
/// * topics - `["inspection_approved", loan_id: u32, record_id: u32, inspection_id: u32]`
/// * data - `[approved_by: Address, variance_reference_bps: i32, variance_previous_bps: i32, variance_grade_bps: i32, out_of_tolerance: bool]`
#[contractevent]
#[derive(Clone)]
pub struct InspectionApproved {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub record_id: u32,
    #[topic]
    pub inspection_id: u32,
    pub approved_by: Address,
    pub variance_reference_bps: i32,
    pub variance_previous_bps: i32,
    pub variance_grade_bps: i32,
    pub out_of_tolerance: bool,
}

/// The approval of `inspection_id` flagged `record_id`: the record it was
/// entered for, or the lot's counted goods record. Replaces any earlier flag
/// on the record. The flag stays until [`FlagResolved`] with `Accepted` or
/// `TopUpRequired`; a record that closes keeps it, but it can no longer be
/// resolved.
///
/// * topics - `["record_flagged", loan_id: u32, record_id: u32]`
/// * data - `[inspection_id: u32]`
#[contractevent]
#[derive(Clone)]
pub struct RecordFlagged {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub record_id: u32,
    pub inspection_id: u32,
}

/// `inspection_id` is the inspection that flagged the record.
///
/// * topics - `["flag_resolved", loan_id: u32, record_id: u32]`
/// * data - `[inspection_id: u32, outcome: FlagOutcome, reason_hash: BytesN<32>]`
#[contractevent]
#[derive(Clone)]
pub struct FlagResolved {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub record_id: u32,
    pub inspection_id: u32,
    pub outcome: FlagOutcome,
    pub reason_hash: BytesN<32>,
}

/// The buyer agreed in writing to extend the loan to `new_maturity`. The
/// extension itself is the Risk Council's `amend_economics` on the loan
/// registry.
///
/// * topics - `["extension_consent", loan_id: u32]`
/// * data - `[new_maturity: u64, consent_hash: BytesN<32>]`
#[contractevent]
#[derive(Clone)]
pub struct ExtensionConsent {
    #[topic]
    pub loan_id: u32,
    pub new_maturity: u64,
    pub consent_hash: BytesN<32>,
}

/// * topics - `["inspectors_set"]`
/// * data - `[inspectors: Vec<Address>]`
#[contractevent]
#[derive(Clone)]
pub struct InspectorsSet {
    pub inspectors: Vec<Address>,
}

/// * topics - `["loan_registry_set"]`
/// * data - `[loan_registry: Address]`
#[contractevent]
#[derive(Clone)]
pub struct LoanRegistrySet {
    pub loan_registry: Address,
}
