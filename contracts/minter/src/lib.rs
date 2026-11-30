#![no_std]
// The spec's method signatures (caller first, several refs) are wide.
#![allow(clippy::too_many_arguments)]
use soroban_sdk::{contract, contractimpl, panic_with_error, Address, BytesN, Env, Vec};
use stellar_access::ownable::{self, Ownable};
use stellar_contract_utils::{
    pausable::{self, Pausable},
    upgradeable::{self, Upgradeable},
};
use stellar_macros::{only_owner, when_not_paused};
use ttl::extend_instance;

mod error;
mod event;
mod external;
mod interface;
mod storage;
mod types;

pub use error::MinterError;
pub use interface::RepaymentData;
pub use types::{
    AddressesConfig, CashEntry, CashReason, PendingFee, PoolState, Ramp, RampDirection,
    RateLimitConfig, Repayment, WireIn, WireInStatus, WireOut, WireOutStatus, YieldSchedule,
};

use external as ext;
use storage as store;

#[cfg(test)]
mod test;

/// Yield for the vault booked during one epoch is minted to this contract
/// then and released into the vault linearly over the next, so the share
/// price never jumps. Epoch `n` is
/// `[n × YIELD_EPOCH, (n + 1) × YIELD_EPOCH)` in ledger time. Fixed for good:
/// changing it renumbers the epochs under a live schedule.
pub const YIELD_EPOCH: u64 = 30 * 86_400;

/// A repayment's fees stay unminted this long, while the repayment can still
/// be reversed; then `stake_fee` mints and stakes them for the treasury and
/// the repayment is final. Staked fee shares can sit in a Pocket's default
/// snapshot, where burning them would not take back their claim.
pub const FEE_DELAY: u64 = 14 * 86_400;

/// The part of an epoch's `vesting` released `elapsed` seconds into it.
fn vested(vesting: i128, elapsed: u64) -> i128 {
    vesting * i128::from(elapsed) / i128::from(YIELD_EPOCH)
}

fn to_i128(e: &Env, amount: u128) -> i128 {
    i128::try_from(amount).unwrap_or_else(|_| panic_with_error!(e, MinterError::AmountOverflow))
}

fn to_u128(e: &Env, amount: i128) -> u128 {
    u128::try_from(amount).unwrap_or_else(|_| panic_with_error!(e, MinterError::InvalidAmount))
}

fn require_positive(e: &Env, amount: i128) {
    if amount <= 0 {
        panic_with_error!(e, MinterError::InvalidAmount);
    }
}

/// The "no reference" value, all zeros. A record holds it in `return_ref` /
/// `WireOut::ref_hash` until a reference is set, and `consume_ref` refuses
/// it, so a stored zero always means "not set".
fn no_ref(e: &Env) -> BytesN<32> {
    BytesN::from_array(e, &[0u8; 32])
}

#[contract]
pub struct Minter;

#[contractimpl]
impl Minter {
    /// # Arguments
    ///
    /// * `access_manager` - Owner of this contract, and of PLUSD, the vault
    ///   and the loan registry.
    /// * `staked_plusd` - The sPLUSD vault; its underlying asset is taken as PLUSD.
    /// * `loan_registry` - The loan registry this contract is the `minter` of.
    /// * `treasury` - Receives the fee shares.
    /// * `factory` - The deal-token factory whose `sync_debt` is called.
    /// * `pocket` - The Pocket for carved-out loans.
    /// * `usdc` - The USDC token the custodians hold.
    /// * `rate_limit_config` - The mint budget.
    pub fn __constructor(
        e: &Env,
        access_manager: Address,
        staked_plusd: Address,
        loan_registry: Address,
        treasury: Address,
        factory: Address,
        pocket: Address,
        usdc: Address,
        rate_limit_config: RateLimitConfig,
    ) {
        extend_instance(e);
        rate_limit_config.require_valid(e);
        ownable::set_owner(e, &access_manager);

        store::set_plusd(e, &ext::vault_asset(e, &staked_plusd));
        store::set_staked_plusd(e, &staked_plusd);
        store::set_loan_registry(e, &loan_registry);
        store::set_treasury(e, &treasury);
        store::set_factory(e, &factory);
        store::set_pocket(e, &pocket);
        store::set_usdc(e, &usdc);

        store::set_tx_limit(e, rate_limit_config.tx_limit);
        store::set_window_limit(e, rate_limit_config.window_limit);
        store::set_window(e, rate_limit_config.window);
        store::set_shift(e, rate_limit_config.shift);
    }

    // ################## WIRES IN ##################

    /// Records a bank wire received for `receiver`: books the cash and mints
    /// PLUSD. An LP `receiver` is staked straight into the vault (shares to
    /// `receiver`); the minter itself as `receiver` holds the PLUSD in escrow
    /// until `assign_wire_in` / `return_wire_in`. Returns the wire id.
    #[when_not_paused]
    pub fn record_wire_in(
        e: &Env,
        caller: Address,
        receiver: Address,
        amount: i128,
        value_date: u64,
        ref_hash: BytesN<32>,
    ) -> u32 {
        Self::ensure_can_call(e, &caller, "record_wire_in");
        extend_instance(e);
        require_positive(e, amount);
        Self::consume_ref(e, &ref_hash);
        Self::apply_budget(e, amount);
        Self::add_bank_cash(e, amount);

        let this = e.current_contract_address();
        ext::plusd_mint(e, &this, amount);
        let status = if receiver == this {
            WireInStatus::Escrowed
        } else {
            Self::stake_for(e, &receiver, amount);
            WireInStatus::Direct
        };

        let id = store::new_wire_in(
            e,
            &WireIn {
                receiver: receiver.clone(),
                amount,
                value_date,
                ref_hash: ref_hash.clone(),
                status,
                return_ref: no_ref(e),
            },
        );
        event::WireIn {
            id,
            receiver,
            amount,
            value_date,
            ref_hash,
        }
        .publish(e);
        id
    }

