use soroban_sdk::{contracttype, panic_with_error, Address, Env};
use ttl::extend_persistent;

use crate::error::LoanRegistryError;
use crate::types::{
    EconomicsEpoch, ImmutableLoanData, LoanStatus, MutableLoanData, RepaymentData, RepaymentTotals,
};
use crate::{MAX_RESTORE_EPOCHS, ONE, YEAR};

#[contracttype]
pub enum DataKey {
    /// The next loan ID to assign (also the count of loans drawn).
    NextLoanId,
    /// Address allowed to call the minter-gated methods.
    Minter,
    /// Address every loan NFT is minted to.
    CapitalWallet,
    /// The sPLUSD contract, called by `set_default` to carve out a loan's PLUSD.
    StakedPlusd,
    /// The Pocket contract, called by `write_down` to burn from a loan's pocket.
    Pocket,
    MaxFeeBps,
    MaxResidual,
    OutstandingTotal,
    UnabsorbedTotal,
    Immutable(u32),
    Mutable(u32),
    CumulativeRepayment(u32),
    Repayment(u32, u32),
    ReversedRepayment(u32, u32),
    Epoch(u32, u32),
    /// The epoch `record_payment` opened for a repayment, so a reversal can
    /// restore the interest its principal would have accrued since then.
    /// Written only for repayments with principal; absent for those recorded
    /// by an earlier contract version.
    RepaymentEpoch(u32, u32),
}

// ################## COUNTERS ##################

pub fn next_loan_id(e: &Env) -> u32 {
    e.storage()
        .instance()
        .get(&DataKey::NextLoanId)
        .unwrap_or(0)
}

pub fn set_next_loan_id(e: &Env, id: u32) {
    e.storage().instance().set(&DataKey::NextLoanId, &id);
}

/// Panics with [`LoanRegistryError::NonExistentLoanId`] unless `loan_id` has
/// been drawn.
pub fn ensure_loan_exists(e: &Env, loan_id: u32) {
    if loan_id >= next_loan_id(e) {
        panic_with_error!(e, LoanRegistryError::NonExistentLoanId);
    }
}

// ################## INSTANCE CONFIG ##################

/// Panics with [`LoanRegistryError::NotConfigured`] unless `set_minter` has
/// been called.
pub fn minter(e: &Env) -> Address {
    e.storage()
        .instance()
        .get(&DataKey::Minter)
        .unwrap_or_else(|| panic_with_error!(e, LoanRegistryError::NotConfigured))
}

pub fn set_minter(e: &Env, addr: &Address) {
    e.storage().instance().set(&DataKey::Minter, addr);
}

/// Panics with [`LoanRegistryError::NotConfigured`] unless
/// `set_capital_wallet` has been called.
pub fn capital_wallet(e: &Env) -> Address {
    e.storage()
        .instance()
        .get(&DataKey::CapitalWallet)
        .unwrap_or_else(|| panic_with_error!(e, LoanRegistryError::NotConfigured))
}

pub fn set_capital_wallet(e: &Env, addr: &Address) {
    e.storage().instance().set(&DataKey::CapitalWallet, addr);
}

pub fn staked_plusd(e: &Env) -> Address {
    e.storage().instance().get(&DataKey::StakedPlusd).unwrap()
}

pub fn set_staked_plusd(e: &Env, addr: &Address) {
    e.storage().instance().set(&DataKey::StakedPlusd, addr);
}

pub fn pocket(e: &Env) -> Address {
    e.storage().instance().get(&DataKey::Pocket).unwrap()
}

pub fn set_pocket(e: &Env, addr: &Address) {
    e.storage().instance().set(&DataKey::Pocket, addr);
}

pub fn max_fee_bps(e: &Env) -> u32 {
    e.storage().instance().get(&DataKey::MaxFeeBps).unwrap_or(0)
}

pub fn set_max_fee_bps(e: &Env, bps: u32) {
    e.storage().instance().set(&DataKey::MaxFeeBps, &bps);
}

pub fn max_residual(e: &Env) -> u128 {
    e.storage()
        .instance()
        .get(&DataKey::MaxResidual)
        .unwrap_or(0)
}

pub fn set_max_residual(e: &Env, amount: u128) {
    e.storage().instance().set(&DataKey::MaxResidual, &amount);
}

