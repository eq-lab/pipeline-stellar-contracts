use soroban_sdk::{contracttype, Address, BytesN, String, Symbol, Vec};

/// The kind of security a record is. The first three are goods records, the
/// only ones inspected; the rest are denominated in USD.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Protection {
    EndorsedBl,
    WarehousePledge,
    CollateralManagement,
    AssignedReceivable,
    LcProceeds,
    /// Cash in the collection account, also a cash margin-call top-up.
    CashCover,
    /// Prepayment to the supplier, confirmed by the supplier.
    Prepayment,
    /// The security agent as loss payee on the cargo insurance. Never counts.
    InsuranceLossPayee,
}

impl Protection {
    pub fn is_goods(&self) -> bool {
        matches!(
            self,
            Protection::EndorsedBl | Protection::WarehousePledge | Protection::CollateralManagement
        )
    }

    /// Whether an `Active` record of this kind counts toward value.
    pub fn counts(&self) -> bool {
        *self != Protection::InsuranceLossPayee
    }
}

/// The unit a record's quantities are in: `Usd` iff it is not a goods record.
/// The goods records of one lot share one unit.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unit {
    Dmt,
    Mt,
    Bbl,
    Usd,
}

/// Who holds the documents.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControlKind {
    Agent,
    CollateralManager,
    StockMonitor,
    Bank,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Control {
    pub kind: ControlKind,
    pub reference: String,
}

/// How the security is made legally effective.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Perfection {
    Endorsement,
    Registration,
    NoticeAndAcknowledgment,
}

/// Supporting-document category.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocKind {
    Ebl,
    WarehouseReceipt,
    Assay,
    Insurance,
    SupplyContract,
    OfftakeContract,
    NoticeOfAssignment,
    LC,
    Inspection,
    LegalOpinion,
    /// The evidence `perfect` or `handover` was given.
    Perfection,
    /// The enforcement proceeds `mark_enforced` was given.
    Proceeds,
    Other,
}

/// A supporting document reference; no removal. `register` and `add_doc`
/// fill up to 16 per record; `perfect`, `handover` and `mark_enforced` add
/// theirs on top.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Doc {
    pub kind: DocKind,
    pub sha256: BytesN<32>,
}

/// A valuation mark. `at` is the ledger time it was set; a USD record is
/// marked at par (`10_000_000`, matching the quantities' 7dp scale)
/// automatically by `register`. Only a goods record's mark enters value.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mark {
    pub value_per_unit: i128,
    pub at: u64,
    pub benchmark: Symbol,
    pub report_hash: BytesN<32>,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecordStatus {
    PendingPerfection,
    Active,
    Released,
    UnderEnforcement,
    Enforced,
}

impl RecordStatus {
    /// `Released` and `Enforced` are final: the record leaves its loan's
    /// open list.
    pub fn is_open(&self) -> bool {
        !matches!(self, RecordStatus::Released | RecordStatus::Enforced)
    }
}

/// One piece of security the lenders hold, keyed by `record_id`. Never
/// deleted; it ends as `Released` or `Enforced`, which burns its NFT (same
/// id).
///
/// `mark` is modeled as a 0-or-1-element `Vec` rather than `Option<Mark>`:
/// this SDK version's `#[contracttype]` derive cannot generate a spec for an
/// `Option<T>` *field* of a custom struct `T` (a bare `Option<T>` function
/// parameter/return is fine, as used elsewhere in this contract).
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub record_id: u32,
    pub loan_id: u32,
    /// The batch of goods, or the money that stands for it, the record is
    /// about; later records of the same batch carry the same lot.
    pub lot_id: u32,
    pub protection: Protection,
    /// Empty for a USD record.
    pub commodity: String,
    pub unit: Unit,
    /// Quantity on the document, or the face amount in USD, which `pay_down`
    /// lowers as the money is used. 7dp, > 0 while the record is open; a
    /// record paid down to 0 is `Released`.
    pub reference_quantity: i128,
    /// Grade in the contract specification, 7dp. 0 = grade not tracked.
    pub reference_grade: i128,
    /// Public. Empty for a USD record.
    pub region: String,
    /// Salted sha256 of the vessel IMO or the warehouse. Zero for a USD
    /// record.
    pub site_hash: BytesN<32>,
    pub control: Control,
    pub perfection: Perfection,
    /// Salted sha256 of the release condition text.
    pub release_condition: BytesN<32>,
    pub docs: Vec<Doc>,
    pub status: RecordStatus,
    pub perfected_at: u64,
    /// The agent's last confirmation, set by `perfect`, `handover` and
    /// `attest`.
    pub attested_by: Option<Address>,
    pub attested_at: u64,
    /// The inspection that flagged the record; 0 = not flagged.
    pub flagged_by: u32,
    pub mark: Vec<Mark>,
}