    /// Stakes an escrowed wire's PLUSD into the vault for `receiver`.
    #[only_owner]
    #[when_not_paused]
    pub fn assign_wire_in(e: &Env, id: u32, receiver: Address) {
        extend_instance(e);
        let mut wire = store::wire_in(e, id);
        if wire.status != WireInStatus::Escrowed {
            panic_with_error!(e, MinterError::WrongWireStatus);
        }
        Self::stake_for(e, &receiver, wire.amount);

        wire.status = WireInStatus::Assigned;
        wire.receiver = receiver.clone();
        store::set_wire_in(e, id, &wire);
        event::WireInAssigned { id, receiver }.publish(e);
    }

    /// Returns an escrowed wire: burns its PLUSD and takes the cash back out.
    #[only_owner]
    pub fn return_wire_in(e: &Env, id: u32, ref_hash: BytesN<32>) {
        extend_instance(e);
        let mut wire = store::wire_in(e, id);
        if wire.status != WireInStatus::Escrowed {
            panic_with_error!(e, MinterError::WrongWireStatus);
        }
        Self::consume_ref(e, &ref_hash);
        ext::plusd_burn(e, wire.amount);
        Self::sub_bank_cash(e, wire.amount);

        wire.status = WireInStatus::Returned;
        wire.return_ref = ref_hash.clone();
        store::set_wire_in(e, id, &wire);
        event::WireInReturned {
            id,
            amount: wire.amount,
            ref_hash,
        }
        .publish(e);
    }

    // ################## LOANS ##################

    /// Wires `amount` out to a borrower: takes it from `bank_cash` and records
    /// the disbursement on the loan registry. Returns the cash entry id.
    #[only_owner]
    #[when_not_paused]
    pub fn disburse(
        e: &Env,
        loan_id: u32,
        amount: i128,
        value_date: u64,
        ref_hash: BytesN<32>,
    ) -> u32 {
        extend_instance(e);
        require_positive(e, amount);
        Self::consume_ref(e, &ref_hash);
        Self::sub_bank_cash(e, amount);
        ext::registry_disburse(e, loan_id, to_u128(e, amount));
        ext::factory_sync_debt(e, loan_id);

        let entry_id = store::new_cash_entry(
            e,
            &CashEntry {
                delta: -amount,
                reason: CashReason::Disbursed,
                value_date,
                ref_hash: ref_hash.clone(),
                loan_id: Some(loan_id),
                original: None,
                reversed: false,
            },
        );
        event::CashDisbursed {
            loan_id,
            entry_id,
            amount,
            value_date,
            ref_hash,
        }
        .publish(e);
        entry_id
    }

    /// Reverses the whole of disbursement entry `original_id` (`amount` must
    /// match it).
    #[only_owner]
    pub fn reverse_disburse(
        e: &Env,
        loan_id: u32,
        amount: i128,
        ref_hash: BytesN<32>,
        original_id: u32,
    ) {
        extend_instance(e);
        let mut original = store::cash_entry(e, original_id);
        if original.reason != CashReason::Disbursed
            || original.loan_id != Some(loan_id)
            || original.delta != -amount
        {
            panic_with_error!(e, MinterError::WrongEntry);
        }
        if original.reversed {
            panic_with_error!(e, MinterError::AlreadyReversed);
        }
        Self::consume_ref(e, &ref_hash);
        Self::add_bank_cash(e, amount);
        ext::registry_undisburse(e, loan_id, to_u128(e, amount));
        ext::factory_sync_debt(e, loan_id);

        original.reversed = true;
        store::set_cash_entry(e, original_id, &original);
        let entry_id = store::new_cash_entry(
            e,
            &CashEntry {
                delta: amount,
                reason: CashReason::DisbursementReversed,
                value_date: e.ledger().timestamp(),
                ref_hash: ref_hash.clone(),
                loan_id: Some(loan_id),
                original: Some(original_id),
                reversed: false,
            },
        );
        event::CashDisbursementReversed {
            loan_id,
            entry_id,
            original_id,
            amount,
            ref_hash,
        }
        .publish(e);
    }

    /// Books a loan repayment: the cash, the registry record, the interest
    /// (yield vesting into the vault over the next epoch, or PLUSD minted to
    /// the Pocket for a carved-out loan whose Pocket has holders) and the
    /// fees (pending for `FEE_DELAY`, then minted and staked for the treasury
    /// by `stake_fee`). Returns the registry's repayment id.
    #[when_not_paused]
    pub fn repay(
        e: &Env,
        caller: Address,
        loan_id: u32,
        repayment: RepaymentData,
        value_date: u64,
        ref_hash: BytesN<32>,
        sale_id: u32,
    ) -> u32 {
        Self::ensure_can_call(e, &caller, "repay");
        extend_instance(e);

        let cash =
            to_i128(e, repayment.offtaker_received) - to_i128(e, repayment.equity_distributed);
        if cash < 0 {
            panic_with_error!(e, MinterError::InvalidAmount);
        }
        let principal = to_i128(e, repayment.senior_principal_repaid);
        let interest = to_i128(e, repayment.senior_interest);
        let fees = to_i128(e, repayment.mgmt_fee)
            + to_i128(e, repayment.perf_fee)
            + to_i128(e, repayment.oet_alloc);

        Self::consume_ref(e, &ref_hash);
        if interest + fees > 0 {
            Self::apply_budget(e, interest + fees);
        }
        Self::add_bank_cash(e, cash);
        let (repayment_id, to_pocket) = ext::registry_record_payment(e, loan_id, &repayment);
        let principal = if to_pocket {
            if interest > 0 {
                ext::plusd_mint(e, &store::pocket(e), interest);
            }
            ext::pocket_release(e, loan_id, principal, interest)
        } else {
            if interest > 0 {
                let epoch = Self::book_yield(e, interest);
                store::set_yield_epoch(e, loan_id, repayment_id, epoch);
            }
            principal
        };

        if fees > 0 {
            Self::book_fee(e, loan_id, repayment_id, fees);
        }
        ext::factory_sync_debt(e, loan_id);

        store::set_repayment(
            e,
            loan_id,
            repayment_id,
            &Repayment {
                cash,
                principal,
                interest_minted: interest,
                fee_shares: 0,
                to_pocket,
                sale_id,
                reversed: false,
            },
        );
        event::CashRepaid {
            loan_id,
            repayment_id,
            sale_id,
            cash,
            interest_minted: interest,
            fees,
            value_date,
            ref_hash,
        }
        .publish(e);
        repayment_id
    }

