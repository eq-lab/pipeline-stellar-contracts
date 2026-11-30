use soroban_sdk::{contractevent, Address, BytesN};

use crate::types::{CashReason, PoolState, RampDirection};

/// * topics - `["wire_in", id: u32]`
#[contractevent]
#[derive(Clone)]
pub struct WireIn {
    #[topic]
    pub id: u32,
    pub receiver: Address,
    pub amount: i128,
    pub value_date: u64,
    pub ref_hash: BytesN<32>,
}

/// * topics - `["wire_in_assigned", id: u32]`
#[contractevent]
#[derive(Clone)]
pub struct WireInAssigned {
    #[topic]
    pub id: u32,
    pub receiver: Address,
}

/// * topics - `["wire_in_returned", id: u32]`
#[contractevent]
#[derive(Clone)]
pub struct WireInReturned {
    #[topic]
    pub id: u32,
    pub amount: i128,
    pub ref_hash: BytesN<32>,
}

/// * topics - `["cash_disbursed", loan_id: u32]`
#[contractevent]
#[derive(Clone)]
pub struct CashDisbursed {
    #[topic]
    pub loan_id: u32,
    pub entry_id: u32,
    pub amount: i128,
    pub value_date: u64,
    pub ref_hash: BytesN<32>,
}

/// * topics - `["cash_disbursement_reversed", loan_id: u32]`
#[contractevent]
#[derive(Clone)]
pub struct CashDisbursementReversed {
    #[topic]
    pub loan_id: u32,
    pub entry_id: u32,
    pub original_id: u32,
    pub amount: i128,
    pub ref_hash: BytesN<32>,
}

/// * topics - `["cash_repaid", loan_id: u32]`
#[contractevent]
#[derive(Clone)]
pub struct CashRepaid {
    #[topic]
    pub loan_id: u32,
    pub repayment_id: u32,
    pub sale_id: u32,
    pub cash: i128,
    pub interest_minted: i128,
    /// Booked as pending: minted and staked by `stake_fee` after `FEE_DELAY`.
    pub fees: i128,
    pub value_date: u64,
    pub ref_hash: BytesN<32>,
}

/// * topics - `["cash_repayment_reversed", loan_id: u32]`
#[contractevent]
#[derive(Clone)]
pub struct CashRepaymentReversed {
    #[topic]
    pub loan_id: u32,
    pub repayment_id: u32,
    pub cash: i128,
    pub ref_hash: BytesN<32>,
}

/// * topics - `["wire_out_requested", id: u32]`
#[contractevent]
#[derive(Clone)]
pub struct WireOutRequested {
    #[topic]
    pub id: u32,
    pub lp: Address,
    pub amount: i128,
}

/// * topics - `["wire_out_settled", id: u32]`
#[contractevent]
#[derive(Clone)]
pub struct WireOutSettled {
    #[topic]
    pub id: u32,
    pub amount: i128,
    pub value_date: u64,
    pub ref_hash: BytesN<32>,
}

/// * topics - `["wire_out_cancelled", id: u32]`
#[contractevent]
#[derive(Clone)]
pub struct WireOutCancelled {
    #[topic]
    pub id: u32,
}

/// * topics - `["ramp_opened", id: u32]`
#[contractevent]
#[derive(Clone)]
pub struct RampOpened {
    #[topic]
    pub id: u32,
    pub direction: RampDirection,
    pub amount: i128,
    pub ref_hash: BytesN<32>,
}

/// * topics - `["ramp_closed", id: u32]`
#[contractevent]
#[derive(Clone)]
pub struct RampClosed {
    #[topic]
    pub id: u32,
    pub received: i128,
    pub loss: i128,
    pub ref_hash: BytesN<32>,
}

/// * topics - `["cash_recorded", kind: CashReason]`
#[contractevent]
#[derive(Clone)]
pub struct CashRecorded {
    #[topic]
    pub kind: CashReason,
    pub entry_id: u32,
    pub delta: i128,
    pub value_date: u64,
    pub ref_hash: BytesN<32>,
}

/// * topics - `["mint_corrected"]`
#[contractevent]
#[derive(Clone)]
pub struct MintCorrected {
    pub amount: i128,
    pub ref_hash: BytesN<32>,
}

/// Yield booked and minted to the minter, to be released into the vault over
/// epoch `epoch + 1`.
///
/// * topics - `["yield_booked", epoch: u64]`
#[contractevent]
#[derive(Clone)]
pub struct YieldBooked {
    #[topic]
    pub epoch: u64,
    pub amount: i128,
}

/// Yield moved from the minter into the vault: what vested since the last
/// release and, before a loss or a carve-out, the part of the yield still
/// held that it takes. Emitted by every release: `release_yield` (so every
/// sPLUSD deposit, mint, withdraw and redeem), and every yield booking or
/// cancellation, stake (fees, wires in), loss absorption and carve-out.
/// `amount` is 0 when nothing was released. Each comes with a PLUSD
/// `transfer` of the same amount from the minter to the vault.
///
/// * topics - `["yield_released"]`
#[contractevent]
#[derive(Clone)]
pub struct YieldReleased {
    pub amount: i128,
}

/// Yield booked in `epoch` taken back; `minted` of it had reached the vault
/// and is absorbed, the rest is burned from the minter.
///
/// * topics - `["yield_cancelled", epoch: u64]`
#[contractevent]
#[derive(Clone)]
pub struct YieldCancelled {
    #[topic]
    pub epoch: u64,
    pub amount: i128,
    /// The part already released into the vault. All of `amount` was minted
    /// when booked; the name predates that.
    pub minted: i128,
    pub ref_hash: BytesN<32>,
}

/// A repayment's pending fees minted and staked for the treasury.
///
/// * topics - `["fee_staked", loan_id: u32]`
#[contractevent]
#[derive(Clone)]
pub struct FeeStaked {
    #[topic]
    pub loan_id: u32,
    pub repayment_id: u32,
    pub amount: i128,
    pub shares: i128,
}

/// Emitted whenever a loss is booked: `pulled` from the vault and burned,
/// then `covered` from the pockets; the rest went to `unabsorbed_total`.
/// What the yield held for the vault took of it went into the vault just
/// before (the `YieldReleased` before this event) and is part of `pulled`.
///
/// * topics - `["loss_absorbed"]`
/// * data - `[requested: i128, pulled: i128, covered: i128]`
#[contractevent]
#[derive(Clone)]
pub struct LossAbsorbed {
    pub requested: i128,
    pub pulled: i128,
    pub covered: i128,
}

/// The factory's `sync_debt` failed; the operation itself still went through.
///
/// * topics - `["snapshot", ledger: u32]`
#[contractevent]
#[derive(Clone)]
pub struct Snapshot {
    #[topic]
    pub ledger: u32,
    pub pool: PoolState,
}

#[contractevent]
#[derive(Clone)]
pub struct TreasurySet {
    pub treasury: Address,
}

#[contractevent]
#[derive(Clone)]
pub struct CustodiansSet {
    pub count: u32,
}

#[contractevent]
#[derive(Clone)]
pub struct RateLimitApplied {
    pub timestamp: u64,
    pub updated_window_cumulative_mint: i128,
}

#[contractevent]
#[derive(Clone)]
pub struct TxLimitSet {
    pub new_tx_limit: i128,
}

#[contractevent]
#[derive(Clone)]
pub struct WindowLimitSet {
    pub new_window_limit: i128,
}
