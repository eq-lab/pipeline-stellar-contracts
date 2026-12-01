use soroban_sdk::contracterror;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum SecurityRegistryError {
    /// No record carries this `record_id`.
    NonExistentRecord = 1,
    /// No lot carries this `lot_id`.
    NonExistentLot = 2,
    /// A loan already carries 32 open records.
    TooManyRecords = 3,
    /// A quantity is out of range: a new record's reference and an accepted
    /// count must be above zero, an inspection's quantity and grade not
    /// negative, and `pay_down`'s new face not negative and below the
    /// current one.
    InvalidQuantity = 4,
    /// A goods record's unit must not be `Usd`; any other record's must.
    InvalidUnit = 5,
    /// A goods record's unit doesn't match its lot's other goods records.
    UnitMismatch = 6,
    /// A USD record cannot carry a region or a site hash.
    InvalidLocation = 7,
    /// A USD record cannot carry a commodity.
    InvalidCommodity = 8,
    /// The call was attempted against a `Closed` loan.
    LoanClosed = 9,
    /// The loan's current status does not permit this call.
    WrongLoanStatus = 10,
    /// The lot belongs to another loan, or the records to other lots.
    WrongLot = 11,
    /// The record's current status does not permit this call.
    WrongRecordStatus = 12,
    /// A record already carries 16 documents.
    TooManyDocs = 13,
    /// The loan has no terms yet.
    NoTerms = 14,
    /// `margin_call_ratio_bps` is below `advance_ratio_bps`, or
    /// `default_ratio_bps` below `margin_call_ratio_bps`.
    InvalidRatio = 15,
    /// The lot already has an `Active` counting record: hand it over instead.
    LotAlreadyCounted = 16,
    /// The call applies to counting records only: `handover`, `pay_down`.
    NotCounting = 17,
    /// A flagged record cannot be handed over.
    Flagged = 18,
    /// The release would leave LTV above `advance_ratio_bps`.
    LtvTooHigh = 19,
    /// `loan_registry` has not been set yet.
    NotConfigured = 20,
    /// A checked arithmetic operation overflowed.
    Overflow = 21,
    /// A mark's `value_per_unit` must not be negative.
    InvalidValue = 22,
    /// The caller may not call this function immediately through the
    /// access-manager.
    Unauthorized = 23,
    /// Record NFTs are soulbound: no transfers or approvals.
    NonTransferable = 24,
    /// No inspection carries this `inspection_id`.
    NonExistentInspection = 25,
    /// Only goods records are inspected.
    NotGoodsRecord = 26,
    /// The inspector is not on the approved panel.
    NotInspector = 27,
    /// An inspection date must not be in the future.
    InvalidInspectionDate = 28,
    /// A record already carries 64 inspections.
    TooManyInspections = 29,
    /// The inspection has already been approved.
    AlreadyApproved = 30,
    /// The operator who entered an inspection may not approve it.
    SameOperator = 31,
    /// The record has no flag to resolve.
    NotFlagged = 32,
    /// `inspection_id` is not the inspection that flags the record: a later
    /// breach has taken the flag over (decide again on that one), or it never
    /// flagged it.
    FlagChanged = 33,
    /// Enforcement has started on a counting record of the lot: its goods are
    /// being sold, or have been, so no other record of the lot may count.
    LotEnforcementStarted = 34,
    /// Only a USD record's face can be paid down: a goods record's quantity
    /// changes only through an accepted inspection or a `handover`.
    NotUsdRecord = 35,
}