    /// Undoes a `repay`: the cash, the registry record, the pending fees, and
    /// the interest (the part not released yet is burned from this contract,
    /// only what reached the vault is pulled back). Refused once the fees are
    /// past `FEE_DELAY`.
    #[only_owner]
    pub fn reverse_repay(e: &Env, loan_id: u32, repayment_id: u32, ref_hash: BytesN<32>) {
        extend_instance(e);
        let mut rec = store::repayment(e, loan_id, repayment_id);
        if rec.reversed {
            panic_with_error!(e, MinterError::AlreadyReversed);
        }
        Self::consume_ref(e, &ref_hash);
        Self::sub_bank_cash(e, rec.cash);
        let repayment = ext::registry_unrecord_payment(e, loan_id, repayment_id);

        let fees = to_i128(e, repayment.mgmt_fee)
            + to_i128(e, repayment.perf_fee)
            + to_i128(e, repayment.oet_alloc);
        if fees > 0 {
            // Before `FEE_DELAY` nothing was minted. After it the fees may be
            // staked (as are those recorded before the delay existed), and
            // their shares in a Pocket's snapshot: burning them would leave
            // the treasury that Pocket's claim, paid by the LPs.
            let fee = store::pending_fee(e, loan_id, repayment_id)
                .filter(|fee| e.ledger().timestamp() < fee.unlocks_at)
                .unwrap_or_else(|| panic_with_error!(e, MinterError::ReversalWindowClosed));
            Self::unbook_fee(e, loan_id, repayment_id, &fee);
        }
        if rec.to_pocket {
            ext::pocket_unrelease(e, loan_id, rec.principal, rec.interest_minted);
        } else {
            let released = match store::yield_epoch(e, loan_id, repayment_id) {
                Some(epoch) => Self::unbook_yield(e, rec.interest_minted, epoch),
                // Recorded before vesting: minted into the vault in full.
                None => rec.interest_minted,
            };
            Self::absorb(e, released);
        }
        ext::factory_sync_debt(e, loan_id);

        rec.reversed = true;
        store::set_repayment(e, loan_id, repayment_id, &rec);
        event::CashRepaymentReversed {
            loan_id,
            repayment_id,
            cash: rec.cash,
            ref_hash,
        }
        .publish(e);
    }

    // ################## WIRES OUT ##################

    /// Escrows `amount` of `lp`'s PLUSD for a bank withdrawal. Returns the id.
    #[when_not_paused]
    pub fn request_wire_out(e: &Env, lp: Address, amount: i128) -> u32 {
        lp.require_auth();
        extend_instance(e);
        require_positive(e, amount);
        if !ext::plusd_authorized(e, &lp) {
            panic_with_error!(e, MinterError::LpFrozen);
        }
        ext::plusd_transfer(e, &lp, &e.current_contract_address(), amount);

        let id = store::new_wire_out(
            e,
            &WireOut {
                lp: lp.clone(),
                amount,
                requested_at: e.ledger().timestamp(),
                status: WireOutStatus::Pending,
                ref_hash: no_ref(e),
            },
        );
        event::WireOutRequested { id, lp, amount }.publish(e);
        id
    }

    /// The wire went out: burns the escrowed PLUSD and takes the cash out.
    #[only_owner]
    pub fn settle_wire_out(e: &Env, id: u32, amount: i128, value_date: u64, ref_hash: BytesN<32>) {
        extend_instance(e);
        let mut wire = store::wire_out(e, id);
        if wire.status != WireOutStatus::Pending {
            panic_with_error!(e, MinterError::WrongWireStatus);
        }
        if amount != wire.amount {
            panic_with_error!(e, MinterError::AmountMismatch);
        }
        Self::consume_ref(e, &ref_hash);
        ext::plusd_burn(e, amount);
        Self::sub_bank_cash(e, amount);

        wire.status = WireOutStatus::Settled;
        wire.ref_hash = ref_hash.clone();
        store::set_wire_out(e, id, &wire);
        event::WireOutSettled {
            id,
            amount,
            value_date,
            ref_hash,
        }
        .publish(e);
    }

    /// Gives the escrowed PLUSD back to the LP (who must not be frozen).
    #[only_owner]
    pub fn cancel_wire_out(e: &Env, id: u32) {
        extend_instance(e);
        let mut wire = store::wire_out(e, id);
        if wire.status != WireOutStatus::Pending {
            panic_with_error!(e, MinterError::WrongWireStatus);
        }
        if !ext::plusd_authorized(e, &wire.lp) {
            panic_with_error!(e, MinterError::LpFrozen);
        }
        ext::plusd_transfer(e, &e.current_contract_address(), &wire.lp, wire.amount);

        wire.status = WireOutStatus::Cancelled;
        store::set_wire_out(e, id, &wire);
        event::WireOutCancelled { id }.publish(e);
    }

    // ################## RAMPS ##################

    /// Opens a USDC <-> bank ramp. Returns the ramp id.
    #[only_owner]
    #[when_not_paused]
    pub fn open_ramp(e: &Env, direction: RampDirection, amount: i128, ref_hash: BytesN<32>) -> u32 {
        extend_instance(e);
        require_positive(e, amount);
        Self::consume_ref(e, &ref_hash);
        match direction {
            RampDirection::UsdcToBank => {
                let (custody, _) = Self::custody(e);
                let total: i128 = custody.iter().map(|(_, balance)| balance).sum();
                if total < amount {
                    panic_with_error!(e, MinterError::InsufficientCustody);
                }
            }
            RampDirection::BankToUsdc => Self::sub_bank_cash(e, amount),
        }
        store::set_in_flight(e, store::in_flight(e) + amount);

        let id = store::new_ramp(
            e,
            &Ramp {
                direction: direction.clone(),
                amount,
                opened_at: e.ledger().timestamp(),
                closed: false,
                closed_at: 0,
                received: 0,
            },
        );
        event::RampOpened {
            id,
            direction,
            amount,
            ref_hash,
        }
        .publish(e);
        id
    }

