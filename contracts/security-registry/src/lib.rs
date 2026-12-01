#![no_std]
//! The security registry: one record per piece of security the lenders hold
//! for a loan (an endorsed B/L, a warehouse pledge, an assigned receivable,
//! ...), grouped into lots: one batch of goods, or the money that stands for
//! it. Each record is a soulbound NFT (`token_id` = `record_id`) held by the
//! holder of the loan's NFT and burned when the record ends; it carries no
//! value. Inspection operators enter independent inspectors' certificates
//! against goods records; the contract computes the variances and flags what is
//! out of tolerance. The registry computes each loan's value, LTV and
//! margin-call state. It reads the loan registry and never writes to it.
use soroban_sdk::{
    contract, contractimpl, panic_with_error, vec, Address, BytesN, Env, IntoVal, String, Symbol,
    Vec,
};
use stellar_access::ownable::{self as ownable, Ownable};
use stellar_contract_utils::pausable::{self as pausable, Pausable};
use stellar_contract_utils::upgradeable::{self as upgradeable, Upgradeable};
use stellar_macros::{only_owner, when_not_paused};
use stellar_tokens::non_fungible::{burnable::emit_burn, Base, NonFungibleToken};
use ttl::extend_instance;

mod error;
mod event;
mod interface;
mod storage;
mod types;

pub use error::SecurityRegistryError;
pub use types::{
    Control, ControlKind, CountedRecord, CoverageDetail, Doc, DocKind, FlagOutcome, Inspection,
    InspectionKind, LatestInspection, Lot, Mark, NewInspection, NewRecord, PaymentTerm, Perfection,
    Protection, Record, RecordStatus, Terms, Unit,
};

use storage as store;

#[cfg(test)]
mod test;

/// Quantities and marks are 7dp.
const UNIT: i128 = 10_000_000;
/// `value_per_unit` a USD record is auto-marked at by `register` (par, 7dp
/// scale).
pub const PAR_VALUE: i128 = UNIT;
/// Documents `register` and `add_doc` may fill; the evidence `perfect`,
/// `handover` and `mark_enforced` add goes on top, so a full list never
/// blocks them.
const MAX_DOCS_PER_RECORD: u32 = 16;
const BPS_ONE: u128 = 10_000;
/// NFT collection metadata. Constants rather than constructor arguments, so a
/// deployment upgraded in place needs no metadata migration.
const NAME: &str = "Pipeline Security Registry";
const SYMBOL: &str = "PLSR";

fn first_mark(v: &Vec<Mark>) -> Option<Mark> {
    v.get(0)
}

/// `(found - base) / base`, in bps, rounded half away from zero and saturating
/// at `i32`, so anything found against a base of 0 saturates (0 against 0 is
/// 0). 0 for a negative base: nothing to compare against.
fn variance_bps(found: i128, base: i128) -> i32 {
    // Callers skip a base they don't have (no earlier count, no grade), so a
    // base of 0 is a real count of nothing.
    if base == 0 {
        return found.signum() as i32 * i32::MAX;
    }
    if base < 0 {
        return 0;
    }
    let bps = found
        .abs_diff(base)
        .checked_mul(2 * BPS_ONE)
        .and_then(|n| n.checked_add(base as u128))
        .map(|n| n / (2 * base as u128));
    let bps = match bps {
        Some(bps) if bps <= i32::MAX as u128 => bps as i32,
        _ => i32::MAX,
    };
    if found < base {
        -bps
    } else {
        bps
    }
}

/// `inspection`'s variances against `record`'s references, in bps, as
/// `(quantity, grade)`: quantity unless it is an assay, grade when both
/// sides have one; 0 otherwise.
fn reference_variances(inspection: &Inspection, record: &Record) -> (i32, i32) {
    let quantity = if inspection.kind.measures_quantity() {
        variance_bps(inspection.quantity, record.reference_quantity)
    } else {
        0
    };
    let grade = if inspection.grade != 0 && record.reference_grade != 0 {
        variance_bps(inspection.grade, record.reference_grade)
    } else {
        0
    };
    (quantity, grade)
}

/// Whether a variance is above its tolerance: quantity against the
/// reference or the previous count, grade against the reference.
fn is_out_of_tolerance(
    terms: &Terms,
    reference_bps: i32,
    previous_bps: i32,
    grade_bps: i32,
) -> bool {
    reference_bps.unsigned_abs() > terms.tolerance_bps
        || previous_bps.unsigned_abs() > terms.tolerance_bps
        || grade_bps.unsigned_abs() > terms.grade_tolerance_bps
}

#[contract]
pub struct SecurityRegistry;

#[contractimpl]
impl SecurityRegistry {
    /// * `owner` - Account granted ownership (intended to be the access-manager).
    /// * `loan_registry` - The loan registry this contract reads (never writes to).
    pub fn __constructor(e: &Env, owner: Address, loan_registry: Address) {
        extend_instance(e);
        ownable::set_owner(e, &owner);
        store::set_loan_registry(e, &loan_registry);
    }

    // ################## RECORDS (SECURITY_AGENT) ##################
    //
    // Direct calls checked against the access-manager, so the contract sees
    // the agent: `perfect` and `attest` record who confirmed.

    /// Registers a `PendingPerfection` record against `loan_id`. `lot_id` 0
    /// opens a new lot; a later record of the same batch passes its lot. The
    /// loan must exist, not be `Closed`, and have terms. A USD record is
    /// marked at par. Mints the record's NFT to the holder of the loan's
    /// NFT. Returns the `record_id`.
    #[when_not_paused]
    pub fn register(e: &Env, caller: Address, loan_id: u32, lot_id: u32, record: NewRecord) -> u32 {
        Self::ensure_can_call(e, &caller, "register");
        extend_instance(e);
        Self::ensure_loan_not_closed(e, loan_id);
        Self::loan_terms(e, loan_id);
        Self::validate_new_record(e, &record);
        let lot_id = Self::assign_lot(e, loan_id, lot_id, &record);
        let mark = Self::initial_mark(e, &record.unit);

        let NewRecord {
            protection,
            commodity,
            unit,
            reference_quantity,
            reference_grade,
            region,
            site_hash,
            control,
            perfection,
            release_condition,
            docs,
        } = record;
        let record_id = store::next_record_id(e);
        store::open_record(e, loan_id, record_id);
        store::set_record(
            e,
            &Record {
                record_id,
                loan_id,
                lot_id,
                protection: protection.clone(),
                commodity,
                unit,
                reference_quantity,
                reference_grade,
                region,
                site_hash,
                control,
                perfection,
                release_condition,
                docs,
                status: RecordStatus::PendingPerfection,
                perfected_at: 0,
                attested_by: None,
                attested_at: 0,
                flagged_by: 0,
                mark,
            },
        );
        Base::mint(e, &Self::loan_holder(e, loan_id), record_id);

        event::RecordRegistered {
            loan_id,
            record_id,
            lot_id,
            protection,
        }
        .publish(e);
        Self::update_margin_call(e, loan_id);
        record_id
    }

