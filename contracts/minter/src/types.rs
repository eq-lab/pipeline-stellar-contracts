use soroban_sdk::{contracttype, panic_with_error, Address, BytesN, Env, Vec};

use crate::error::MinterError;

/// Mint budget: per-transaction and per-window (UTC-day bucket when
/// `window = 86_400`, `shift = 0`) caps. Same shape as deposit-manager's.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RateLimitConfig {
    pub tx_limit: i128,
    pub window_limit: i128,
    pub window: u64,
    pub shift: u64,
}

impl RateLimitConfig {
    pub fn require_valid(&self, e: &Env) {
        if self.window == 0
            || self.tx_limit < 0
            || self.window_limit <= 0
            || self.tx_limit > self.window_limit
        {
            panic_with_error!(e, MinterError::WrongValue);
        }
    }
}

/// The minter's single-address settings, read in one call.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddressesConfig {
    pub plusd: Address,
    pub staked_plusd: Address,
    pub loan_registry: Address,
    pub pocket: Address,
    pub usdc: Address,
    pub treasury: Address,
    pub factory: Address,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WireInStatus {
    /// Deposited straight into the vault for an LP.
    Direct,
    /// PLUSD held by the minter until `assign_wire_in` / `return_wire_in`.
    Escrowed,
    Assigned,
    Returned,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WireIn {
    pub receiver: Address,
    pub amount: i128,
    pub value_date: u64,
    pub ref_hash: BytesN<32>,
    pub status: WireInStatus,
    /// Zero = not returned.
    pub return_ref: BytesN<32>,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WireOutStatus {
    Pending,
    Settled,
    Cancelled,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WireOut {
    pub lp: Address,
    pub amount: i128,
    pub requested_at: u64,
    pub status: WireOutStatus,
    /// Zero until settled.
    pub ref_hash: BytesN<32>,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RampDirection {
    UsdcToBank,
    BankToUsdc,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ramp {
    pub direction: RampDirection,
    pub amount: i128,
    pub opened_at: u64,
    pub closed: bool,
    pub closed_at: u64,
    pub received: i128,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CashReason {
    Disbursed,
    DisbursementReversed,
    Income,
    Expense,
    Correction,
}

/// One bank-cash movement worth referring back to. `Expense` entries booked
/// by `close_ramp` don't touch `bank_cash`.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CashEntry {
    pub delta: i128,
    pub reason: CashReason,
    pub value_date: u64,
    pub ref_hash: BytesN<32>,
    pub loan_id: Option<u32>,
    /// The entry this one reverses / corrects.
    pub original: Option<u32>,
    /// Set once a `Disbursed` entry has been reversed.
    pub reversed: bool,
}

/// What a recorded repayment did here, kept so `reverse_repay` can undo it.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repayment {
    /// Added to `bank_cash`: `offtaker_received - equity_distributed`.
    pub cash: i128,
    /// Principal repaid; if `to_pocket`, what the Pocket released.
    pub principal: i128,
    /// Senior interest: minted to the Pocket if `to_pocket`, else booked as
    /// yield for the vault (in the epoch kept under `YieldEpoch`).
    pub interest_minted: i128,
    /// Vault shares minted to the treasury for the fees by `stake_fee`; 0
    /// until then.
    pub fee_shares: i128,
    /// Paid to the loan's Pocket: the loan is carved out, and its Pocket has
    /// holders. A carved-out loan whose Pocket has none is repaid like a
    /// live one.
    pub to_pocket: bool,
    /// Zero = not a sale.
    pub sale_id: u32,
    pub reversed: bool,
}

/// Yield for the vault that is booked but not yet fully released into it.
/// What is booked during an epoch (see `YIELD_EPOCH`) is minted to the minter
/// then and released into the vault linearly over the next one.
///
/// A loss takes part of the yield held before it reaches the vault (see the
/// minter's `release_for_loss`). It shrinks `accruing` and `vesting` by the
/// same share, so what is left of each vests as before. The `_booked` fields
/// keep what was booked, which is what `cancel_yield` can take back.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct YieldSchedule {
    /// The epoch the fields below are as of.
    pub epoch: u64,
    /// Booked during `epoch`, less what losses took; vests over `epoch + 1`.
    pub accruing: i128,
    /// Booked during `epoch - 1`, less what losses took; vesting over
    /// `epoch`.
    pub vesting: i128,
    /// The part of `vesting` already released.
    pub released: i128,
    /// Booked during `epoch`, less what was taken back.
    pub accruing_booked: i128,
    /// Booked during `epoch - 1`, less what was taken back.
    pub vesting_booked: i128,
}

impl YieldSchedule {
    /// The yield held for the vault, not released yet.
    pub fn held(&self) -> i128 {
        self.accruing + self.vesting - self.released
    }
}

/// A repayment's fees, not minted yet. Until `unlocks_at` the repayment can
/// be reversed (dropping them); from then on `stake_fee` mints and stakes
/// them for the treasury.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingFee {
    pub amount: i128,
    pub unlocks_at: u64,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PoolState {
    pub custody: Vec<(Address, i128)>,
    pub read_failed: bool,
    pub bank_cash: i128,
    pub in_flight: i128,
    pub outstanding_total: i128,
    /// The loan registry's plus this contract's.
    pub unabsorbed_total: i128,
    /// Yield in `bank_cash` not released into the vault yet; minted already
    /// and held by the minter.
    pub pending_yield: i128,
    /// Fees in `bank_cash` not minted yet (see `stake_fee`): PLUSD supply
    /// plus this is `total_assets`.
    pub pending_fees: i128,
    pub total_assets: i128,
}