    /// Closes a ramp with what actually `received`; the shortfall is a loss
    /// (see `absorb`) booked as an `Expense` entry.
    #[only_owner]
    pub fn close_ramp(e: &Env, id: u32, received: i128, ref_hash: BytesN<32>) {
        extend_instance(e);
        let mut ramp = store::ramp(e, id);
        if ramp.closed {
            panic_with_error!(e, MinterError::RampClosed);
        }
        if received < 0 {
            panic_with_error!(e, MinterError::InvalidAmount);
        }
        if received > ramp.amount {
            panic_with_error!(e, MinterError::ReceivedExceedsAmount);
        }
        Self::consume_ref(e, &ref_hash);

        store::set_in_flight(e, store::in_flight(e) - ramp.amount);
        if ramp.direction == RampDirection::UsdcToBank {
            Self::add_bank_cash(e, received);
        }
        let loss = ramp.amount - received;
        if loss > 0 {
            Self::absorb(e, loss);
            store::new_cash_entry(
                e,
                &CashEntry {
                    delta: -loss,
                    reason: CashReason::Expense,
                    value_date: e.ledger().timestamp(),
                    ref_hash: ref_hash.clone(),
                    loan_id: None,
                    original: None,
                    reversed: false,
                },
            );
        }

        ramp.closed = true;
        ramp.closed_at = e.ledger().timestamp();
        ramp.received = received;
        store::set_ramp(e, id, &ramp);
        event::RampClosed {
            id,
            received,
            loss,
            ref_hash,
        }
        .publish(e);
    }

    // ################## CASH ##################

    /// Bank interest: books `delta` as cash and as yield vesting into the
    /// vault over the next epoch.
    #[when_not_paused]
    pub fn record_income(
        e: &Env,
        caller: Address,
        delta: i128,
        value_date: u64,
        ref_hash: BytesN<32>,
    ) {
        Self::ensure_can_call(e, &caller, "record_income");
        extend_instance(e);
        require_positive(e, delta);
        Self::consume_ref(e, &ref_hash);
        Self::apply_budget(e, delta);
        Self::add_bank_cash(e, delta);
        Self::book_yield(e, delta);
        Self::record_cash(e, CashReason::Income, delta, value_date, ref_hash);
    }

    /// Bank charges: takes `delta` out of `bank_cash` and books it as a loss
    /// (see `absorb`).
    #[only_owner]
    pub fn record_expense(e: &Env, delta: i128, value_date: u64, ref_hash: BytesN<32>) {
        extend_instance(e);
        require_positive(e, delta);
        Self::consume_ref(e, &ref_hash);
        Self::sub_bank_cash(e, delta);
        Self::absorb(e, delta);
        Self::record_cash(e, CashReason::Expense, -delta, value_date, ref_hash);
    }

    /// Corrects `bank_cash` by `delta` (which may be negative) against
    /// recorded entry `original_id`, touching nothing else. `reason_hash`
    /// names this correction. It is checked against the same set of used
    /// references as every `ref_hash`, so it is used once and must differ
    /// from the corrected entry's own `ref_hash`.
    #[only_owner]
    pub fn record_correction(e: &Env, delta: i128, reason_hash: BytesN<32>, original_id: u32) {
        extend_instance(e);
        store::cash_entry(e, original_id);
        Self::consume_ref(e, &reason_hash);
        let updated = store::bank_cash(e) + delta;
        if updated < 0 {
            panic_with_error!(e, MinterError::InsufficientBankCash);
        }
        store::set_bank_cash(e, updated);

        let entry_id = store::new_cash_entry(
            e,
            &CashEntry {
                delta,
                reason: CashReason::Correction,
                value_date: e.ledger().timestamp(),
                ref_hash: reason_hash.clone(),
                loan_id: None,
                original: Some(original_id),
                reversed: false,
            },
        );
        event::CashRecorded {
            kind: CashReason::Correction,
            entry_id,
            delta,
            value_date: e.ledger().timestamp(),
            ref_hash: reason_hash,
        }
        .publish(e);
    }

    /// Burns `amount` minted into the vault by mistake as a loss (see
    /// `absorb`: a carve-out may have moved it into a pocket), nothing else.
    #[only_owner]
    pub fn correct_vault_mint(e: &Env, amount: i128, ref_hash: BytesN<32>) {
        extend_instance(e);
        require_positive(e, amount);
        Self::consume_ref(e, &ref_hash);
        Self::absorb(e, amount);
        event::MintCorrected { amount, ref_hash }.publish(e);
    }

    // ################## YIELD ##################

    /// Moves into the vault the yield vested since the last release. Callable
    /// by anyone. Returns what was released.
    ///
    /// sPLUSD calls it before every deposit, mint, withdraw and redeem, so
    /// those revert while this contract is paused.
    ///
    /// Always makes the PLUSD transfer to the vault and emits
    /// `YieldReleased`, with 0 when nothing is due: a call simulated with
    /// nothing due then needs no more storage or event fee when it applies
    /// with some due.
    #[when_not_paused]
    pub fn release_yield(e: &Env) -> i128 {
        extend_instance(e);
        Self::release(e)
    }

    /// Called by sPLUSD (`caller`) just before it carves `amount` out of
    /// the vault for a loan's first default. Releases the vested yield, and
    /// early the same share of the yield still held here as the carve-out
    /// takes of the vault (all of it if it takes the whole vault), so the
    /// Pocket takes that share too; what is left of the yield vests as
    /// before. Works while paused, as the carve-out does. Returns what was
    /// released.
    pub fn release_for_carve_out(e: &Env, caller: Address, amount: i128) -> i128 {
        if caller != store::staked_plusd(e) {
            panic_with_error!(e, MinterError::Unauthorized);
        }
        caller.require_auth();
        extend_instance(e);
        Self::release_for_default(e, &caller, amount)
    }

    /// Takes back `amount` of yield booked in `epoch` (a mistaken
    /// `record_income`), up to what was booked in it if it's the current or
    /// the last epoch: what was released of it is booked as a loss (see
    /// `absorb`), the rest is burned from this contract (see
    /// `unbook_yield`). `bank_cash` is left to `record_correction`.
    #[only_owner]
    pub fn cancel_yield(e: &Env, amount: i128, epoch: u64, ref_hash: BytesN<32>) {
        extend_instance(e);
        require_positive(e, amount);
        Self::consume_ref(e, &ref_hash);
        let released = Self::unbook_yield(e, amount, epoch);
        Self::absorb(e, released);
        event::YieldCancelled {
            epoch,
            amount,
            minted: released,
            ref_hash,
        }
        .publish(e);
    }