    /// `PendingPerfection` -> `Active`: the security is legally effective.
    /// Adds `evidence_hash` as a `Perfection` doc; counts as the agent's
    /// first confirmation. A counting record's lot must have no `Active`
    /// counting record (replacing one is a `handover`), and must never have
    /// had one go under enforcement: those goods are being sold, so a
    /// later paper for them stays `PendingPerfection` until released.
    #[when_not_paused]
    pub fn perfect(e: &Env, caller: Address, record_id: u32, evidence_hash: BytesN<32>) {
        Self::ensure_can_call(e, &caller, "perfect");
        extend_instance(e);
        let mut record = store::get_record(e, record_id);
        Self::ensure_status(e, &record, RecordStatus::PendingPerfection);
        Self::ensure_lot_can_count(e, &record);
        Self::activate(e, &mut record, caller, evidence_hash.clone());
        store::set_record(e, &record);

        event::RecordPerfected {
            loan_id: record.loan_id,
            record_id,
            evidence_hash,
        }
        .publish(e);
        Self::update_margin_call(e, record.loan_id);
    }

    /// The papers change, the lot stays: `to_record_id` becomes `Active` as
    /// in `perfect` and `from_record_id` is released, in one step. `from`
    /// must be `Active`, counting and not flagged; `to` `PendingPerfection`,
    /// counting, and of the same loan and lot. `to` takes `from`'s mark when
    /// their commodity and unit match.
    #[when_not_paused]
    pub fn handover(
        e: &Env,
        caller: Address,
        from_record_id: u32,
        to_record_id: u32,
        evidence_hash: BytesN<32>,
    ) {
        Self::ensure_can_call(e, &caller, "handover");
        extend_instance(e);
        let mut from = store::get_record(e, from_record_id);
        let mut to = store::get_record(e, to_record_id);
        Self::ensure_can_hand_over(e, &from, &to);

        if to.commodity == from.commodity && to.unit == from.unit {
            to.mark = from.mark.clone();
        }
        Self::activate(e, &mut to, caller, evidence_hash.clone());
        store::set_record(e, &to);
        from.status = RecordStatus::Released;
        Self::close(e, &from);

        event::RecordHandedOver {
            loan_id: from.loan_id,
            from_record_id,
            to_record_id,
            evidence_hash,
        }
        .publish(e);
        Self::update_margin_call(e, from.loan_id);
    }

    /// The agent confirms an `Active` record still stands.
    #[when_not_paused]
    pub fn attest(e: &Env, caller: Address, record_id: u32) {
        Self::ensure_can_call(e, &caller, "attest");
        extend_instance(e);
        let mut record = store::get_record(e, record_id);
        Self::ensure_status(e, &record, RecordStatus::Active);

        record.attested_by = Some(caller.clone());
        record.attested_at = e.ledger().timestamp();
        store::set_record(e, &record);

        event::RecordAttested {
            loan_id: record.loan_id,
            record_id,
            attested_by: caller,
        }
        .publish(e);
        Self::update_margin_call(e, record.loan_id);
    }

    /// Attaches a supporting document reference to a record (up to 16; no
    /// removal).
    #[when_not_paused]
    pub fn add_doc(e: &Env, caller: Address, record_id: u32, kind: DocKind, sha256: BytesN<32>) {
        Self::ensure_can_call(e, &caller, "add_doc");
        extend_instance(e);
        let mut record = store::get_record(e, record_id);
        if record.docs.len() >= MAX_DOCS_PER_RECORD {
            panic_with_error!(e, SecurityRegistryError::TooManyDocs);
        }
        record.docs.push_back(Doc {
            kind: kind.clone(),
            sha256: sha256.clone(),
        });
        store::set_record(e, &record);

        event::DocAdded {
            loan_id: record.loan_id,
            record_id,
            kind,
            sha256,
        }
        .publish(e);
        Self::update_margin_call(e, record.loan_id);
    }

    /// Releases an open record: it no longer secures the loan. Allowed when
    /// the record is `PendingPerfection` or `InsuranceLossPayee`, the loan's
    /// outstanding principal is 0, or LTV without the record is at most
    /// `advance_ratio_bps`. Otherwise only the Risk Council's
    /// `release_with_consent` can.
    #[when_not_paused]
    pub fn release(e: &Env, caller: Address, record_id: u32, reason_hash: BytesN<32>) {
        Self::ensure_can_call(e, &caller, "release");
        extend_instance(e);
        let record = store::get_record(e, record_id);
        Self::ensure_open(e, &record);
        Self::ensure_releasable(e, &record);
        Self::release_record(e, record, reason_hash, false);
    }

    /// Lowers an `Active` USD record's face to `new_quantity` once part of
    /// its money has been collected or applied to the debt: a receivable paid
    /// down, cash cover applied. `new_quantity` is the face left, not the
    /// amount paid; it must be below the current face, so a resubmitted call
    /// cannot apply twice, and 0 closes the record as `Released`. No LTV
    /// check: this records money that left the security rather than freeing
    /// any, and `handover` already lets the agent replace a USD paper with a
    /// smaller one. Book it before the repayment the money funds, so the same
    /// money never counts both as collateral and as lower debt.
    #[when_not_paused]
    pub fn pay_down(
        e: &Env,
        caller: Address,
        record_id: u32,
        new_quantity: i128,
        evidence_hash: BytesN<32>,
    ) {
        Self::ensure_can_call(e, &caller, "pay_down");
        extend_instance(e);
        let mut record = store::get_record(e, record_id);
        Self::ensure_can_pay_down(e, &record, new_quantity);

        let previous_quantity = record.reference_quantity;
        record.reference_quantity = new_quantity;
        // Published before the write so that, at 0, it precedes the
        // `RecordReleased` that `release_record` emits.
        event::RecordPaidDown {
            loan_id: record.loan_id,
            record_id,
            previous_quantity,
            new_quantity,
            evidence_hash: evidence_hash.clone(),
        }
        .publish(e);
        if new_quantity == 0 {
            Self::release_record(e, record, evidence_hash, false);
        } else {
            store::set_record(e, &record);
            Self::update_margin_call(e, record.loan_id);
        }
    }

    /// The agent reports a breach of the security mandate on a loan that is
    /// not `Closed`. Records nothing but the event.
    #[when_not_paused]
    pub fn report_mandate_breach(
        e: &Env,
        caller: Address,
        loan_id: u32,
        evidence_hash: BytesN<32>,
    ) {
        Self::ensure_can_call(e, &caller, "report_mandate_breach");
        extend_instance(e);
        Self::ensure_loan_not_closed(e, loan_id);
        event::MandateBreach {
            loan_id,
            evidence_hash,
        }
        .publish(e);
    }

    /// `Active` -> `UnderEnforcement`, on a `Default` loan. A counting record
    /// takes its lot out of value for good: no other record of the lot may
    /// be perfected to count (`LotEnforcementStarted`).
    #[when_not_paused]
    pub fn start_enforcement(e: &Env, caller: Address, record_id: u32) {
        Self::ensure_can_call(e, &caller, "start_enforcement");
        extend_instance(e);
        let mut record = store::get_record(e, record_id);
        Self::ensure_status(e, &record, RecordStatus::Active);
        if Self::loan_status(e, record.loan_id) != interface::LoanStatus::Default {
            panic_with_error!(e, SecurityRegistryError::WrongLoanStatus);
        }

        record.status = RecordStatus::UnderEnforcement;
        store::set_record(e, &record);
        if record.protection.counts() {
            store::set_lot_enforcement_started(e, record.lot_id);
        }

        event::EnforcementStarted {
            loan_id: record.loan_id,
            record_id,
        }
        .publish(e);
        Self::update_margin_call(e, record.loan_id);
    }