// ################## RUNNING SUMS ##################

pub fn outstanding_total(e: &Env) -> u128 {
    e.storage()
        .instance()
        .get(&DataKey::OutstandingTotal)
        .unwrap_or(0)
}

fn set_outstanding_total(e: &Env, v: u128) {
    e.storage().instance().set(&DataKey::OutstandingTotal, &v);
}

pub fn increase_outstanding_total(e: &Env, amount: u128) {
    set_outstanding_total(e, outstanding_total(e) + amount);
}

pub fn decrease_outstanding_total(e: &Env, amount: u128) {
    set_outstanding_total(e, outstanding_total(e) - amount);
}

pub fn unabsorbed_total(e: &Env) -> u128 {
    e.storage()
        .instance()
        .get(&DataKey::UnabsorbedTotal)
        .unwrap_or(0)
}

pub fn increase_unabsorbed_total(e: &Env, amount: u128) {
    let total = unabsorbed_total(e);
    e.storage()
        .instance()
        .set(&DataKey::UnabsorbedTotal, &(total + amount));
}

// ################## LOAN DATA ##################

pub fn set_immutable(e: &Env, loan_id: u32, data: &ImmutableLoanData) {
    let key = DataKey::Immutable(loan_id);
    e.storage().persistent().set(&key, data);
    extend_persistent(e, &key);
}

pub fn get_immutable(e: &Env, loan_id: u32) -> ImmutableLoanData {
    let key = DataKey::Immutable(loan_id);
    e.storage()
        .persistent()
        .get(&key)
        .inspect(|_| extend_persistent(e, &key))
        .unwrap_or_else(|| panic_with_error!(e, LoanRegistryError::NonExistentLoanId))
}

pub fn set_mutable(e: &Env, loan_id: u32, data: &MutableLoanData) {
    let key = DataKey::Mutable(loan_id);
    e.storage().persistent().set(&key, data);
    extend_persistent(e, &key);
}

pub fn get_mutable(e: &Env, loan_id: u32) -> MutableLoanData {
    let key = DataKey::Mutable(loan_id);
    e.storage()
        .persistent()
        .get(&key)
        .inspect(|_| extend_persistent(e, &key))
        .unwrap_or_else(|| panic_with_error!(e, LoanRegistryError::NonExistentLoanId))
}

pub fn set_cumulative_repayment(e: &Env, loan_id: u32, data: &RepaymentTotals) {
    let key = DataKey::CumulativeRepayment(loan_id);
    e.storage().persistent().set(&key, data);
    extend_persistent(e, &key);
}

/// Cumulative repayment totals for a loan, zeroed when none has been recorded.
pub fn get_cumulative_repayment(e: &Env, loan_id: u32) -> RepaymentTotals {
    let key = DataKey::CumulativeRepayment(loan_id);
    e.storage()
        .persistent()
        .get(&key)
        .inspect(|_| extend_persistent(e, &key))
        .unwrap_or_else(zero_totals)
}

pub fn set_repayment(e: &Env, loan_id: u32, repayment_id: u32, data: &RepaymentData) {
    let key = DataKey::Repayment(loan_id, repayment_id);
    e.storage().persistent().set(&key, data);
    extend_persistent(e, &key);
}

pub fn get_repayment(e: &Env, loan_id: u32, repayment_id: u32) -> RepaymentData {
    let key = DataKey::Repayment(loan_id, repayment_id);
    e.storage()
        .persistent()
        .get(&key)
        .inspect(|_| extend_persistent(e, &key))
        .unwrap_or_else(|| panic_with_error!(e, LoanRegistryError::NonExistentRepayment))
}

pub fn is_reversed(e: &Env, loan_id: u32, repayment_id: u32) -> bool {
    let key = DataKey::ReversedRepayment(loan_id, repayment_id);
    e.storage()
        .persistent()
        .get(&key)
        .inspect(|_| extend_persistent(e, &key))
        .unwrap_or(false)
}

pub fn set_reversed(e: &Env, loan_id: u32, repayment_id: u32) {
    let key = DataKey::ReversedRepayment(loan_id, repayment_id);
    e.storage().persistent().set(&key, &true);
    extend_persistent(e, &key);
}