    // ################## FEES ##################

    /// Mints a repayment's fees once `FEE_DELAY` has passed and stakes them
    /// into the vault for the treasury. Callable by anyone. Returns the
    /// shares.
    #[when_not_paused]
    pub fn stake_fee(e: &Env, loan_id: u32, repayment_id: u32) -> i128 {
        extend_instance(e);
        let fee = store::pending_fee(e, loan_id, repayment_id)
            .unwrap_or_else(|| panic_with_error!(e, MinterError::NoPendingFee));
        if e.ledger().timestamp() < fee.unlocks_at {
            panic_with_error!(e, MinterError::FeeLocked);
        }
        Self::unbook_fee(e, loan_id, repayment_id, &fee);
        ext::plusd_mint(e, &e.current_contract_address(), fee.amount);
        let shares = Self::stake_for(e, &store::treasury(e), fee.amount);

        let mut rec = store::repayment(e, loan_id, repayment_id);
        rec.fee_shares = shares;
        store::set_repayment(e, loan_id, repayment_id, &rec);
        event::FeeStaked {
            loan_id,
            repayment_id,
            amount: fee.amount,
            shares,
        }
        .publish(e);
        shares
    }

    // ################## ADMIN ##################

    #[only_owner]
    pub fn set_treasury(e: &Env, new_treasury: Address) {
        extend_instance(e);
        if store::treasury(e) == new_treasury {
            panic_with_error!(e, MinterError::SameValue);
        }
        store::set_treasury(e, &new_treasury);
        event::TreasurySet {
            treasury: new_treasury,
        }
        .publish(e);
    }

    /// Sets the USDC custody wallets; each must hold a USDC trustline.
    #[only_owner]
    pub fn set_custodians(e: &Env, new_custodians: Vec<Address>) {
        extend_instance(e);
        for custodian in new_custodians.iter() {
            if !ext::usdc_has_trustline(e, &custodian) {
                panic_with_error!(e, MinterError::NoTrustline);
            }
        }
        store::set_custodians(e, &new_custodians);
        event::CustodiansSet {
            count: new_custodians.len(),
        }
        .publish(e);
    }

    #[only_owner]
    pub fn increase_tx_limit(e: &Env, new_tx_limit: i128) {
        extend_instance(e);
        if new_tx_limit <= store::tx_limit(e) || new_tx_limit > store::window_limit(e) {
            panic_with_error!(e, MinterError::WrongValue);
        }
        store::set_tx_limit(e, new_tx_limit);
        event::TxLimitSet { new_tx_limit }.publish(e);
    }

    #[only_owner]
    pub fn decrease_tx_limit(e: &Env, new_tx_limit: i128) {
        extend_instance(e);
        if new_tx_limit >= store::tx_limit(e) || new_tx_limit < 0 {
            panic_with_error!(e, MinterError::WrongValue);
        }
        store::set_tx_limit(e, new_tx_limit);
        event::TxLimitSet { new_tx_limit }.publish(e);
    }

    #[only_owner]
    pub fn increase_window_limit(e: &Env, new_window_limit: i128) {
        extend_instance(e);
        if new_window_limit <= store::window_limit(e) {
            panic_with_error!(e, MinterError::WrongValue);
        }
        store::set_window_limit(e, new_window_limit);
        event::WindowLimitSet { new_window_limit }.publish(e);
    }

    #[only_owner]
    pub fn decrease_window_limit(e: &Env, new_window_limit: i128) {
        extend_instance(e);
        if new_window_limit >= store::window_limit(e)
            || new_window_limit <= 0
            || new_window_limit < store::tx_limit(e)
        {
            panic_with_error!(e, MinterError::WrongValue);
        }
        store::set_window_limit(e, new_window_limit);
        event::WindowLimitSet { new_window_limit }.publish(e);
    }

    // ################## VIEWS ##################

    pub fn addresses_config(e: &Env) -> AddressesConfig {
        AddressesConfig {
            plusd: store::plusd(e),
            staked_plusd: store::staked_plusd(e),
            loan_registry: store::loan_registry(e),
            pocket: store::pocket(e),
            usdc: store::usdc(e),
            treasury: store::treasury(e),
            factory: store::factory(e),
        }
    }

    pub fn custodians(e: &Env) -> Vec<Address> {
        store::custodians(e)
    }

    pub fn bank_cash(e: &Env) -> i128 {
        store::bank_cash(e)
    }

    pub fn in_flight(e: &Env) -> i128 {
        store::in_flight(e)
    }

    pub fn unabsorbed_total(e: &Env) -> i128 {
        store::unabsorbed_total(e)
    }

    pub fn rate_limit_config(e: &Env) -> RateLimitConfig {
        RateLimitConfig {
            tx_limit: store::tx_limit(e),
            window_limit: store::window_limit(e),
            window: store::window(e),
            shift: store::shift(e),
        }
    }

    pub fn wire_in(e: &Env, id: u32) -> WireIn {
        store::wire_in(e, id)
    }

    pub fn wire_out(e: &Env, id: u32) -> WireOut {
        store::wire_out(e, id)
    }

    pub fn ramp(e: &Env, id: u32) -> Ramp {
        store::ramp(e, id)
    }

    pub fn cash_entry(e: &Env, id: u32) -> CashEntry {
        store::cash_entry(e, id)
    }

    pub fn repayment(e: &Env, loan_id: u32, repayment_id: u32) -> Repayment {
        store::repayment(e, loan_id, repayment_id)
    }

    pub fn ref_hash_seen(e: &Env, ref_hash: BytesN<32>) -> bool {
        store::ref_seen(e, &ref_hash)
    }

    /// The yield schedule as `release_yield` would leave it now.
    pub fn yield_schedule(e: &Env) -> YieldSchedule {
        Self::yield_now(e).0
    }

