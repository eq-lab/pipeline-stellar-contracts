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
    /// A repayment's allocations do not sum exactly to what the off-taker
    /// received.
    WrongRepaymentData = 5,
    /// `repayment_id` does not exist for the loan.
    NonExistentRepayment = 6,
    /// A repayment's senior interest exceeds the accrued maximum.
    InterestExceedsMax = 7,
    /// Senior + equity tranches do not sum to the facility size.
    InvalidTranches = 8,
    /// The maturity date is not strictly after the origination date.
    InvalidMaturityDate = 9,
    /// The off-taker price is below the facility size.
    InvalidOfftakerPrice = 10,
    /// A rollover was attempted before the loan matured.
    NotMatured = 11,
    /// Cumulative off-taker amount received would exceed the original price.
    OfftakerExceedsPrice = 12,
    /// Cumulative net disbursed would exceed the original senior tranche.
    DisbursementExceedsTranche = 13,
    /// `undisburse` named a disbursement the loan does not have.
    NoDisbursements = 14,
    /// `undisburse` amount exceeds the disbursement's remaining balance.
    AmountExceedsRemaining = 15,
    /// Amount exceeds the loan's current outstanding balance.
    AmountExceedsOutstanding = 16,
    /// Cumulative repaid + written-down would exceed cumulative disbursed.
    RepaidExceedsDisbursed = 17,
    /// Fees exceed `max_fee_bps` of this repayment's interest + fees.
    FeesExceedCap = 18,
    /// Fees or equity distribution must be zero while the loan is `Default`.
    NonZeroOnDefault = 19,
    /// This repayment was already reversed via `unrecord_payment`.
    RepaymentAlreadyReversed = 20,
    /// The loan's PLUSD was carved out to its pocket; no new disbursements.
    CarvedOut = 21,
    /// The loan's outstanding balance must be zero for this call.
    OutstandingNotZero = 22,
    /// Unpaid interest at closure exceeds `max_residual`.
    ResidualExceedsMax = 23,
    /// This `ClosureReason` is not valid for the method called.
    InvalidClosureReason = 24,
    /// Amount must be greater than zero.
    InvalidAmount = 25,
    /// A required instance config value (minter / capital_wallet /
    /// staked_plusd / pocket) has not been set yet.
    NotConfigured = 26,
    /// A counterpart returned more than it was asked to move or burn.
    CounterpartOverreported = 27,
}