/// Caller-supplied fields for a new record; `register` sets the rest.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewRecord {
    pub protection: Protection,
    pub commodity: String,
    pub unit: Unit,
    pub reference_quantity: i128,
    pub reference_grade: i128,
    pub region: String,
    pub site_hash: BytesN<32>,
    pub control: Control,
    pub perfection: Perfection,
    pub release_condition: BytesN<32>,
    pub docs: Vec<Doc>,
}

/// A batch of goods, or the money that stands for it, keyed by `lot_id`. At
/// most one of its records counts at a time, and none once a counting one
/// has gone under enforcement. Internal: there is no lot view.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lot {
    pub loan_id: u32,
    /// The unit its goods records share; empty until the first registers.
    pub goods_unit: Vec<Unit>,
}

/// How the buyer pays. Data only.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaymentTerm {
    Lc,
    Dp,
    Da,
    OpenAccount,
}

/// A loan's security terms, keyed by `loan_id`. Set by the Risk Council;
/// `margin_call_at` and `default_breach_at` are the contract's own.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Terms {
    /// LTV a margin call must restore, in bps.
    pub advance_ratio_bps: u32,
    /// LTV that opens a margin call, in bps; ≥ `advance_ratio_bps`.
    pub margin_call_ratio_bps: u32,
    /// LTV that signals a default breach, in bps; ≥ `margin_call_ratio_bps`.
    /// A signal for the Risk Council only: nothing else changes.
    pub default_ratio_bps: u32,
    /// Seconds to restore the advance ratio after a margin call.
    pub cure_period: u64,
    /// Seconds a counted goods record's mark may age before its price is
    /// stale; a stale price opens no margin call. 0 = no age limit (a goods
    /// record without a mark is stale regardless).
    pub price_stale_after: u64,
    pub payment_term: PaymentTerm,
    /// Seconds of grace after maturity before default. Data only.
    pub grace_period: u64,
    /// Rate after default, on the loan registry's scale (`ONE` = 1e6). Data
    /// only.
    pub default_rate: u32,
    /// The originator's servicing fee, a yearly rate on the loan registry's
    /// scale (`ONE` = 1e6). The loan is drawn at the contract rate less this.
    /// Data only.
    pub originator_fee_rate: u32,
    /// Seconds an `Active` record may go without the agent's confirmation
    /// before it is stale. 0 = off.
    pub attestation_interval: u64,
    /// Seconds a warehouse or collateral-manager lot may go uncounted before
    /// its records are stale. 0 = off.
    pub inspection_interval: u64,
    /// A quantity variance above this flags the record, in bps.
    pub tolerance_bps: u32,
    /// A grade variance above this flags the record, in bps.
    pub grade_tolerance_bps: u32,
    /// When the open margin call opened; 0 = none.
    pub margin_call_at: u64,
    /// When LTV went above `default_ratio_bps`; 0 = not above it.
    pub default_breach_at: u64,
}