    /// What `release_yield` would move into the vault now.
    pub fn releasable_yield(e: &Env) -> i128 {
        Self::yield_now(e).1
    }

    /// Yield booked (and in `bank_cash`) but not released into the vault
    /// yet: PLUSD this contract holds for it.
    pub fn pending_yield(e: &Env) -> i128 {
        let (schedule, due) = Self::yield_now(e);
        schedule.held() + due
    }

    /// The epoch a repayment's interest was booked in as vault yield; `None`
    /// if it wasn't (paid to the Pocket, or recorded before vesting).
    pub fn repayment_yield_epoch(e: &Env, loan_id: u32, repayment_id: u32) -> Option<u64> {
        store::yield_epoch(e, loan_id, repayment_id)
    }

    /// A repayment's fees not minted yet; `None` once staked or reversed, or
    /// if it had none.
    pub fn pending_fee(e: &Env, loan_id: u32, repayment_id: u32) -> Option<PendingFee> {
        store::pending_fee(e, loan_id, repayment_id)
    }

    /// Fees booked (and in `bank_cash`) but not minted yet.
    pub fn pending_fees(e: &Env) -> i128 {
        store::pending_fees(e)
    }

    /// Custodian USDC (a failed read counts 0) + `bank_cash` + `in_flight` +
    /// the registry's outstanding.
    pub fn total_assets(e: &Env) -> i128 {
        Self::pool_state(e).total_assets
    }

    pub fn pool_state(e: &Env) -> PoolState {
        let (custody, read_failed) = Self::custody(e);
        let custody_total: i128 = custody.iter().map(|(_, balance)| balance).sum();
        let (bank_cash, in_flight) = (store::bank_cash(e), store::in_flight(e));
        let outstanding_total = to_i128(e, ext::registry_outstanding_total(e));
        PoolState {
            custody,
            read_failed,
            bank_cash,
            in_flight,
            outstanding_total,
            unabsorbed_total: store::unabsorbed_total(e)
                + to_i128(e, ext::registry_unabsorbed_total(e)),
            pending_yield: Self::pending_yield(e),
            pending_fees: store::pending_fees(e),
            total_assets: custody_total + bank_cash + in_flight + outstanding_total,
        }
    }

    /// Emits the current [`PoolState`]. Callable by anyone.
    pub fn snapshot(e: &Env) {
        event::Snapshot {
            ledger: e.ledger().sequence(),
            pool: Self::pool_state(e),
        }
        .publish(e);
    }

    // ################## INTERNAL ##################

    /// Authorizes `caller` to invoke `function` on this contract by deferring
    /// to the access-manager: `require_auth` plus the `can_call` check that
    /// `AccessManager::execute` performs (immediate execution only).
    fn ensure_can_call(e: &Env, caller: &Address, function: &str) {
        caller.require_auth();
        if !ext::am_can_call(e, caller, function).immediate {
            panic_with_error!(e, MinterError::Unauthorized);
        }
    }

    /// Rejects the zero hash and any `ref_hash` seen before, then remembers
    /// it, so every booking names its record and one record is booked once.
    ///
    /// Why the zero hash is refused: a transaction that fails does not use
    /// up the nonce of an authorization entry it carries, so the operator's
    /// authorized call can still be submitted later, by anyone. If the
    /// operator authorizes the call again, both could land. A reference
    /// that is mandatory and used once lets only one of them be booked.
    fn consume_ref(e: &Env, ref_hash: &BytesN<32>) {
        if *ref_hash == no_ref(e) {
            panic_with_error!(e, MinterError::MissingRef);
        }
        if store::ref_seen(e, ref_hash) {
            panic_with_error!(e, MinterError::RefHashSeen);
        }
        store::mark_ref(e, ref_hash);
    }

    fn add_bank_cash(e: &Env, amount: i128) {
        store::set_bank_cash(e, store::bank_cash(e) + amount);
    }

    fn sub_bank_cash(e: &Env, amount: i128) {
        let updated = store::bank_cash(e) - amount;
        if updated < 0 {
            panic_with_error!(e, MinterError::InsufficientBankCash);
        }
        store::set_bank_cash(e, updated);
    }

    /// Counts `amount` of newly minted PLUSD against the tx / window budget.
    /// Fees count when booked, not when `stake_fee` mints them.
    fn apply_budget(e: &Env, amount: i128) {
        if store::tx_limit(e) < amount {
            panic_with_error!(e, MinterError::ExceedsTxLimit);
        }
        let cumulative = store::current_window_cumulative_mint(e);
        if cumulative + amount > store::window_limit(e) {
            panic_with_error!(e, MinterError::ExceedsWindowLimit);
        }
        store::set_last_mint_timestamp(e, e.ledger().timestamp());
        store::set_window_cumulative_mint(e, cumulative + amount);
        event::RateLimitApplied {
            timestamp: e.ledger().timestamp(),
            updated_window_cumulative_mint: cumulative + amount,
        }
        .publish(e);
    }

    /// The receiver must hold an authorized PLUSD trustline; then stakes
    /// `amount` of this contract's PLUSD for it, after the vested yield (so
    /// the new shares don't share in it). Returns the shares.
    ///
    /// The release here is the only one: with this contract as `operator`,
    /// the vault skips its own (see `ext::vault_deposit`). Every path into
    /// `ext::vault_deposit` must go through here.
    fn stake_for(e: &Env, receiver: &Address, amount: i128) -> i128 {
        if !ext::plusd_authorized(e, receiver) {
            panic_with_error!(e, MinterError::ReceiverNotAuthorized);
        }
        Self::release(e);
        ext::vault_deposit(e, amount, receiver)
    }