pub fn set_repayment_epoch(e: &Env, loan_id: u32, repayment_id: u32, epoch_id: u32) {
    let key = DataKey::RepaymentEpoch(loan_id, repayment_id);
    e.storage().persistent().set(&key, &epoch_id);
    extend_persistent(e, &key);
}

pub fn repayment_epoch(e: &Env, loan_id: u32, repayment_id: u32) -> Option<u32> {
    let key = DataKey::RepaymentEpoch(loan_id, repayment_id);
    e.storage()
        .persistent()
        .get(&key)
        .inspect(|_| extend_persistent(e, &key))
}

pub fn set_epoch(e: &Env, loan_id: u32, epoch_id: u32, epoch: &EconomicsEpoch) {
    let key = DataKey::Epoch(loan_id, epoch_id);
    e.storage().persistent().set(&key, epoch);
    extend_persistent(e, &key);
}

pub fn get_epoch(e: &Env, loan_id: u32, epoch_id: u32) -> EconomicsEpoch {
    let key = DataKey::Epoch(loan_id, epoch_id);
    e.storage()
        .persistent()
        .get(&key)
        .inspect(|_| extend_persistent(e, &key))
        .unwrap_or_else(|| panic_with_error!(e, LoanRegistryError::NonExistentLoanId))
}

fn zero_totals() -> RepaymentTotals {
    RepaymentTotals {
        offtaker_received: 0,
        senior_interest: 0,
        equity_distributed: 0,
        mgmt_fee: 0,
        perf_fee: 0,
        oet_alloc: 0,
    }
}

// ################## INTEREST MATH ##################

/// The loan's outstanding balance: disbursed − repaid − written down.
pub fn outstanding(e: &Env, loan_id: u32) -> u128 {
    let m = get_mutable(e, loan_id);
    m.disbursed - m.repaid - m.written_down
}

/// Interest on `principal` over `rate_seconds` (a rate times the seconds it
/// applied, summed): `rate_seconds * principal / (YEAR * ONE)`, rounded up.
/// The borrower owes it, and rounding every piece up means splitting a period
/// into more epochs never accrues less than the period as a whole: interest
/// computed over the whole period always fits under the cap `record_payment`
/// puts on senior interest.
fn pro_rata_interest(rate_seconds: u128, principal: u128) -> u128 {
    (rate_seconds * principal).div_ceil(YEAR * ONE)
}

/// Interest accrued under `epoch`'s terms, on `outstanding`, since it took
/// effect.
fn epoch_interest(e: &Env, epoch: &EconomicsEpoch, outstanding: u128) -> u128 {
    let elapsed = u128::from(e.ledger().timestamp() - epoch.effective_from);
    pro_rata_interest(
        elapsed * u128::from(epoch.senior_interest_rate),
        outstanding,
    )
}

/// Closes the currently open epoch — capitalizing interest accrued on the
/// outstanding balance in effect immediately before this change — and opens
/// a new one effective now, carrying the same maturity/rate forward. If no
/// epoch is open yet (the loan is still `Approved`), opens epoch 0 at now
/// instead using `current_rate`/`current_maturity_timestamp`, and returns
/// `true` to signal this was the first disbursement.
///
/// Must be called before any change to `disbursed`, `repaid`, or
/// `written_down`.
pub fn advance_epoch(e: &Env, loan_id: u32) -> bool {
    let mut mutable = get_mutable(e, loan_id);
    if mutable.next_economics_epochs_id == 0 {
        set_epoch(
            e,
            loan_id,
            0,
            &EconomicsEpoch {
                accrued_interest: 0,
                effective_from: e.ledger().timestamp(),
                maturity_date: mutable.current_maturity_timestamp,
                senior_interest_rate: mutable.current_rate,
            },
        );
        mutable.next_economics_epochs_id = 1;
        set_mutable(e, loan_id, &mutable);
        true
    } else {
        let outstanding_before = mutable.disbursed - mutable.repaid - mutable.written_down;
        let prev = get_epoch(e, loan_id, mutable.open_epoch_id());
        let epoch_id = mutable.next_economics_epochs_id;
        let accrued = epoch_interest(e, &prev, outstanding_before);
        set_epoch(
            e,
            loan_id,
            epoch_id,
            &EconomicsEpoch {
                accrued_interest: prev.accrued_interest + accrued,
                effective_from: e.ledger().timestamp(),
                maturity_date: prev.maturity_date,
                senior_interest_rate: prev.senior_interest_rate,
            },
        );
        mutable.next_economics_epochs_id += 1;
        set_mutable(e, loan_id, &mutable);
        false
    }
}

