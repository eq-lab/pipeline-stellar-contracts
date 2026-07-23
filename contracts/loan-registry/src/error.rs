use soroban_sdk::contracterror;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum LoanRegistryError {
    /// `loan_id` has never been drawn.
    NonExistentLoanId = 1,
    /// The loan is already `Closed`.
    AlreadyClosed = 2,
    /// The loan's current status does not permit the requested transition.
    WrongCurrentStatus = 3,
    /// Loan tokens are soulbound and cannot be transferred or approved.
    NonTransferable = 4,
    /// A repayment's allocations sum to more than the off-taker received.
    WrongRepaymentData = 5,
    /// The initial collateral coverage ratio is below `ONE` (100%).
    LowCcr = 6,
    /// The yield for this `(loan_id, repayment_id)` was already minted.
    AlreadyMinted = 7,
    /// `repayment_id` does not exist for the loan.
    NonExistentRepayment = 8,
    /// A repayment's senior interest exceeds the accrued maximum.
    InterestExceedsMax = 9,
    /// Cumulative senior principal repaid would exceed the original tranche.
    PrincipalExceedsTranche = 10,
    /// Senior + equity tranches do not sum to the facility size.
    InvalidTranches = 11,
    /// The maturity date is not strictly after the origination date.
    InvalidMaturityDate = 12,
    /// The origination date is greater than current ledger timestamp.
    InvalidOriginationDate = 13,
    /// The off-taker price is below the facility size.
    InvalidOfftakerPrice = 14,
    /// A rollover was attempted before the loan matured.
    NotMatured = 15,
    /// `consume_yield` was called before a yield minter was configured.
    YieldMinterNotConfigured = 16,
    /// Cumulative off-taker amount received would exceed the original price.
    OfftakerExceedsPrice = 17,
}