/// What an inspection checks. Only `SamplingAssay` leaves quantity out: it
/// measures grade and never becomes a lot's latest inspection.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InspectionKind {
    LoadingTally,
    DraftSurvey,
    SamplingAssay,
    DischargeSurvey,
    StockCount,
}

impl InspectionKind {
    pub fn measures_quantity(&self) -> bool {
        *self != InspectionKind::SamplingAssay
    }
}

/// An inspector's certificate, keyed by `inspection_id`, entered against a goods
/// record. Append-only: approval fills `approved_by`, `approved_at` and the
/// variances, and nothing changes after that.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inspection {
    pub inspection_id: u32,
    pub record_id: u32,
    pub lot_id: u32,
    pub inspector: Address,
    pub kind: InspectionKind,
    /// The inspection date, not the entry time.
    pub inspected_at: u64,
    /// Public. Where the inspection took place.
    pub region: String,
    /// Salted sha256 of the vessel IMO or the warehouse.
    pub site_hash: BytesN<32>,
    /// Quantity found, in the record's unit, 7dp. Ignored for `SamplingAssay`.
    pub quantity: i128,
    /// Grade found, 7dp. 0 = not measured.
    pub grade: i128,
    /// Salted sha256 of the certificate as received.
    pub certificate_hash: BytesN<32>,
    /// The inspector's own certificate number.
    pub certificate_no: String,
    pub entered_by: Address,
    pub entered_at: u64,
    pub approved_by: Option<Address>,
    pub approved_at: u64,
    /// Against the record's `reference_quantity`, in bps.
    pub variance_reference_bps: i32,
    /// Against the lot's latest inspection at approval, in bps; 0 if none,
    /// `i32::MAX` when that one counted nothing and this one finds goods.
    pub variance_previous_bps: i32,
    /// Against the record's `reference_grade`, in bps; 0 when either grade is 0.
    pub variance_grade_bps: i32,
}

/// Caller-supplied fields for a new inspection; `record_inspection` sets the
/// rest.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewInspection {
    pub inspector: Address,
    pub kind: InspectionKind,
    pub inspected_at: u64,
    pub region: String,
    pub site_hash: BytesN<32>,
    pub quantity: i128,
    pub grade: i128,
    pub certificate_hash: BytesN<32>,
    pub certificate_no: String,
}

/// What coverage and staleness need from a lot's latest inspection, so they
/// never loop over inspections.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LatestInspection {
    pub inspection_id: u32,
    pub inspected_at: u64,
    pub quantity: i128,
}

/// How the Risk Council settles a flag.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FlagOutcome {
    /// The variance is explained: the flagging inspection's measured quantity
    /// and grade become the record's reference. Clears the flag.
    Accepted,
    /// The shortfall needs covering: opens a margin call if LTV is above
    /// `advance_ratio_bps`. Clears the flag.
    TopUpRequired,
    /// Suspected fraud or missing goods. The flag stays.
    Escalated,
}

/// One counted record in [`CoverageDetail`].
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CountedRecord {
    pub record_id: u32,
    pub counted_quantity: i128,
    /// The record's mark; 0 while it has none. A USD record's is data only.
    pub value_per_unit: i128,
    /// When the record was marked; 0 while it has no mark.
    pub mark_at: u64,
    pub stale: bool,
    pub flagged: bool,
}

/// A loan's coverage with what stands behind it. Stale and flagged records
/// count in `value` and are also shown apart.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoverageDetail {
    pub value: i128,
    pub stale_value: i128,
    pub flagged_value: i128,
    /// The whole facility's debt, co-lenders' share included: the pool's
    /// outstanding plus accrued interest times facility size over senior
    /// tranche.
    pub debt: u128,
    pub coverage_bps: u32,
    pub ltv_bps: u32,
    pub margin_call_at: u64,
    /// `margin_call_at + cure_period`; 0 with no open margin call.
    pub cure_by: u64,
    pub price_stale: bool,
    pub records: Vec<CountedRecord>,
}