    /// `UnderEnforcement` -> `Enforced`, adding `proceeds_hash` as a
    /// `Proceeds` doc. The proceeds are booked separately, by the minter's
    /// `repay` with `sale_id = record_id`.
    #[when_not_paused]
    pub fn mark_enforced(e: &Env, caller: Address, record_id: u32, proceeds_hash: BytesN<32>) {
        Self::ensure_can_call(e, &caller, "mark_enforced");
        extend_instance(e);
        let mut record = store::get_record(e, record_id);
        Self::ensure_status(e, &record, RecordStatus::UnderEnforcement);

        record.docs.push_back(Doc {
            kind: DocKind::Proceeds,
            sha256: proceeds_hash.clone(),
        });
        record.status = RecordStatus::Enforced;
        Self::close(e, &record);

        event::RecordEnforced {
            loan_id: record.loan_id,
            record_id,
            proceeds_hash,
        }
        .publish(e);
        Self::update_margin_call(e, record.loan_id);
    }

    // ################## INSPECTIONS (INSPECTION_OPERATOR) ##################
    //
    // Direct calls checked against the access-manager, so the contract sees
    // the operators: the one approving may not be the one who entered.

    /// Enters an inspector's certificate against a goods record that is
    /// `PendingPerfection` or `Active`, up to 64 per record. The inspector must
    /// be on the panel and `inspected_at` not in the future. It counts for
    /// nothing until a second operator approves it. Returns the `inspection_id`.
    #[when_not_paused]
    pub fn record_inspection(
        e: &Env,
        caller: Address,
        record_id: u32,
        inspection: NewInspection,
    ) -> u32 {
        Self::ensure_can_call(e, &caller, "record_inspection");
        extend_instance(e);
        let record = store::get_record(e, record_id);
        Self::ensure_can_inspect(e, &record, &inspection);

        let NewInspection {
            inspector,
            kind,
            inspected_at,
            region,
            site_hash,
            quantity,
            grade,
            certificate_hash,
            certificate_no,
        } = inspection;
        let inspection_id = store::next_inspection_id(e);
        store::add_record_inspection(e, record_id, inspection_id);
        store::set_inspection(
            e,
            &Inspection {
                inspection_id,
                record_id,
                lot_id: record.lot_id,
                inspector: inspector.clone(),
                kind: kind.clone(),
                inspected_at,
                region,
                site_hash,
                quantity,
                grade,
                certificate_hash,
                certificate_no,
                entered_by: caller,
                entered_at: e.ledger().timestamp(),
                approved_by: None,
                approved_at: 0,
                variance_reference_bps: 0,
                variance_previous_bps: 0,
                variance_grade_bps: 0,
            },
        );

        event::InspectionRecorded {
            loan_id: record.loan_id,
            record_id,
            inspection_id,
            lot_id: record.lot_id,
            inspector,
            kind,
        }
        .publish(e);
        Self::update_margin_call(e, record.loan_id);
        inspection_id
    }

    /// Approves an entered inspection. The caller may not be the operator who
    /// entered it. Computes the variances against the record it was entered
    /// for, and flags that record, while it is open, when one is out of
    /// tolerance; only `resolve_flag` clears a flag, and a later breach takes
    /// it over, failing any pending decision on the earlier one
    /// (`FlagChanged`). An inspection that measures quantity becomes the lot's
    /// latest unless an approved one has a newer `inspected_at`, so
    /// `variance_previous_bps` compares against the latest at approval. The
    /// lot's counted goods record can be flagged too, against its own
    /// references: by a count that becomes the lot's latest, and by any
    /// inspection of a record closed since entry. See `RecordFlagged`.
    #[when_not_paused]
    pub fn approve_inspection(e: &Env, caller: Address, inspection_id: u32) {
        Self::ensure_can_call(e, &caller, "approve_inspection");
        extend_instance(e);
        let mut inspection = store::get_inspection(e, inspection_id);
        if inspection.approved_by.is_some() {
            panic_with_error!(e, SecurityRegistryError::AlreadyApproved);
        }
        if inspection.entered_by == caller {
            panic_with_error!(e, SecurityRegistryError::SameOperator);
        }
        let mut record = store::get_record(e, inspection.record_id);
        let terms = Self::loan_terms(e, record.loan_id);
        let latest = store::latest_inspection(e, inspection.lot_id);
        let measures_quantity = inspection.kind.measures_quantity();

        (
            inspection.variance_reference_bps,
            inspection.variance_grade_bps,
        ) = reference_variances(&inspection, &record);
        if let Some(previous) = latest.as_ref().filter(|_| measures_quantity) {
            inspection.variance_previous_bps = variance_bps(inspection.quantity, previous.quantity);
        }
        let became_latest = measures_quantity
            && latest
                .as_ref()
                .is_none_or(|previous| inspection.inspected_at >= previous.inspected_at);
        if became_latest {
            store::set_latest_inspection(
                e,
                inspection.lot_id,
                &LatestInspection {
                    inspection_id,
                    inspected_at: inspection.inspected_at,
                    quantity: inspection.quantity,
                },
            );
        }
        inspection.approved_by = Some(caller.clone());
        inspection.approved_at = e.ledger().timestamp();
        store::set_inspection(e, &inspection);

        let out_of_tolerance = is_out_of_tolerance(
            &terms,
            inspection.variance_reference_bps,
            inspection.variance_previous_bps,
            inspection.variance_grade_bps,
        );

        event::InspectionApproved {
            loan_id: record.loan_id,
            record_id: record.record_id,
            inspection_id,
            approved_by: caller,
            variance_reference_bps: inspection.variance_reference_bps,
            variance_previous_bps: inspection.variance_previous_bps,
            variance_grade_bps: inspection.variance_grade_bps,
            out_of_tolerance,
        }
        .publish(e);
        // A record released or enforced since entry takes no flag, which
        // nothing would read: the lot's counted record stands in for it.
        let stands_in = !record.status.is_open();
        if out_of_tolerance && !stands_in {
            Self::flag(e, &mut record, inspection_id);
        }
        if became_latest || stands_in {
            Self::flag_counted_record(e, &record, &inspection, &terms, stands_in);
        }
        Self::update_margin_call(e, record.loan_id);
    }

    // ################## RISK COUNCIL ##################

    /// Releases an open record in any status, on the lenders' consent.
    #[only_owner]
    #[when_not_paused]
    pub fn release_with_consent(e: &Env, record_id: u32, consent_hash: BytesN<32>) {
        extend_instance(e);
        let record = store::get_record(e, record_id);
        Self::ensure_open(e, &record);
        Self::release_record(e, record, consent_hash, true);
    }

