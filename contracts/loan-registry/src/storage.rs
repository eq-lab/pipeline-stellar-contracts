use soroban_sdk::{contracttype, panic_with_error, Address, Env};
use ttl::extend_persistent;

use crate::error::LoanRegistryError;
use crate::types::{EconomicsEpoch, ImmutableLoanData, MutableLoanData, RepaymentData};
use crate::{ONE, YEAR};

#[contracttype]
pub enum DataKey {
    /// The next loan ID to assign (also the count of loans drawn).
    NextLoanId,
    /// Address allowed to call `consume_yield`.
    YieldMinter,
    Immutable(u32),
    Mutable(u32),
    CumulativeRepayment(u32),
    Repayment(u32, u32),
    Minted(u32, u32),
    Epoch(u32, u32),
}

// ################## COUNTERS ##################

pub fn next_loan_id(e: &Env) -> u32 {
    e.storage()
        .instance()
        .get(&DataKey::NextLoanId)
        .unwrap_or(0)
}

pub fn set_yield_minter(e: &Env, addr: &Address) {
    e.storage().instance().set(&DataKey::YieldMinter, addr);
}

pub fn yield_minter(e: &Env) -> Option<Address> {
    e.storage().instance().get(&DataKey::YieldMinter)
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

pub fn set_cumulative_repayment(e: &Env, loan_id: u32, data: &RepaymentData) {
    let key = DataKey::CumulativeRepayment(loan_id);
    e.storage().persistent().set(&key, data);
    extend_persistent(e, &key);
}

/// Cumulative repayment totals for a loan, zeroed when none has been recorded.
pub fn get_cumulative_repayment(e: &Env, loan_id: u32) -> RepaymentData {
    let key = DataKey::CumulativeRepayment(loan_id);
    e.storage()
        .persistent()
        .get(&key)
        .inspect(|_| extend_persistent(e, &key))
        .unwrap_or_else(zero_repayment)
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

pub fn is_minted(e: &Env, loan_id: u32, repayment_id: u32) -> bool {
    let key = DataKey::Minted(loan_id, repayment_id);
    e.storage()
        .persistent()
        .get(&key)
        .inspect(|_| extend_persistent(e, &key))
        .unwrap_or(false)
}

pub fn set_minted(e: &Env, loan_id: u32, repayment_id: u32) {
    let key = DataKey::Minted(loan_id, repayment_id);
    e.storage().persistent().set(&key, &true);
    extend_persistent(e, &key);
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

pub fn zero_repayment() -> RepaymentData {
    RepaymentData {
        offtaker_received: 0,
        senior_principal_repaid: 0,
        senior_interest: 0,
        equity_distributed: 0,
        mgmt_fee: 0,
        perf_fee: 0,
        oet_alloc: 0,
    }
}

// ################## INTEREST MATH ##################

/// Interest factor (ONE-scaled) accrued under the latest epoch's terms since it
/// took effect, capped at the epoch's own maturity: `(min(now, maturity) -
/// effective_from) * rate / YEAR`. A loan past its maturity without a rollover
/// stops accruing; a post-maturity epoch (e.g. opened by a payment recorded
/// after maturity) has `effective_from > maturity` and contributes zero via the
/// saturating subtraction.
fn last_epoch_interest_factor(e: &Env, loan_id: u32) -> u128 {
    let mutable = get_mutable(e, loan_id);
    let epoch = get_epoch(e, loan_id, mutable.next_economics_epochs_id - 1);
    let end = e.ledger().timestamp().min(epoch.maturity_date);
    let elapsed = u128::from(end.saturating_sub(epoch.effective_from));
    elapsed * u128::from(epoch.senior_interest_rate) / YEAR
}

/// Closes the current epoch — capitalizing the interest accrued under it onto
/// the running `accrued_interest` total — and opens a new one starting at
/// `effective_from` with the given terms. Payments and amendments pass `now`;
/// a rollover passes the prior epoch's maturity so accrual resumes from there
/// (covering the overdue gap at the new rate), matching the off-chain economics
/// reference.
pub fn append_economics_epoch(
    e: &Env,
    loan_id: u32,
    effective_from: u64,
    maturity_date: u64,
    senior_interest_rate: u32,
) {
    let factor = last_epoch_interest_factor(e, loan_id);
    let immutable = get_immutable(e, loan_id);
    let cumulative = get_cumulative_repayment(e, loan_id);
    let outstanding = immutable.original_senior_tranche - cumulative.senior_principal_repaid;
    let last_epoch_interest = factor * outstanding / ONE;

    let mut mutable = get_mutable(e, loan_id);
    let epoch_id = mutable.next_economics_epochs_id;
    let prev_accrued = get_epoch(e, loan_id, epoch_id - 1).accrued_interest;

    set_epoch(
        e,
        loan_id,
        epoch_id,
        &EconomicsEpoch {
            accrued_interest: prev_accrued + last_epoch_interest,
            effective_from,
            maturity_date,
            senior_interest_rate,
        },
    );

    mutable.next_economics_epochs_id += 1;
    set_mutable(e, loan_id, &mutable);
}

/// Maximum senior interest currently chargeable: total accrued (capitalized
/// plus the open epoch's pro-rata) minus interest already paid.
pub fn calculate_max_interest(e: &Env, loan_id: u32) -> u128 {
    let immutable = get_immutable(e, loan_id);
    let mutable = get_mutable(e, loan_id);
    let cumulative = get_cumulative_repayment(e, loan_id);
    let epoch = get_epoch(e, loan_id, mutable.next_economics_epochs_id - 1);

    let factor = last_epoch_interest_factor(e, loan_id);
    let outstanding = immutable.original_senior_tranche - cumulative.senior_principal_repaid;
    let last_epoch_interest = factor * outstanding / ONE;

    epoch.accrued_interest + last_epoch_interest - cumulative.senior_interest
}
