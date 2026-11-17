use soroban_sdk::contracterror;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum MinterError {
    /// The new value equals the current one.
    SameValue = 2,
    /// An amount did not fit the target integer type.
    AmountOverflow = 3,
    /// The caller is not authorized by the access-manager to call this method.
    Unauthorized = 4,
    /// The storage value is not initialized.
    NotInitialized = 5,
    /// Amount must be greater than zero (and non-negative where signed).
    InvalidAmount = 6,
    /// This reference hash (a `ref_hash`, or `record_correction`'s
    /// `reason_hash`) was already used.
    RefHashSeen = 7,
    /// The operation would take `bank_cash` below zero.
    InsufficientBankCash = 8,
    NonExistentWireIn = 9,
    NonExistentWireOut = 10,
    NonExistentRamp = 11,
    NonExistentCashEntry = 12,
    NonExistentRepayment = 13,
    /// The wire is not in the state this call requires.
    WrongWireStatus = 14,
    /// `PLUSD.authorized(receiver)` is false.
    ReceiverNotAuthorized = 15,
    /// The LP's PLUSD is frozen.
    LpFrozen = 16,
    /// `settle_wire_out` amount differs from the request.
    AmountMismatch = 17,
    /// Custody USDC is below the ramp amount.
    InsufficientCustody = 18,
    /// `received` exceeds the ramp amount.
    ReceivedExceedsAmount = 19,
    /// The ramp is already closed.
    RampClosed = 20,
    /// A custodian has no USDC trustline.
    NoTrustline = 21,
    /// The mint exceeds `tx_limit`.
    ExceedsTxLimit = 22,
    /// The mint would exceed `window_limit`.
    ExceedsWindowLimit = 23,
    WrongValue = 24,
    /// The entry / repayment was already reversed.
    AlreadyReversed = 25,
    /// The referenced cash entry is not the expected kind / loan / amount.
    WrongEntry = 26,
    /// The vault reported pulling more than requested.
    PulledMoreThanRequested = 27,
    /// The call was given the zero reference hash (a `ref_hash`, or
    /// `record_correction`'s `reason_hash`): every booking must name the
    /// record it comes from, so the replay check can refuse a second run.
    MissingRef = 28,
    /// More yield taken back from an epoch than was booked in it (or the
    /// epoch is still to come).
    ExceedsBookedYield = 29,
    /// The repayment has no pending fee: it had none, or it was staked or
    /// reversed.
    NoPendingFee = 30,
    /// The fee's `FEE_DELAY` hasn't passed yet.
    FeeLocked = 31,
    /// The repayment's fees are past `FEE_DELAY` (stakeable, or staked for
    /// the treasury): it can no longer be reversed.
    ReversalWindowClosed = 32,
    /// The pocket reported covering more of a loss than requested.
    CoveredMoreThanRequested = 33,
}