    /// Settles a flagged open record. `Accepted` makes what the flagging
    /// inspection measured the record's reference and clears the flag.
    /// `TopUpRequired` clears it and opens a margin call if LTV is above
    /// `advance_ratio_bps`, stale price or not. `Escalated` leaves it in place.
    ///
    /// `inspection_id` names the flagging inspection the decision was made
    /// on, which binds a scheduled call to it: if a later breach takes the
    /// flag over before the call executes, it fails with `FlagChanged`. Such
    /// a call can never succeed, because an inspection never regains a flag
    /// it has lost: cancel it, or let it expire.
    #[only_owner]
    #[when_not_paused]
    pub fn resolve_flag(
        e: &Env,
        record_id: u32,
        inspection_id: u32,
        outcome: FlagOutcome,
        reason_hash: BytesN<32>,
    ) {
        extend_instance(e);
        let mut record = store::get_record(e, record_id);
        Self::ensure_open(e, &record);
        if record.flagged_by == 0 {
            panic_with_error!(e, SecurityRegistryError::NotFlagged);
        }
        if record.flagged_by != inspection_id {
            panic_with_error!(e, SecurityRegistryError::FlagChanged);
        }

        match outcome {
            FlagOutcome::Accepted => {
                Self::accept_inspection(e, &mut record, inspection_id);
                record.flagged_by = 0;
                store::set_record(e, &record);
            }
            FlagOutcome::TopUpRequired => {
                record.flagged_by = 0;
                store::set_record(e, &record);
                Self::require_top_up(e, record.loan_id);
            }
            FlagOutcome::Escalated => {}
        }

        event::FlagResolved {
            loan_id: record.loan_id,
            record_id,
            inspection_id,
            outcome,
            reason_hash,
        }
        .publish(e);
        Self::update_margin_call(e, record.loan_id);
    }

    /// Sets the approved inspection companies. Applies to inspections entered
    /// from now on.
    #[only_owner]
    #[when_not_paused]
    pub fn set_inspectors(e: &Env, inspectors: Vec<Address>) {
        extend_instance(e);
        store::set_inspectors(e, &inspectors);
        event::InspectorsSet { inspectors }.publish(e);
    }

    // ################## TRUSTEE ##################

    /// Records the buyer's written consent to extend a loan that is not
    /// `Closed`. The extension itself is the Risk Council's `amend_economics`
    /// on the loan registry.
    #[only_owner]
    #[when_not_paused]
    pub fn record_extension_consent(
        e: &Env,
        loan_id: u32,
        new_maturity: u64,
        consent_hash: BytesN<32>,
    ) {
        extend_instance(e);
        Self::ensure_loan_not_closed(e, loan_id);
        store::add_extension_consent(e, loan_id, &consent_hash);

        event::ExtensionConsent {
            loan_id,
            new_maturity,
            consent_hash,
        }
        .publish(e);
        Self::update_margin_call(e, loan_id);
    }

    // ################## TERMS / VALUATION ##################

    /// Sets a loan's terms. `terms.margin_call_at` and
    /// `terms.default_breach_at` are ignored: the contract keeps its own, so
    /// an open margin call stays open (or cures, if the new advance ratio
    /// allows), and a default breach stays until LTV is at or below the new
    /// default ratio.
    #[only_owner]
    #[when_not_paused]
    pub fn set_terms(e: &Env, loan_id: u32, terms: Terms) {
        extend_instance(e);
        // The loan registry rejects a loan id it never drew.
        Self::loan_status(e, loan_id);
        if terms.margin_call_ratio_bps < terms.advance_ratio_bps
            || terms.default_ratio_bps < terms.margin_call_ratio_bps
        {
            panic_with_error!(e, SecurityRegistryError::InvalidRatio);
        }

        let current = store::terms(e, loan_id);
        let terms = Terms {
            margin_call_at: current.as_ref().map_or(0, |t| t.margin_call_at),
            default_breach_at: current.as_ref().map_or(0, |t| t.default_breach_at),
            ..terms
        };
        store::set_terms(e, loan_id, &terms);

        event::TermsSet { loan_id, terms }.publish(e);
        Self::update_margin_call(e, loan_id);
    }

    /// Sets a record's valuation mark at the current ledger time. A zero mark
    /// (worthless collateral) is allowed; a negative one is not. A USD
    /// record's mark is kept as data only: its value is its face amount.
    #[only_owner]
    #[when_not_paused]
    pub fn revalue(
        e: &Env,
        record_id: u32,
        value_per_unit: i128,
        benchmark: Symbol,
        report_hash: BytesN<32>,
    ) {
        extend_instance(e);
        if value_per_unit < 0 {
            panic_with_error!(e, SecurityRegistryError::InvalidValue);
        }

        let mut record = store::get_record(e, record_id);
        record.mark = vec![
            e,
            Mark {
                value_per_unit,
                at: e.ledger().timestamp(),
                benchmark: benchmark.clone(),
                report_hash: report_hash.clone(),
            },
        ];
        store::set_record(e, &record);

        event::Revalued {
            loan_id: record.loan_id,
            record_id,
            value_per_unit,
            benchmark,
            report_hash,
        }
        .publish(e);
        Self::update_margin_call(e, record.loan_id);
    }

    /// Opens a margin call ([`event::MarginCall`]) when LTV first goes above
    /// the terms' `margin_call_ratio_bps`, unless a counted goods record's
    /// price is stale ([`event::PriceStale`] instead). Cures it
    /// ([`event::MarginCallCured`]) once LTV is back at or below
    /// `advance_ratio_bps`. Likewise signals a default breach
    /// ([`event::DefaultBreach`]) when LTV first goes above
    /// `default_ratio_bps`, unless a price is stale
    /// ([`event::DefaultBreachPriceStale`] instead), and clears it
    /// ([`event::DefaultBreachCleared`]) once LTV is back at or below it. A
    /// loan without terms has nothing to check.
    /// Callable by anyone; every write with a loan runs this same check at
    /// its end.
    #[when_not_paused]
    pub fn check_coverage(e: &Env, loan_id: u32) {
        extend_instance(e);
        Self::update_margin_call(e, loan_id);
    }

    // ################## ADMIN ##################

    #[only_owner]
    pub fn set_loan_registry(e: &Env, new_loan_registry: Address) {
        extend_instance(e);
        store::set_loan_registry(e, &new_loan_registry);
        event::LoanRegistrySet {
            loan_registry: new_loan_registry,
        }
        .publish(e);
    }

    // ################## VIEWS ##################

    pub fn record(e: &Env, record_id: u32) -> Record {
        store::get_record(e, record_id)
    }

    /// The loan's open records: not `Released` or `Enforced`.
    pub fn records(e: &Env, loan_id: u32) -> Vec<Record> {
        let mut result = Vec::new(e);
        for record_id in store::open_records(e, loan_id).iter() {
            result.push_back(store::get_record(e, record_id));
        }
        result
    }

    pub fn active_records(e: &Env, loan_id: u32) -> Vec<Record> {
        let mut result = Vec::new(e);
        for record in Self::records(e, loan_id).iter() {
            if record.status == RecordStatus::Active {
                result.push_back(record);
            }
        }
        result
    }

    pub fn terms(e: &Env, loan_id: u32) -> Terms {
        Self::loan_terms(e, loan_id)
    }

    pub fn inspection(e: &Env, inspection_id: u32) -> Inspection {
        store::get_inspection(e, inspection_id)
    }

    /// The inspections entered against a record, oldest first.
    pub fn inspections(e: &Env, record_id: u32) -> Vec<Inspection> {
        let mut result = Vec::new(e);
        for inspection_id in store::record_inspections(e, record_id).iter() {
            result.push_back(store::get_inspection(e, inspection_id));
        }
        result
    }

    /// The approved inspection companies.
    pub fn inspectors(e: &Env) -> Vec<Address> {
        store::inspectors(e)
    }

    /// The buyer's extension consent hashes for a loan, oldest first.
    pub fn extension_consents(e: &Env, loan_id: u32) -> Vec<BytesN<32>> {
        store::extension_consents(e, loan_id)
    }