    /// Pulls up to `amount` from the vault and burns it, after the yield
    /// vested for it and as much of `amount` as the yield held for it can
    /// take (see `release_for_loss`). What the vault couldn't cover is
    /// burned from the PLUSD the pockets hold (the share holders' capital
    /// set aside for defaulted loans), and only what they couldn't cover
    /// either is counted in `unabsorbed_total`.
    fn absorb(e: &Env, amount: i128) {
        if amount <= 0 {
            return;
        }
        Self::release_for_loss(e, amount);
        let pulled = ext::vault_pull(e, amount);
        if !(0..=amount).contains(&pulled) {
            panic_with_error!(e, MinterError::PulledMoreThanRequested);
        }
        if pulled > 0 {
            ext::plusd_burn(e, pulled);
        }
        let shortfall = amount - pulled;
        let covered = if shortfall > 0 {
            ext::pocket_cover(e, shortfall)
        } else {
            0
        };
        if !(0..=shortfall).contains(&covered) {
            panic_with_error!(e, MinterError::CoveredMoreThanRequested);
        }
        store::set_unabsorbed_total(e, store::unabsorbed_total(e) + (shortfall - covered));
        event::LossAbsorbed {
            requested: amount,
            pulled,
            covered,
        }
        .publish(e);
    }

    /// The current epoch, and the seconds elapsed in it.
    fn epoch_now(e: &Env) -> (u64, u64) {
        let now = e.ledger().timestamp();
        (now / YIELD_EPOCH, now % YIELD_EPOCH)
    }

    /// The yield schedule brought up to now, and what that makes due for
    /// release into the vault. Stores nothing: `release` does.
    fn yield_now(e: &Env) -> (YieldSchedule, i128) {
        let (epoch, elapsed) = Self::epoch_now(e);
        let mut schedule = store::yield_schedule(e);
        let mut due = 0;
        if epoch > schedule.epoch {
            // What was vesting has finished. What was accruing vests now, or
            // has finished too if a whole epoch passed since. Nothing was
            // booked after `schedule.epoch`: `book_yield` releases first, so
            // a booking would have brought the schedule up to its own epoch.
            due += schedule.vesting - schedule.released;
            if epoch == schedule.epoch + 1 {
                schedule.vesting = schedule.accruing;
                schedule.vesting_booked = schedule.accruing_booked;
            } else {
                due += schedule.accruing;
                schedule.vesting = 0;
                schedule.vesting_booked = 0;
            }
            schedule.accruing = 0;
            schedule.accruing_booked = 0;
            schedule.released = 0;
            schedule.epoch = epoch;
        }
        let released = vested(schedule.vesting, elapsed);
        due += released - schedule.released;
        schedule.released = released;
        (schedule, due)
    }

    /// Moves into the vault the yield vested since the last release. Runs
    /// before anything that prices vault shares; before anything that takes
    /// from the vault, `release_for_loss` or `release_for_default` runs
    /// instead. Returns what it moved.
    ///
    /// A transfer of PLUSD `book_yield` minted, not a mint: minting goes
    /// through `AccessManager::execute`, and the owner-gated calls that reach
    /// here already run inside it (Soroban forbids re-entry).
    ///
    /// Transfers and emits `YieldReleased` even when nothing is due, so every
    /// release writes this contract's PLUSD balance and emits the same
    /// events. RPC simulates at the close time of the latest ledger: after a
    /// release in that ledger nothing is due at simulation, but some is a
    /// ledger later. A transaction can touch only the keys its simulation
    /// found, and its event fee may exceed the simulated one by 15% at most,
    /// so a release that wrote the balance or emitted the event only when
    /// something was due would fail every vault entry and exit simulated
    /// right after another.
    fn release(e: &Env) -> i128 {
        let (schedule, due) = Self::yield_now(e);
        Self::send_yield(e, &schedule, due)
    }

    /// Runs before a loss of `amount` is taken from the vault. Releases the
    /// vested yield, as `release` does, and moves into the vault early as
    /// much of the yield still held as the loss can take, so the loss is
    /// taken from the yield first and only the rest from the vault's share
    /// price.
    ///
    /// That yield is the share holders' as much as the vault's PLUSD is.
    /// Left here, a loss larger than the vault would fall on PLUSD outside
    /// it while the yield went on vesting to the share holders. Taken from
    /// the vault's PLUSD alone, a loss would leave the yield vesting into a
    /// vault it shrank, for whoever stakes into it next to take at the
    /// shrunken share price. Taken from the yield first, the share price
    /// moves only once no yield is left to vest.
    fn release_for_loss(e: &Env, amount: i128) {
        let (schedule, due) = Self::yield_now(e);
        let early = amount.min(schedule.held());
        Self::release_early(e, schedule, due, early);
    }

    /// Runs before `amount` is carved out of `vault` for a default.
    /// Releases the vested yield, as `release` does, and moves into the
    /// vault early the same share of the yield still held as the carve-out
    /// takes of the vault with the vested yield in it: all of it, if the
    /// carve-out takes the whole vault. Returns what was released.
    ///
    /// That yield is the share holders' as much as the vault's PLUSD is.
    /// Left here in full, a default larger than the vault would fall on
    /// PLUSD outside it while the yield went on vesting to the share
    /// holders after the default. And the share of it left would vest into
    /// a vault the default shrank, for whoever stakes into it next to take
    /// at the shrunken share price.
    ///
    /// Unlike a loss (`release_for_loss`), a default doesn't take the held
    /// yield first. The Pocket goes to the share holders at the carve-out,
    /// so a carve-out funded from the held yield could be entered just
    /// before and left just after at an unchanged share price, with a
    /// Pocket claim on yield that had yet to vest. Taken by the carve-out's
    /// share of the vault, the held yield released shrinks as such a stake
    /// grows.
    fn release_for_default(e: &Env, vault: &Address, amount: i128) -> i128 {
        let (schedule, due) = Self::yield_now(e);
        let held = schedule.held();
        let vault_assets = ext::plusd_balance(e, vault) + due;
        let early = if amount <= 0 {
            0
        } else if amount >= vault_assets {
            held
        } else {
            held * amount / vault_assets
        };
        Self::release_early(e, schedule, due, early)
    }

    /// Releases `due` (the vested yield) and about `early` (at most
    /// `schedule.held()`) of the yield still held: it shrinks every booking
    /// still held by the same share, so what is left of each vests over the
    /// rest of its epoch at its new size. Returns what was released.
    ///
    /// Whatever `early` is, writes the same entries (the schedule's fields
    /// are of fixed size) and emits the same event, so it can change
    /// between simulation and apply (see `release`).
    fn release_early(e: &Env, mut schedule: YieldSchedule, due: i128, early: i128) -> i128 {
        let held = schedule.held();
        if early > 0 {
            let (_, elapsed) = Self::epoch_now(e);
            let kept = held - early;
            schedule.accruing = schedule.accruing * kept / held;
            schedule.vesting = schedule.vesting * kept / held;
            schedule.released = vested(schedule.vesting, elapsed);
        }
        Self::send_yield(e, &schedule, due + held - schedule.held())
    }

