//! Redeclared shapes of the bits of `loan-registry`'s public interface this
//! contract reads. No Cargo dependency on `loan-registry` itself — calls go
//! through `invoke_contract`, matching the loose-coupling convention used
//! elsewhere in this workspace (e.g. `yield-minter`).
use soroban_sdk::contracttype;

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoanStatus {
    Approved,
    Performing,
    WatchList,
    Default,
    Closed,
}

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

/// Mirrors `loan_registry::MutableLoanData`; only `status` is used here, but
/// the whole shape must decode for `invoke_contract` to succeed.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MutableLoanData {
    pub next_economics_epochs_id: u32,
    pub next_repayment_id: u32,
    pub status: LoanStatus,
    pub current_maturity_timestamp: u64,
    pub current_rate: u32,
    pub closure_reason: ClosureReason,
    pub metadata_uri: soroban_sdk::String,
    pub disbursed: u128,
    pub repaid: u128,
    pub written_down: u128,
    pub provision: u128,
    pub interest_adjustment: i128,
}