    /// Sum, over the counted records, of the counted quantity times the mark
    /// for a goods record (zero while it has no mark) and the face amount for
    /// any other.
    pub fn collateral_value(e: &Env, loan_id: u32) -> i128 {
        Self::valuation(e, loan_id, 0, 0).0
    }

    /// `collateral_value` over the facility's debt (the pool's outstanding plus
    /// accrued interest, grossed up to the whole facility), in bps. `u32::MAX`
    /// when the denominator is zero or the ratio overflows a `u32`.
    pub fn coverage(e: &Env, loan_id: u32) -> u32 {
        let denominator = Self::loan_debt(e, loan_id);
        if denominator == 0 {
            return u32::MAX;
        }
        Self::coverage_bps(denominator, Self::collateral_value(e, loan_id))
    }

    /// The loan's value, LTV and margin-call state with what stands behind
    /// them. Stale and flagged records count in `value` and are also shown
    /// apart. Panics without terms: a loan without them has no records.
    pub fn coverage_detail(e: &Env, loan_id: u32) -> CoverageDetail {
        let terms = Self::loan_terms(e, loan_id);
        let (mut value, mut stale_value, mut flagged_value) = (0, 0, 0);
        let mut price_stale = false;
        let mut records = Vec::new(e);
        for record in Self::counted_records(e, loan_id).iter() {
            let latest = Self::lot_latest(e, &record);
            let counted_quantity = Self::counted_quantity(&record, &latest);
            let (term, record_price_stale) =
                Self::record_term(e, &record, counted_quantity, terms.price_stale_after);
            let stale = Self::is_stale(e, &record, &terms, &latest);
            let flagged = record.flagged_by != 0;

            price_stale = price_stale || record_price_stale;
            value = Self::add_term(e, value, term);
            if stale {
                stale_value = Self::add_term(e, stale_value, term);
            }
            if flagged {
                flagged_value = Self::add_term(e, flagged_value, term);
            }
            let mark = first_mark(&record.mark);
            records.push_back(CountedRecord {
                record_id: record.record_id,
                counted_quantity,
                value_per_unit: mark.as_ref().map_or(0, |mark| mark.value_per_unit),
                mark_at: mark.as_ref().map_or(0, |mark| mark.at),
                stale,
                flagged,
            });
        }

        let value = value / UNIT;
        let debt = Self::loan_debt(e, loan_id);
        CoverageDetail {
            value,
            stale_value: stale_value / UNIT,
            flagged_value: flagged_value / UNIT,
            debt,
            coverage_bps: if debt == 0 {
                u32::MAX
            } else {
                Self::coverage_bps(debt, value)
            },
            ltv_bps: Self::ltv_bps(debt, value),
            margin_call_at: terms.margin_call_at,
            cure_by: if terms.margin_call_at == 0 {
                0
            } else {
                terms.margin_call_at.saturating_add(terms.cure_period)
            },
            price_stale,
            records,
        }
    }

    /// Seconds since the oldest mark among the counted goods records.
    /// `u64::MAX` if one of them has no mark yet; `0` if none count.
    pub fn mark_age(e: &Env, loan_id: u32) -> u64 {
        let mut oldest: Option<u64> = None;
        for record in Self::counted_records(e, loan_id).iter() {
            if !record.protection.is_goods() {
                continue;
            }
            match first_mark(&record.mark) {
                None => return u64::MAX,
                Some(mark) => {
                    oldest = Some(match oldest {
                        Some(o) if o <= mark.at => o,
                        _ => mark.at,
                    });
                }
            }
        }
        match oldest {
            None => 0,
            Some(at) => e.ledger().timestamp() - at,
        }
    }

    pub fn loan_registry(e: &Env) -> Address {
        store::loan_registry(e)
    }

    // ################## INTERNAL ##################

    /// The records that count toward value: `Active` and of a protection
    /// that counts. `perfect` and `handover` keep it to one per lot.
    fn counted_records(e: &Env, loan_id: u32) -> Vec<Record> {
        let mut counted = Vec::new(e);
        for record in Self::records(e, loan_id).iter() {
            if record.status == RecordStatus::Active && record.protection.counts() {
                counted.push_back(record);
            }
        }
        counted
    }

    /// The lot's counted record: at most one, as `perfect` and `handover`
    /// see to.
    fn counted_record_of_lot(e: &Env, loan_id: u32, lot_id: u32) -> Option<Record> {
        Self::counted_records(e, loan_id)
            .iter()
            .find(|record| record.lot_id == lot_id)
    }

    /// The latest inspection of a goods record's lot. Other records are never
    /// inspected and don't read it.
    fn lot_latest(e: &Env, record: &Record) -> Option<LatestInspection> {
        if record.protection.is_goods() {
            store::latest_inspection(e, record.lot_id)
        } else {
            None
        }
    }

    /// The smaller of what the paper says and what the latest check found.
    fn counted_quantity(record: &Record, latest: &Option<LatestInspection>) -> i128 {
        latest.as_ref().map_or(record.reference_quantity, |latest| {
            latest.quantity.min(record.reference_quantity)
        })
    }

    /// What a counted record adds to the value, before dividing by `UNIT`, and
    /// whether its price is stale: a goods record with no mark, or (when
    /// `price_stale_after` is not 0) a mark older than it. A goods record adds
    /// nothing while it has no mark.
    fn record_term(
        e: &Env,
        record: &Record,
        counted_quantity: i128,
        price_stale_after: u64,
    ) -> (i128, bool) {
        let (term, price_stale) = if record.protection.is_goods() {
            let Some(mark) = first_mark(&record.mark) else {
                return (0, true);
            };
            let age = e.ledger().timestamp().saturating_sub(mark.at);
            (
                counted_quantity.checked_mul(mark.value_per_unit),
                price_stale_after != 0 && age > price_stale_after,
            )
        } else {
            (counted_quantity.checked_mul(UNIT), false)
        };
        let term = term.unwrap_or_else(|| panic_with_error!(e, SecurityRegistryError::Overflow));
        (term, price_stale)
    }

    fn add_term(e: &Env, sum: i128, term: i128) -> i128 {
        sum.checked_add(term)
            .unwrap_or_else(|| panic_with_error!(e, SecurityRegistryError::Overflow))
    }

    /// The counted records' value, leaving out `exclude` (0 = none), and
    /// whether a counted goods record's price is stale.
    fn valuation(e: &Env, loan_id: u32, exclude: u32, price_stale_after: u64) -> (i128, bool) {
        let mut numerator: i128 = 0;
        let mut price_stale = false;
        for record in Self::counted_records(e, loan_id).iter() {
            if record.record_id == exclude {
                continue;
            }
            let latest = Self::lot_latest(e, &record);
            let counted_quantity = Self::counted_quantity(&record, &latest);
            let (term, record_price_stale) =
                Self::record_term(e, &record, counted_quantity, price_stale_after);
            price_stale = price_stale || record_price_stale;
            numerator = Self::add_term(e, numerator, term);
        }
        (numerator / UNIT, price_stale)
    }