/// For the reversal of `repayment_id`, which repaid `principal`: adds to the
/// open epoch's carried interest what that principal would have accrued since
/// the repayment, under each epoch's own rate, and returns it. Call after
/// [`advance_epoch`] has closed the time since on the reduced principal.
///
/// `Some(0)` without principal. `None`, restoring nothing, when the
/// repayment's epoch was not stored (an earlier contract version) or more
/// than [`MAX_RESTORE_EPOCHS`] epochs have opened since it.
pub fn restore_reversed_interest(
    e: &Env,
    loan_id: u32,
    repayment_id: u32,
    principal: u128,
) -> Option<u128> {
    if principal == 0 {
        return Some(0);
    }
    let from = repayment_epoch(e, loan_id, repayment_id)?;
    let open = get_mutable(e, loan_id).open_epoch_id();
    if open - from > MAX_RESTORE_EPOCHS {
        return None;
    }
    let mut epoch = get_epoch(e, loan_id, from);
    let mut rate_seconds = 0;
    for epoch_id in from + 1..=open {
        let next = get_epoch(e, loan_id, epoch_id);
        let elapsed = u128::from(next.effective_from - epoch.effective_from);
        rate_seconds += elapsed * u128::from(epoch.senior_interest_rate);
        epoch = next;
    }
    // `epoch` is now the open one.
    let restored = pro_rata_interest(rate_seconds, principal);
    if restored > 0 {
        epoch.accrued_interest += restored;
        set_epoch(e, loan_id, open, &epoch);
    }
    Some(restored)
}

/// Rollover / amendment: closes the open epoch under its old terms (if one
/// is open — a loan can be amended while still `Approved`, before any epoch
/// exists) and records the new rate/maturity, opening a fresh epoch only if
/// one was already open.
pub fn set_terms(e: &Env, loan_id: u32, new_rate: u32, new_maturity_timestamp: u64) {
    let mut mutable = get_mutable(e, loan_id);
    if mutable.next_economics_epochs_id > 0 {
        let outstanding_before = mutable.disbursed - mutable.repaid - mutable.written_down;
        let prev = get_epoch(e, loan_id, mutable.open_epoch_id());
        let epoch_id = mutable.next_economics_epochs_id;
        let accrued = epoch_interest(e, &prev, outstanding_before);
        set_epoch(
            e,
            loan_id,
            epoch_id,
            &EconomicsEpoch {
                accrued_interest: prev.accrued_interest + accrued,
                effective_from: e.ledger().timestamp(),
                maturity_date: new_maturity_timestamp,
                senior_interest_rate: new_rate,
            },
        );
        mutable.next_economics_epochs_id += 1;
    }
    mutable.current_rate = new_rate;
    mutable.current_maturity_timestamp = new_maturity_timestamp;
    set_mutable(e, loan_id, &mutable);
}

/// Total senior interest currently owed: gross accrued (capitalized plus the
/// open epoch's pro-rata), plus any risk-council adjustment, minus interest
/// and fees already recorded via `record_payment`. Zero while `Approved` (no
/// epoch yet) or once `Closed`.
pub fn accrued_interest(e: &Env, loan_id: u32) -> u128 {
    let mutable = get_mutable(e, loan_id);
    if mutable.next_economics_epochs_id == 0 || mutable.status == LoanStatus::Closed {
        return 0;
    }
    let epoch = get_epoch(e, loan_id, mutable.open_epoch_id());
    let outstanding = mutable.disbursed - mutable.repaid - mutable.written_down;
    let gross = epoch.accrued_interest + epoch_interest(e, &epoch, outstanding);

    let cumulative = get_cumulative_repayment(e, loan_id);
    let recorded = cumulative.senior_interest + cumulative.mgmt_fee + cumulative.perf_fee;

    let net = gross as i128 - recorded as i128 + mutable.interest_adjustment;
    if net < 0 {
        0
    } else {
        net as u128
    }
}
