use soroban_sdk::{contracttype, BytesN, String};

/// Lifecycle state of a loan. The discriminant order is significant: several
/// transitions are gated on the relative ordering (see [`LoanStatus::rank`]).
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoanStatus {
    Approved,
    Performing,
    WatchList,
    Default,
    Closed,
}

impl LoanStatus {
    pub fn rank(&self) -> u32 {
        match self {
            LoanStatus::Approved => 0,
            LoanStatus::Performing => 1,
            LoanStatus::WatchList => 2,
            LoanStatus::Default => 3,
            LoanStatus::Closed => 4,
        }
    }
}

/// Why a loan was closed.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClosureReason {
    None,
    ScheduledMaturity,
    EarlyRepayment,
    Cancelled,
    Default,
    OtherWriteDown,
}

/// Loan economics fixed at origination.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImmutableLoanData {
    /// sha256 of the borrower's data-room id.
    pub borrower_ref: BytesN<32>,
    pub original_facility_size: u128,
    pub original_senior_tranche: u128,
    pub original_equity_tranche: u128,
    pub original_offtaker_price: u128,
    pub senior_interest_rate: u32,
    pub origination_date: u64,
    pub original_maturity_date: u64,
}

/// A segment of constant interest terms. A new epoch is appended whenever
/// `outstanding` changes (disburse / undisburse / record_payment /
/// unrecord_payment / write_down) or the rate/maturity changes (rollover /
/// amendment), capturing the interest accrued under the previous terms.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EconomicsEpoch {
    pub accrued_interest: u128,
    pub effective_from: u64,
    pub maturity_date: u64,
    pub senior_interest_rate: u32,
}

/// Loan state that evolves over the loan's life.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MutableLoanData {
    pub next_economics_epochs_id: u32,
    pub next_repayment_id: u32,
    pub status: LoanStatus,
    pub current_maturity_timestamp: u64,
    /// The rate in effect now. Mirrors the latest epoch's rate once one is
    /// open; while `Approved` (no epoch yet) it holds the rate epoch 0 will
    /// open with, kept current by `amend_economics`.
    pub current_rate: u32,
    pub closure_reason: ClosureReason,
    pub metadata_uri: String,
    /// Cumulative amount disbursed, net of `undisburse`.
    pub disbursed: u128,
    /// Cumulative principal repaid via `record_payment`, net of
    /// `unrecord_payment`.
    pub repaid: u128,
    pub written_down: u128,
    /// Set by the first `set_default`, which opens the loan's pocket and
    /// moves the vault's PLUSD for the loan into it (none if no shares
    /// existed); never cleared. Repayments then go to the pocket, after
    /// `cure` too, unless it has no holders: then they go to the vault like
    /// a live loan's, and a re-default carves the loan out again.
    pub carved_out: bool,
    /// Risk-council adjustment (waivers are negative) layered onto the
    /// epoch-derived accrued interest; see [`crate::LoanRegistry::adjust_interest`].
    pub interest_adjustment: i128,
}

impl MutableLoanData {
    /// The open epoch's id. Only once one is open
    /// (`next_economics_epochs_id > 0`).
    pub fn open_epoch_id(&self) -> u32 {
        self.next_economics_epochs_id - 1
    }
}

/// Running repayment totals for a loan, net of `unrecord_payment`. Principal
/// is not repeated here: it is [`MutableLoanData::repaid`].
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepaymentTotals {
    pub offtaker_received: u128,
    pub senior_interest: u128,
    pub equity_distributed: u128,
    pub mgmt_fee: u128,
    pub perf_fee: u128,
    pub oet_alloc: u128,
}

/// A repayment waterfall allocation. `record_payment` stores each one and
/// maintains a per-loan cumulative total.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepaymentData {
    pub offtaker_received: u128,
    pub senior_principal_repaid: u128,
    pub senior_interest: u128,
    pub equity_distributed: u128,
    pub mgmt_fee: u128,
    pub perf_fee: u128,
    pub oet_alloc: u128,
}

/// Snapshot of a loan's money state, combining stored balances with the
/// derived `outstanding` and `accrued_interest`.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoanMoney {
    pub disbursed: u128,
    pub repaid: u128,
    pub written_down: u128,
    pub outstanding: u128,
    pub accrued_interest: u128,
    /// The loan has a pocket (see `MutableLoanData::carved_out`).
    /// Repayments go to it only if it also has holders
    /// (`Pocket.has_holders`).
    pub carved_out: bool,
}