    /// Whether an `Active` record has gone too long unchecked: no confirmation
    /// from the agent within `attestation_interval`, or for goods in storage no
    /// inspection (counting from `perfected_at` if none) within
    /// `inspection_interval`. An interval of 0 is off.
    fn is_stale(
        e: &Env,
        record: &Record,
        terms: &Terms,
        latest: &Option<LatestInspection>,
    ) -> bool {
        let now = e.ledger().timestamp();
        if terms.attestation_interval != 0
            && now.saturating_sub(record.attested_at) > terms.attestation_interval
        {
            return true;
        }
        let in_storage = matches!(
            record.protection,
            Protection::WarehousePledge | Protection::CollateralManagement
        );
        let checked_at = latest
            .as_ref()
            .map_or(record.perfected_at, |latest| latest.inspected_at);
        in_storage
            && terms.inspection_interval != 0
            && now.saturating_sub(checked_at) > terms.inspection_interval
    }

    /// `value / debt`, in bps. `u32::MAX` when `debt` is zero or the ratio
    /// overflows a `u32`.
    fn coverage_bps(debt: u128, value: i128) -> u32 {
        let value = if value < 0 { 0 } else { value as u128 };
        match value.checked_mul(BPS_ONE).and_then(|n| n.checked_div(debt)) {
            Some(bps) if bps <= u128::from(u32::MAX) => bps as u32,
            _ => u32::MAX,
        }
    }

    /// `debt / value`, in bps, rounded up. 0 without debt; `u32::MAX` when
    /// there is debt and no value, or the ratio overflows a `u32`.
    fn ltv_bps(debt: u128, value: i128) -> u32 {
        if debt == 0 {
            return 0;
        }
        if value <= 0 {
            return u32::MAX;
        }
        match debt.checked_mul(BPS_ONE) {
            Some(n) => u32::try_from(n.div_ceil(value as u128)).unwrap_or(u32::MAX),
            None => u32::MAX,
        }
    }

    /// Checks the loan's margin call and default breach against its LTV now,
    /// and stores its terms if either changed. A loan without terms has
    /// nothing to check.
    fn update_margin_call(e: &Env, loan_id: u32) {
        let Some(mut terms) = store::terms(e, loan_id) else {
            return;
        };
        let (value, price_stale) = Self::valuation(e, loan_id, 0, terms.price_stale_after);
        let ltv_bps = Self::ltv_bps(Self::loan_debt(e, loan_id), value);
        let before = (terms.margin_call_at, terms.default_breach_at);

        Self::open_or_cure_margin_call(e, loan_id, &mut terms, ltv_bps, price_stale);
        Self::signal_or_clear_default_breach(e, loan_id, &mut terms, ltv_bps, price_stale);

        if (terms.margin_call_at, terms.default_breach_at) != before {
            store::set_terms(e, loan_id, &terms);
        }
    }

    /// Opens a margin call when LTV first goes above `margin_call_ratio_bps`,
    /// unless a counted goods record's price is stale ([`event::PriceStale`]
    /// instead). Cures an open one once LTV is back at or below
    /// `advance_ratio_bps`. The caller stores `terms`.
    fn open_or_cure_margin_call(
        e: &Env,
        loan_id: u32,
        terms: &mut Terms,
        ltv_bps: u32,
        price_stale: bool,
    ) {
        if terms.margin_call_at == 0 {
            if ltv_bps <= terms.margin_call_ratio_bps {
                return;
            }
            if price_stale {
                event::PriceStale {
                    loan_id,
                    ltv_bps,
                    margin_call_ratio_bps: terms.margin_call_ratio_bps,
                }
                .publish(e);
                return;
            }
            Self::open_margin_call(e, loan_id, terms, ltv_bps);
        } else if ltv_bps <= terms.advance_ratio_bps {
            terms.margin_call_at = 0;
            event::MarginCallCured { loan_id, ltv_bps }.publish(e);
        }
    }

    /// Signals a default breach when LTV first goes above `default_ratio_bps`,
    /// unless a counted goods record's price is stale
    /// ([`event::DefaultBreachPriceStale`] instead). Clears it once LTV is
    /// back at or below `default_ratio_bps`, whatever the age of the prices.
    /// The caller stores `terms`.
    fn signal_or_clear_default_breach(
        e: &Env,
        loan_id: u32,
        terms: &mut Terms,
        ltv_bps: u32,
        price_stale: bool,
    ) {
        if terms.default_breach_at == 0 {
            if ltv_bps <= terms.default_ratio_bps {
                return;
            }
            if price_stale {
                event::DefaultBreachPriceStale {
                    loan_id,
                    ltv_bps,
                    default_ratio_bps: terms.default_ratio_bps,
                }
                .publish(e);
                return;
            }
            terms.default_breach_at = e.ledger().timestamp();
            event::DefaultBreach {
                loan_id,
                ltv_bps,
                default_ratio_bps: terms.default_ratio_bps,
            }
            .publish(e);
        } else if ltv_bps <= terms.default_ratio_bps {
            terms.default_breach_at = 0;
            event::DefaultBreachCleared { loan_id, ltv_bps }.publish(e);
        }
    }

    /// Opens a margin call on `terms`; the caller stores them.
    fn open_margin_call(e: &Env, loan_id: u32, terms: &mut Terms, ltv_bps: u32) {
        let now = e.ledger().timestamp();
        terms.margin_call_at = now;
        event::MarginCall {
            loan_id,
            ltv_bps,
            margin_call_ratio_bps: terms.margin_call_ratio_bps,
            cure_by: now.saturating_add(terms.cure_period),
        }
        .publish(e);
    }

    /// Opens a margin call on a loan above its advance ratio, whatever its
    /// margin-call ratio and the age of its prices.
    fn require_top_up(e: &Env, loan_id: u32) {
        let mut terms = Self::loan_terms(e, loan_id);
        let (value, _) = Self::valuation(e, loan_id, 0, 0);
        let ltv_bps = Self::ltv_bps(Self::loan_debt(e, loan_id), value);
        if terms.margin_call_at == 0 && ltv_bps > terms.advance_ratio_bps {
            Self::open_margin_call(e, loan_id, &mut terms, ltv_bps);
            store::set_terms(e, loan_id, &terms);
        }
    }

    /// Flags `record` with `inspection_id`, replacing any earlier flag.
    fn flag(e: &Env, record: &mut Record, inspection_id: u32) {
        record.flagged_by = inspection_id;
        store::set_record(e, record);
        event::RecordFlagged {
            loan_id: record.loan_id,
            record_id: record.record_id,
            inspection_id,
        }
        .publish(e);
    }

    /// Flags the lot's counted goods record, when it is not `inspected` and
    /// the inspection is out of tolerance of that record's own references: on
    /// quantity (against the reference or the previous count), and on grade
    /// too when the counted record `stands_in` for `inspected`, which closed
    /// since entry, as if the inspection had been approved before the papers
    /// changed. Goods records of one lot share a unit; any other counted record
    /// is valued at face, never reads an inspection, and is left alone.
    fn flag_counted_record(
        e: &Env,
        inspected: &Record,
        inspection: &Inspection,
        terms: &Terms,
        stands_in: bool,
    ) {
        let Some(mut counted) = Self::counted_record_of_lot(e, inspected.loan_id, inspected.lot_id)
            .filter(|counted| {
                counted.record_id != inspected.record_id && counted.protection.is_goods()
            })
        else {
            return;
        };
        let (reference_bps, grade_bps) = reference_variances(inspection, &counted);
        let grade_bps = if stands_in { grade_bps } else { 0 };
        if is_out_of_tolerance(
            terms,
            reference_bps,
            inspection.variance_previous_bps,
            grade_bps,
        ) {
            Self::flag(e, &mut counted, inspection.inspection_id);
        }
    }

