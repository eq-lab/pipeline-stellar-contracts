use soroban_sdk::{contractevent, Address, String};

use crate::types::{ClosureReason, LoanStatus, RepaymentData};

/// Emitted when a new loan is drawn (minted).
///
/// * topics - `["loan_drawn", loan_id: u32, holder: Address]`
/// * data - `[metadata_uri: String]`
#[contractevent]
#[derive(Clone)]
pub struct LoanDrawn {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub holder: Address,
    pub metadata_uri: String,
}

/// Emitted when a loan's status changes.
///
/// * topics - `["status_updated", loan_id: u32, new_status: LoanStatus]`
#[contractevent]
#[derive(Clone)]
pub struct StatusUpdated {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub new_status: LoanStatus,
}

/// Emitted when a loan's collateral coverage ratio is updated.
///
/// * topics - `["ccr_updated", loan_id: u32]`
/// * data - `[new_ccr: u32]`
#[contractevent]
#[derive(Clone)]
pub struct CcrUpdated {
    #[topic]
    pub loan_id: u32,
    pub new_ccr: u32,
}

/// Emitted when a loan's collateral location is updated.
///
/// * topics - `["location_updated", loan_id: u32, new_location: String]`
#[contractevent]
#[derive(Clone)]
pub struct LocationUpdated {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub new_location: String,
}

/// Emitted when a loan is moved into default.
///
/// * topics - `["loan_defaulted", loan_id: u32]`
/// * data - `[ccr: u32]`
#[contractevent]
#[derive(Clone)]
pub struct LoanDefaulted {
    #[topic]
    pub loan_id: u32,
    pub ccr: u32,
}

/// Emitted when a loan is closed.
///
/// * topics - `["loan_closed", loan_id: u32, reason: ClosureReason]`
#[contractevent]
#[derive(Clone)]
pub struct LoanClosed {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub reason: ClosureReason,
}

/// Emitted when a repayment is recorded.
///
/// * topics - `["payment_recorded", loan_id: u32, repayment_id: u32]`
/// * data - `[repayment: RepaymentData]`
#[contractevent]
#[derive(Clone)]
pub struct PaymentRecorded {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub repayment_id: u32,
    pub repayment: RepaymentData,
}

/// Emitted when a matured loan is rolled over onto new terms.
///
/// * topics - `["loan_rolled_over", loan_id: u32]`
/// * data - `[new_rate: u32, new_maturity_timestamp: u64]`
#[contractevent]
#[derive(Clone)]
pub struct LoanRolledOver {
    #[topic]
    pub loan_id: u32,
    pub new_rate: u32,
    pub new_maturity_timestamp: u64,
}

/// Emitted when a loan's economics are amended.
///
/// * topics - `["economics_amended", loan_id: u32]`
/// * data - `[new_rate: u32, new_maturity_timestamp: u64]`
#[contractevent]
#[derive(Clone)]
pub struct EconomicsAmended {
    #[topic]
    pub loan_id: u32,
    pub new_rate: u32,
    pub new_maturity_timestamp: u64,
}

/// Emitted when the yield minter address is set.
///
/// * topics - `["yield_minter_set"]`
/// * data - `[yield_minter: Address]`
#[contractevent]
#[derive(Clone)]
pub struct YieldMinterSet {
    pub yield_minter: Address,
}
