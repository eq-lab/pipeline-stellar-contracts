use soroban_sdk::{contractevent, Address, BytesN, String};

use crate::types::{ClosureReason, LoanStatus, RepaymentData};

/// Emitted when a new loan is drawn (minted to `capital_wallet`).
///
/// * topics - `["loan_drawn", loan_id: u32]`
/// * data - `[metadata_uri: String]`
#[contractevent]
#[derive(Clone)]
pub struct LoanDrawn {
    #[topic]
    pub loan_id: u32,
    pub metadata_uri: String,
}

/// Emitted whenever a loan's status actually changes.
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

/// Emitted when a disbursement is drawn against the senior tranche.
///
/// * topics - `["disbursed", loan_id: u32]`
/// * data - `[amount: u128, outstanding: u128]`
#[contractevent]
#[derive(Clone)]
pub struct Disbursed {
    #[topic]
    pub loan_id: u32,
    pub amount: u128,
    pub outstanding: u128,
}

/// Emitted when a disbursement is reversed.
///
/// * topics - `["undisbursed", loan_id: u32]`
/// * data - `[amount: u128, outstanding: u128]`
#[contractevent]
#[derive(Clone)]
pub struct Undisbursed {
    #[topic]
    pub loan_id: u32,
    pub amount: u128,
    pub outstanding: u128,
}

/// Emitted when a repayment is recorded.
///
/// * topics - `["payment_recorded", loan_id: u32, repayment_id: u32]`
/// * data - `[repayment: RepaymentData, outstanding: u128]`
#[contractevent]
#[derive(Clone)]
pub struct PaymentRecorded {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub repayment_id: u32,
    pub repayment: RepaymentData,
    pub outstanding: u128,
}

/// Emitted when a repayment is reversed. `interest_restored` is the interest
/// the reversed principal accrued between the repayment and its reversal,
/// added back to the loan's accrued interest. `None` means it was not
/// restored (a repayment recorded by an earlier contract version, or more
/// than 32 epochs back): the risk council adds it with `adjust_interest`.
///
/// * topics - `["payment_unrecorded", loan_id: u32, repayment_id: u32]`
/// * data - `[repayment: RepaymentData, outstanding: u128, interest_restored: Option<u128>]`
#[contractevent]
#[derive(Clone)]
pub struct PaymentUnrecorded {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub repayment_id: u32,
    pub repayment: RepaymentData,
    pub outstanding: u128,
    pub interest_restored: Option<u128>,
}

/// Emitted when a loan is moved into default. `moved` is the PLUSD carved
/// out of the vault into the loan's pocket (zero on a repeat default); the
/// rest of `outstanding` could not be covered by the vault.
///
/// * topics - `["loan_defaulted", loan_id: u32]`
/// * data - `[outstanding: u128, moved: u128]`
#[contractevent]
#[derive(Clone)]
pub struct LoanDefaulted {
    #[topic]
    pub loan_id: u32,
    pub outstanding: u128,
    pub moved: u128,
}

/// Emitted when a loan's outstanding balance is written down: `burned` from
/// the loan's pocket, `covered` from the older pockets (the pocket's
/// `covered` events say which), the rest `unabsorbed`.
///
/// * topics - `["loan_written_down", loan_id: u32]`
/// * data - `[amount: u128, outstanding: u128, burned: u128, covered: u128,
///   unabsorbed: u128]`
#[contractevent]
#[derive(Clone)]
pub struct LoanWrittenDown {
    #[topic]
    pub loan_id: u32,
    pub amount: u128,
    pub outstanding: u128,
    pub burned: u128,
    pub covered: u128,
    pub unabsorbed: u128,
}

/// Emitted when the risk council manually adjusts accrued interest.
///
/// * topics - `["interest_adjusted", loan_id: u32]`
/// * data - `[delta: i128, reason_hash: BytesN<32>]`
#[contractevent]
#[derive(Clone)]
pub struct InterestAdjusted {
    #[topic]
    pub loan_id: u32,
    pub delta: i128,
    pub reason_hash: BytesN<32>,
}

/// Emitted at closure with the final interest breakdown.
///
/// * topics - `["interest_settled", loan_id: u32]`
/// * data - `[accrued: u128, paid: u128, waived: u128]`
#[contractevent]
#[derive(Clone)]
pub struct InterestSettled {
    #[topic]
    pub loan_id: u32,
    pub accrued: u128,
    pub paid: u128,
    pub waived: u128,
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

/// Emitted when the minter address is set.
///
/// * topics - `["minter_set"]`
/// * data - `[minter: Address]`
#[contractevent]
#[derive(Clone)]
pub struct MinterSet {
    pub minter: Address,
}

/// Emitted when the capital wallet address is set.
///
/// * topics - `["capital_wallet_set"]`
/// * data - `[capital_wallet: Address]`
#[contractevent]
#[derive(Clone)]
pub struct CapitalWalletSet {
    pub capital_wallet: Address,
}

/// Emitted when the max fee cap (in bps) is set.
///
/// * topics - `["max_fee_bps_set"]`
/// * data - `[max_fee_bps: u32]`
#[contractevent]
#[derive(Clone)]
pub struct MaxFeeBpsSet {
    pub max_fee_bps: u32,
}

/// Emitted when the max waivable residual interest is set.
///
/// * topics - `["max_residual_set"]`
/// * data - `[max_residual: u128]`
#[contractevent]
#[derive(Clone)]
pub struct MaxResidualSet {
    pub max_residual: u128,
}