    /// What the flagging inspection measured becomes the record's reference:
    /// its quantity unless it is an assay, its grade if it took one. A count of
    /// nothing can't be accepted: a reference stays above zero, so the record is
    /// released instead.
    fn accept_inspection(e: &Env, record: &mut Record, inspection_id: u32) {
        let inspection = store::get_inspection(e, inspection_id);
        if inspection.kind.measures_quantity() {
            if inspection.quantity <= 0 {
                panic_with_error!(e, SecurityRegistryError::InvalidQuantity);
            }
            record.reference_quantity = inspection.quantity;
        }
        if inspection.grade != 0 {
            record.reference_grade = inspection.grade;
        }
    }

    /// `PendingPerfection` -> `Active` with `evidence_hash` as a `Perfection`
    /// doc; counts as `agent`'s first confirmation.
    fn activate(e: &Env, record: &mut Record, agent: Address, evidence_hash: BytesN<32>) {
        let now = e.ledger().timestamp();
        record.docs.push_back(Doc {
            kind: DocKind::Perfection,
            sha256: evidence_hash,
        });
        record.status = RecordStatus::Active;
        record.perfected_at = now;
        record.attested_by = Some(agent);
        record.attested_at = now;
    }

    fn release_record(e: &Env, mut record: Record, reason_hash: BytesN<32>, by_consent: bool) {
        record.status = RecordStatus::Released;
        Self::close(e, &record);

        event::RecordReleased {
            loan_id: record.loan_id,
            record_id: record.record_id,
            reason_hash,
            by_consent,
        }
        .publish(e);
        Self::update_margin_call(e, record.loan_id);
    }

    /// Stores a record that just became `Released` or `Enforced`, takes it
    /// off its loan's open list and burns its NFT.
    fn close(e: &Env, record: &Record) {
        store::set_record(e, record);
        store::close_record(e, record.loan_id, record.record_id);
        let holder = Base::owner_of(e, record.record_id);
        Base::update(e, Some(&holder), None, record.record_id);
        emit_burn(e, &holder, record.record_id);
    }

    /// The checks on a new record's fields that need no storage.
    fn validate_new_record(e: &Env, record: &NewRecord) {
        let goods = record.protection.is_goods();
        if record.reference_quantity <= 0 {
            panic_with_error!(e, SecurityRegistryError::InvalidQuantity);
        }
        if goods == (record.unit == Unit::Usd) {
            panic_with_error!(e, SecurityRegistryError::InvalidUnit);
        }
        if !goods
            && (!record.region.is_empty() || record.site_hash != BytesN::from_array(e, &[0u8; 32]))
        {
            panic_with_error!(e, SecurityRegistryError::InvalidLocation);
        }
        if !goods && !record.commodity.is_empty() {
            panic_with_error!(e, SecurityRegistryError::InvalidCommodity);
        }
        if record.docs.len() > MAX_DOCS_PER_RECORD {
            panic_with_error!(e, SecurityRegistryError::TooManyDocs);
        }
    }

    /// The lot a new record joins: a new one for `lot_id` 0, else `lot_id`,
    /// which must be `loan_id`'s. The lot's first goods record sets its goods
    /// unit; later ones must match it.
    fn assign_lot(e: &Env, loan_id: u32, lot_id: u32, record: &NewRecord) -> u32 {
        let (lot_id, mut lot, mut changed) = if lot_id == 0 {
            let lot = Lot {
                loan_id,
                goods_unit: Vec::new(e),
            };
            (store::next_lot_id(e), lot, true)
        } else {
            let lot = store::get_lot(e, lot_id);
            if lot.loan_id != loan_id {
                panic_with_error!(e, SecurityRegistryError::WrongLot);
            }
            (lot_id, lot, false)
        };
        if record.protection.is_goods() {
            match lot.goods_unit.get(0) {
                Some(unit) if unit != record.unit => {
                    panic_with_error!(e, SecurityRegistryError::UnitMismatch)
                }
                Some(_) => {}
                None => {
                    lot.goods_unit.push_back(record.unit.clone());
                    changed = true;
                }
            }
        }
        if changed {
            store::set_lot(e, lot_id, &lot);
        }
        lot_id
    }

    /// A USD record starts marked at par; a goods record unmarked.
    fn initial_mark(e: &Env, unit: &Unit) -> Vec<Mark> {
        if *unit != Unit::Usd {
            return Vec::new(e);
        }
        vec![
            e,
            Mark {
                value_per_unit: PAR_VALUE,
                at: e.ledger().timestamp(),
                benchmark: Symbol::new(e, "PAR"),
                report_hash: BytesN::from_array(e, &[0u8; 32]),
            },
        ]
    }

    /// The checks on a new inspection: a goods record still open to inspection,
    /// an inspector on the panel, a date not in the future, and no negative
    /// quantity or grade.
    fn ensure_can_inspect(e: &Env, record: &Record, inspection: &NewInspection) {
        if !record.protection.is_goods() {
            panic_with_error!(e, SecurityRegistryError::NotGoodsRecord);
        }
        if !matches!(
            record.status,
            RecordStatus::PendingPerfection | RecordStatus::Active
        ) {
            panic_with_error!(e, SecurityRegistryError::WrongRecordStatus);
        }
        if !store::inspectors(e).contains(&inspection.inspector) {
            panic_with_error!(e, SecurityRegistryError::NotInspector);
        }
        if inspection.inspected_at > e.ledger().timestamp() {
            panic_with_error!(e, SecurityRegistryError::InvalidInspectionDate);
        }
        if inspection.quantity < 0 || inspection.grade < 0 {
            panic_with_error!(e, SecurityRegistryError::InvalidQuantity);
        }
    }

    /// A counting record may become `Active` only in a lot where no counting
    /// record ever went under enforcement (that record has left
    /// `counted_records`, so the second check alone would miss it) and no
    /// other counting record is `Active`.
    fn ensure_lot_can_count(e: &Env, record: &Record) {
        if !record.protection.counts() {
            return;
        }
        if store::is_lot_enforcement_started(e, record.lot_id) {
            panic_with_error!(e, SecurityRegistryError::LotEnforcementStarted);
        }
        if Self::counted_record_of_lot(e, record.loan_id, record.lot_id).is_some() {
            panic_with_error!(e, SecurityRegistryError::LotAlreadyCounted);
        }
    }

    fn ensure_can_hand_over(e: &Env, from: &Record, to: &Record) {
        if to.loan_id != from.loan_id || to.lot_id != from.lot_id {
            panic_with_error!(e, SecurityRegistryError::WrongLot);
        }
        Self::ensure_status(e, from, RecordStatus::Active);
        Self::ensure_status(e, to, RecordStatus::PendingPerfection);
        if !from.protection.counts() || !to.protection.counts() {
            panic_with_error!(e, SecurityRegistryError::NotCounting);
        }
        if from.flagged_by != 0 {
            panic_with_error!(e, SecurityRegistryError::Flagged);
        }
    }

    /// The agent may pay down an `Active`, counting USD record to a new face
    /// that is not negative and below the current one. The kind comes first:
    /// a goods or insurance record can never be paid down, whatever its
    /// status.
    fn ensure_can_pay_down(e: &Env, record: &Record, new_quantity: i128) {
        if record.protection.is_goods() {
            panic_with_error!(e, SecurityRegistryError::NotUsdRecord);
        }
        if !record.protection.counts() {
            panic_with_error!(e, SecurityRegistryError::NotCounting);
        }
        Self::ensure_status(e, record, RecordStatus::Active);
        if new_quantity < 0 || new_quantity >= record.reference_quantity {
            panic_with_error!(e, SecurityRegistryError::InvalidQuantity);
        }
    }

