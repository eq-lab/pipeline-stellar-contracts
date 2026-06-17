use soroban_sdk::{contracttype, String};

/// Lifecycle state of a loan. The discriminant order is significant: several
/// transitions are gated on the relative ordering (see [`LoanStatus::rank`]).
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoanStatus {
    Performing,
    WatchList,
    Default,
    Closed,
}

impl LoanStatus {
    pub fn rank(&self) -> u32 {
        match self {
            LoanStatus::Performing => 0,
            LoanStatus::WatchList => 1,
            LoanStatus::Default => 2,
            LoanStatus::Closed => 3,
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
    Default,
    OtherWriteDown,
}

/// Physical custody type backing a loan.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocationType {
    Vessel,
    Warehouse,
    TankFarm,
    Other,
}

/// A point-in-time report of where the financed collateral sits.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocationUpdate {
    pub location_type: LocationType,
    pub location_identifier: String,
    pub tracking_url: String,
    pub updated_at: u64,
}

/// Loan economics fixed at origination.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImmutableLoanData {
    pub original_facility_size: u128,
    pub original_senior_tranche: u128,
    pub original_equity_tranche: u128,
    pub original_offtaker_price: u128,
    pub senior_interest_rate: u32,
    pub origination_date: u64,
    pub original_maturity_date: u64,
}

/// A segment of constant interest terms. A new epoch is appended whenever the
/// rate or maturity changes (rollover / amendment) or a payment is recorded,
/// capturing the interest accrued under the previous terms.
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
    pub ccr: u32,
    pub last_reported_ccr_timestamp: u64,
    pub current_maturity_timestamp: u64,
    pub closure_reason: ClosureReason,
    pub current_location: LocationUpdate,
    pub metadata_uri: String,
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