    /// Stores `schedule` and moves `amount` of the yield held here into the
    /// vault. Returns `amount`.
    fn send_yield(e: &Env, schedule: &YieldSchedule, amount: i128) -> i128 {
        store::set_yield_schedule(e, schedule);
        ext::plusd_transfer(
            e,
            &e.current_contract_address(),
            &store::staked_plusd(e),
            amount,
        );
        event::YieldReleased { amount }.publish(e);
        amount
    }

    /// Books `amount` (already counted against the mint budget) as yield to
    /// release into the vault over the next epoch, and mints it to this
    /// contract until then. Returns the epoch it was booked in. Releases
    /// first, so `accruing` only ever holds yield booked in `schedule.epoch`.
    fn book_yield(e: &Env, amount: i128) -> u64 {
        Self::release(e);
        ext::plusd_mint(e, &e.current_contract_address(), amount);
        let mut schedule = store::yield_schedule(e);
        schedule.accruing += amount;
        schedule.accruing_booked += amount;
        store::set_yield_schedule(e, &schedule);
        event::YieldBooked {
            epoch: schedule.epoch,
            amount,
        }
        .publish(e);
        schedule.epoch
    }

    /// Takes `amount` booked in epoch `booked` back out of the schedule and
    /// burns the part of it this contract still holds. Returns the part
    /// already released into the vault (vested, or early by a loss), for
    /// the caller to `absorb`.
    ///
    /// Every amount booked in an epoch counts as vested, and as taken by
    /// losses, the same share. That is exact unless some of it was booked
    /// after a loss took part of the epoch's yield. Even then it changes
    /// only the split between what is burned here and what the caller
    /// absorbs, and the absorb takes its part from the yield still held
    /// first: either way `amount` comes out of the held yield first and
    /// out of the vault only past it.
    fn unbook_yield(e: &Env, amount: i128, booked: u64) -> i128 {
        Self::release(e);
        let (_, elapsed) = Self::epoch_now(e);
        let mut schedule = store::yield_schedule(e);
        let held = schedule.held();
        match schedule.epoch.checked_sub(booked) {
            Some(0) => Self::unbook_share(
                e,
                &mut schedule.accruing_booked,
                &mut schedule.accruing,
                amount,
            ),
            Some(1) => {
                Self::unbook_share(
                    e,
                    &mut schedule.vesting_booked,
                    &mut schedule.vesting,
                    amount,
                );
                schedule.released = vested(schedule.vesting, elapsed);
            }
            // Fully released.
            Some(2..) => {}
            None => panic_with_error!(e, MinterError::ExceedsBookedYield),
        }
        store::set_yield_schedule(e, &schedule);
        let burned = held - schedule.held();
        if burned > 0 {
            ext::plusd_burn(e, burned);
        }
        amount - burned
    }

    /// Takes `amount` out of what an epoch `booked`, and the same share out
    /// of `left`, what losses left of it.
    fn unbook_share(e: &Env, booked: &mut i128, left: &mut i128, amount: i128) {
        if amount > *booked {
            panic_with_error!(e, MinterError::ExceedsBookedYield);
        }
        if amount > 0 {
            *left = *left * (*booked - amount) / *booked;
            *booked -= amount;
        }
    }

    /// Books a repayment's `fees` (already counted against the mint budget)
    /// as pending until `FEE_DELAY` from now.
    fn book_fee(e: &Env, loan_id: u32, repayment_id: u32, fees: i128) {
        let unlocks_at = e.ledger().timestamp() + FEE_DELAY;
        store::set_pending_fee(
            e,
            loan_id,
            repayment_id,
            &PendingFee {
                amount: fees,
                unlocks_at,
            },
        );
        store::set_pending_fees(e, store::pending_fees(e) + fees);
    }

    /// Takes a repayment's pending fee off the books: staked, or dropped by a
    /// reversal.
    fn unbook_fee(e: &Env, loan_id: u32, repayment_id: u32, fee: &PendingFee) {
        store::remove_pending_fee(e, loan_id, repayment_id);
        store::set_pending_fees(e, store::pending_fees(e) - fee.amount);
    }

    fn custody(e: &Env) -> (Vec<(Address, i128)>, bool) {
        let mut custody = Vec::new(e);
        let mut read_failed = false;
        for custodian in store::custodians(e).iter() {
            let balance = ext::usdc_balance(e, &custodian).unwrap_or_else(|| {
                read_failed = true;
                0
            });
            custody.push_back((custodian, balance));
        }
        (custody, read_failed)
    }

    fn record_cash(e: &Env, kind: CashReason, delta: i128, value_date: u64, ref_hash: BytesN<32>) {
        let entry_id = store::new_cash_entry(
            e,
            &CashEntry {
                delta,
                reason: kind.clone(),
                value_date,
                ref_hash: ref_hash.clone(),
                loan_id: None,
                original: None,
                reversed: false,
            },
        );
        event::CashRecorded {
            kind,
            entry_id,
            delta,
            value_date,
            ref_hash,
        }
        .publish(e);
    }
}

#[contractimpl(contracttrait)]
impl Ownable for Minter {}

#[contractimpl(contracttrait)]
impl Pausable for Minter {
    /// Also halts sPLUSD deposits, mints, withdrawals and redemptions: each
    /// releases the vested yield through `release_yield` first.
    #[only_owner]
    fn pause(e: &Env, _caller: Address) {
        extend_instance(e);
        pausable::pause(e);
    }

    #[only_owner]
    fn unpause(e: &Env, _caller: Address) {
        extend_instance(e);
        pausable::unpause(e);
    }
}

#[contractimpl]
impl Upgradeable for Minter {
    #[only_owner]
    fn upgrade(e: &Env, new_wasm_hash: BytesN<32>, _caller: Address) {
        extend_instance(e);
        upgradeable::upgrade(e, &new_wasm_hash);
    }
}