    /// The agent may release a `PendingPerfection` or `InsuranceLossPayee`
    /// record, any record once the loan's outstanding principal is 0, and
    /// any other while LTV without it stays at most `advance_ratio_bps`.
    fn ensure_releasable(e: &Env, record: &Record) {
        if record.status == RecordStatus::PendingPerfection
            || record.protection == Protection::InsuranceLossPayee
        {
            return;
        }
        let money = Self::loan_money(e, record.loan_id);
        if money.outstanding == 0 {
            return;
        }
        let terms = Self::loan_terms(e, record.loan_id);
        let (value, _) = Self::valuation(e, record.loan_id, record.record_id, 0);
        if Self::ltv_bps(Self::facility_debt(e, record.loan_id, &money), value)
            > terms.advance_ratio_bps
        {
            panic_with_error!(e, SecurityRegistryError::LtvTooHigh);
        }
    }

    fn ensure_loan_not_closed(e: &Env, loan_id: u32) {
        if Self::loan_status(e, loan_id) == interface::LoanStatus::Closed {
            panic_with_error!(e, SecurityRegistryError::LoanClosed);
        }
    }

    fn ensure_open(e: &Env, record: &Record) {
        if !record.status.is_open() {
            panic_with_error!(e, SecurityRegistryError::WrongRecordStatus);
        }
    }

    fn ensure_status(e: &Env, record: &Record, status: RecordStatus) {
        if record.status != status {
            panic_with_error!(e, SecurityRegistryError::WrongRecordStatus);
        }
    }

    fn loan_terms(e: &Env, loan_id: u32) -> Terms {
        store::terms(e, loan_id)
            .unwrap_or_else(|| panic_with_error!(e, SecurityRegistryError::NoTerms))
    }

    /// Authorizes `caller` to invoke `function` on this contract by deferring
    /// to the access-manager: `require_auth` plus the `can_call` check that
    /// `AccessManager::execute` performs (immediate execution only).
    fn ensure_can_call(e: &Env, caller: &Address, function: &str) {
        caller.require_auth();
        let manager = ownable::get_owner(e)
            .unwrap_or_else(|| panic_with_error!(e, SecurityRegistryError::NotConfigured));
        let can_call: interface::CanCall = e.invoke_contract(
            &manager,
            &Symbol::new(e, "can_call"),
            vec![
                e,
                caller.into_val(e),
                e.current_contract_address().into_val(e),
                Symbol::new(e, function).into_val(e),
            ],
        );
        if !can_call.immediate {
            panic_with_error!(e, SecurityRegistryError::Unauthorized);
        }
    }

    fn loan_status(e: &Env, loan_id: u32) -> interface::LoanStatus {
        let loan_registry = store::loan_registry(e);
        e.invoke_contract(
            &loan_registry,
            &Symbol::new(e, "status"),
            vec![e, loan_id.into_val(e)],
        )
    }

    /// The holder of the loan's NFT: the capital wallet it was drawn for.
    fn loan_holder(e: &Env, loan_id: u32) -> Address {
        e.invoke_contract(
            &store::loan_registry(e),
            &Symbol::new(e, "owner_of"),
            vec![e, loan_id.into_val(e)],
        )
    }

    fn loan_money(e: &Env, loan_id: u32) -> interface::LoanMoney {
        e.invoke_contract(
            &store::loan_registry(e),
            &Symbol::new(e, "loan_money"),
            vec![e, loan_id.into_val(e)],
        )
    }

    fn loan_economics(e: &Env, loan_id: u32) -> interface::ImmutableLoanData {
        e.invoke_contract(
            &store::loan_registry(e),
            &Symbol::new(e, "immutable_loan_data"),
            vec![e, loan_id.into_val(e)],
        )
    }

    /// The facility's debt, see [`Self::facility_debt`].
    fn loan_debt(e: &Env, loan_id: u32) -> u128 {
        Self::facility_debt(e, loan_id, &Self::loan_money(e, loan_id))
    }

    /// The pool's outstanding plus accrued interest, grossed up to the whole
    /// facility by `original_facility_size / original_senior_tranche`, rounded
    /// up. The loan registry tracks only the pool's share; the co-lenders
    /// (`original_equity_tranche`) lend pari passu at the same rate, so their
    /// share moves with it. `u128::MAX` if the product overflows.
    fn facility_debt(e: &Env, loan_id: u32, money: &interface::LoanMoney) -> u128 {
        let pool_debt = money.outstanding + money.accrued_interest;
        if pool_debt == 0 {
            return 0;
        }
        let economics = Self::loan_economics(e, loan_id);
        if economics.original_senior_tranche == 0 {
            return pool_debt;
        }
        match pool_debt.checked_mul(economics.original_facility_size) {
            Some(n) => n.div_ceil(economics.original_senior_tranche),
            None => u128::MAX,
        }
    }
}

// ################## SOULBOUND TOKEN ##################

// Read/query methods keep their `Base` defaults; `name`, `symbol` and
// `token_uri` are overridden to need no stored metadata, and every
// transfer/approval path is blocked.
#[contractimpl(contracttrait)]
impl NonFungibleToken for SecurityRegistry {
    type ContractType = Base;

    fn name(e: &Env) -> String {
        String::from_str(e, NAME)
    }

    fn symbol(e: &Env) -> String {
        String::from_str(e, SYMBOL)
    }

    /// Empty: the `record` view is the token's data.
    fn token_uri(e: &Env, token_id: u32) -> String {
        // Panics for a token that does not exist.
        Base::owner_of(e, token_id);
        String::from_str(e, "")
    }

    fn transfer(e: &Env, _from: Address, _to: Address, _token_id: u32) {
        panic_with_error!(e, SecurityRegistryError::NonTransferable);
    }

    fn transfer_from(e: &Env, _spender: Address, _from: Address, _to: Address, _token_id: u32) {
        panic_with_error!(e, SecurityRegistryError::NonTransferable);
    }

    fn approve(
        e: &Env,
        _approver: Address,
        _approved: Address,
        _token_id: u32,
        _live_until_ledger: u32,
    ) {
        panic_with_error!(e, SecurityRegistryError::NonTransferable);
    }

    fn approve_for_all(e: &Env, _owner: Address, _operator: Address, _live_until_ledger: u32) {
        panic_with_error!(e, SecurityRegistryError::NonTransferable);
    }
}

// ################## ADMIN TRAITS ##################

#[contractimpl(contracttrait)]
impl Ownable for SecurityRegistry {}

#[contractimpl(contracttrait)]
impl Pausable for SecurityRegistry {
    #[only_owner]
    fn pause(e: &Env, _caller: Address) {
        extend_instance(e);
        pausable::pause(e);
    }

    #[only_owner]
    fn unpause(e: &Env, _caller: Address) {
        extend_instance(e);
        pausable::unpause(e);
    }
}

#[contractimpl]
impl Upgradeable for SecurityRegistry {
    #[only_owner]
    fn upgrade(e: &Env, new_wasm_hash: BytesN<32>, _operator: Address) {
        extend_instance(e);
        upgradeable::upgrade(e, &new_wasm_hash);
    }
}
