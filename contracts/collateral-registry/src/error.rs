use soroban_sdk::contracterror;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum CollateralRegistryError {
    /// `(loan_id, lot_id)` has never been pledged.
    NonExistentLot = 1,
    /// A loan already carries 32 lots.
    TooManyLots = 2,
    /// A quantity must be greater than zero (not negative, for
    /// `adjust_quantity`).
    InvalidQuantity = 3,
    /// `haircut_bps` exceeds 10,000 (100%).
    InvalidHaircut = 4,
    /// A receivable's unit must be `Usd`; a cargo lot's must not be.
    InvalidUnit = 5,
    /// A cargo lot's unit doesn't match the loan's other cargo lots.
    CargoUnitMismatch = 6,
    /// A receivable lot cannot carry a location.
    InvalidLocation = 7,
    /// `pledge` was attempted against a `Closed` loan.
    LoanClosed = 8,
    /// The loan's current status does not permit this call.
    WrongLoanStatus = 9,
    /// `stage` does not belong to the lot's kind, or is terminal (only
    /// reachable via `release` / `liquidate`).
    InvalidStage = 10,
    /// `control.kind` does not fit the lot's kind.
    InvalidControl = 11,
    /// A lot already carries 16 documents.
    TooManyDocs = 12,
    /// `qty` exceeds the lot's remaining quantity.
    InsufficientQuantity = 13,
    /// `loan_registry` has not been set yet.
    NotConfigured = 14,
    /// A checked arithmetic operation overflowed.
    Overflow = 15,
    /// A mark's `value_per_unit` must not be negative.
    InvalidValue = 16,
}
