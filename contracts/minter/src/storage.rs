use soroban_sdk::{
    contracttype, panic_with_error, Address, BytesN, Env, IntoVal, TryFromVal, Val, Vec,
};
use ttl::extend_persistent;

use crate::error::MinterError;
use crate::types::{CashEntry, PendingFee, Ramp, Repayment, WireIn, WireOut, YieldSchedule};

#[contracttype]
pub enum DataKey {
    PlUsd,
    StakedPlUsd,
    LoanRegistry,
    Treasury,
    Factory,
    Pocket,
    Usdc,
    Custodians,
    BankCash,
    InFlight,
    UnabsorbedTotal,
    NextWireInId,
    NextWireOutId,
    NextRampId,
    NextEntryId,
    TxLimit,
    WindowLimit,
    Window,
    Shift,
    LastMintTimestamp,
    WindowCumulativeMint,
    WireIn(u32),
    WireOut(u32),
    Ramp(u32),
    CashEntry(u32),
    Repayment(u32, u32),
    RefHash(BytesN<32>),
    YieldSchedule,
    /// The epoch a repayment's interest was booked in as vault yield.
    YieldEpoch(u32, u32),
    /// Fees booked but not minted yet, over all repayments.
    PendingFees,
    /// A repayment's fees not minted yet.
    PendingFee(u32, u32),
}

// ################## GENERIC HELPERS ##################

fn instance_get<T: TryFromVal<Env, Val>>(e: &Env, key: &DataKey) -> T {
    e.storage()
        .instance()
        .get(key)
        .unwrap_or_else(|| panic_with_error!(e, MinterError::NotInitialized))
}

fn instance_set<T: IntoVal<Env, Val>>(e: &Env, key: &DataKey, value: &T) {
    e.storage().instance().set(key, value);
}

fn persistent_get<T: TryFromVal<Env, Val>>(e: &Env, key: &DataKey, missing: MinterError) -> T {
    e.storage()
        .persistent()
        .get(key)
        .inspect(|_| extend_persistent(e, key))
        .unwrap_or_else(|| panic_with_error!(e, missing))
}

fn persistent_set<T: IntoVal<Env, Val>>(e: &Env, key: &DataKey, value: &T) {
    e.storage().persistent().set(key, value);
    extend_persistent(e, key);
}

fn next_id(e: &Env, key: DataKey) -> u32 {
    let id: u32 = e.storage().instance().get(&key).unwrap_or(0);
    e.storage().instance().set(&key, &(id + 1));
    id
}

// ################## CONFIG ##################

pub fn plusd(e: &Env) -> Address {
    instance_get(e, &DataKey::PlUsd)
}
pub fn set_plusd(e: &Env, v: &Address) {
    instance_set(e, &DataKey::PlUsd, v);
}
pub fn staked_plusd(e: &Env) -> Address {
    instance_get(e, &DataKey::StakedPlUsd)
}
pub fn set_staked_plusd(e: &Env, v: &Address) {
    instance_set(e, &DataKey::StakedPlUsd, v);
}
pub fn loan_registry(e: &Env) -> Address {
    instance_get(e, &DataKey::LoanRegistry)
}
pub fn set_loan_registry(e: &Env, v: &Address) {
    instance_set(e, &DataKey::LoanRegistry, v);
}
pub fn treasury(e: &Env) -> Address {
    instance_get(e, &DataKey::Treasury)
}
pub fn set_treasury(e: &Env, v: &Address) {
    instance_set(e, &DataKey::Treasury, v);
}
pub fn factory(e: &Env) -> Address {
    instance_get(e, &DataKey::Factory)
}
pub fn set_factory(e: &Env, v: &Address) {
    instance_set(e, &DataKey::Factory, v);
}
pub fn pocket(e: &Env) -> Address {
    instance_get(e, &DataKey::Pocket)
}
pub fn set_pocket(e: &Env, v: &Address) {
    instance_set(e, &DataKey::Pocket, v);
}
pub fn usdc(e: &Env) -> Address {
    instance_get(e, &DataKey::Usdc)
}
pub fn set_usdc(e: &Env, v: &Address) {
    instance_set(e, &DataKey::Usdc, v);
}
pub fn custodians(e: &Env) -> Vec<Address> {
    e.storage()
        .instance()
        .get(&DataKey::Custodians)
        .unwrap_or_else(|| Vec::new(e))
}
pub fn set_custodians(e: &Env, v: &Vec<Address>) {
    instance_set(e, &DataKey::Custodians, v);
}

// ################## BALANCES ##################

fn i128_or_zero(e: &Env, key: &DataKey) -> i128 {
    e.storage().instance().get(key).unwrap_or(0)
}

pub fn bank_cash(e: &Env) -> i128 {
    i128_or_zero(e, &DataKey::BankCash)
}
pub fn set_bank_cash(e: &Env, v: i128) {
    instance_set(e, &DataKey::BankCash, &v);
}
pub fn in_flight(e: &Env) -> i128 {
    i128_or_zero(e, &DataKey::InFlight)
}
pub fn set_in_flight(e: &Env, v: i128) {
    instance_set(e, &DataKey::InFlight, &v);
}
pub fn unabsorbed_total(e: &Env) -> i128 {
    i128_or_zero(e, &DataKey::UnabsorbedTotal)
}
pub fn set_unabsorbed_total(e: &Env, v: i128) {
    instance_set(e, &DataKey::UnabsorbedTotal, &v);
}

// ################## MINT BUDGET ##################

pub fn tx_limit(e: &Env) -> i128 {
    instance_get(e, &DataKey::TxLimit)
}
pub fn set_tx_limit(e: &Env, v: i128) {
    instance_set(e, &DataKey::TxLimit, &v);
}
pub fn window_limit(e: &Env) -> i128 {
    instance_get(e, &DataKey::WindowLimit)
}
pub fn set_window_limit(e: &Env, v: i128) {
    instance_set(e, &DataKey::WindowLimit, &v);
}
pub fn window(e: &Env) -> u64 {
    instance_get(e, &DataKey::Window)
}
pub fn set_window(e: &Env, v: u64) {
    instance_set(e, &DataKey::Window, &v);
}
pub fn shift(e: &Env) -> u64 {
    e.storage().instance().get(&DataKey::Shift).unwrap_or(0)
}
pub fn set_shift(e: &Env, v: u64) {
    instance_set(e, &DataKey::Shift, &v);
}
pub fn last_mint_timestamp(e: &Env) -> u64 {
    e.storage()
        .instance()
        .get(&DataKey::LastMintTimestamp)
        .unwrap_or(0)
}
pub fn set_last_mint_timestamp(e: &Env, v: u64) {
    instance_set(e, &DataKey::LastMintTimestamp, &v);
}
pub fn window_cumulative_mint(e: &Env) -> i128 {
    i128_or_zero(e, &DataKey::WindowCumulativeMint)
}
pub fn set_window_cumulative_mint(e: &Env, v: i128) {
    instance_set(e, &DataKey::WindowCumulativeMint, &v);
}

/// The cumulative mint of the *current* window (zero once the window rolled).
pub fn current_window_cumulative_mint(e: &Env) -> i128 {
    let (window, shift) = (window(e), shift(e));
    let now = e.ledger().timestamp();
    if (now + shift) / window == (last_mint_timestamp(e) + shift) / window {
        window_cumulative_mint(e)
    } else {
        0
    }
}

// ################## YIELD ##################

pub fn yield_schedule(e: &Env) -> YieldSchedule {
    e.storage()
        .instance()
        .get(&DataKey::YieldSchedule)
        .unwrap_or(YieldSchedule {
            epoch: 0,
            accruing: 0,
            vesting: 0,
            released: 0,
            accruing_booked: 0,
            vesting_booked: 0,
        })
}
pub fn set_yield_schedule(e: &Env, v: &YieldSchedule) {
    instance_set(e, &DataKey::YieldSchedule, v);
}

/// `None` for a repayment whose interest was not booked as vault yield: one
/// paid to the Pocket, or one recorded before vesting existed (minted to the
/// vault in full at once).
pub fn yield_epoch(e: &Env, loan_id: u32, repayment_id: u32) -> Option<u64> {
    let key = DataKey::YieldEpoch(loan_id, repayment_id);
    e.storage()
        .persistent()
        .get(&key)
        .inspect(|_| extend_persistent(e, &key))
}
pub fn set_yield_epoch(e: &Env, loan_id: u32, repayment_id: u32, epoch: u64) {
    persistent_set(e, &DataKey::YieldEpoch(loan_id, repayment_id), &epoch);
}

// ################## FEES ##################

pub fn pending_fees(e: &Env) -> i128 {
    i128_or_zero(e, &DataKey::PendingFees)
}
pub fn set_pending_fees(e: &Env, v: i128) {
    instance_set(e, &DataKey::PendingFees, &v);
}

/// `None` once staked or reversed, for a repayment without fees, and for one
/// recorded before fees were delayed (staked at once).
pub fn pending_fee(e: &Env, loan_id: u32, repayment_id: u32) -> Option<PendingFee> {
    let key = DataKey::PendingFee(loan_id, repayment_id);
    e.storage()
        .persistent()
        .get(&key)
        .inspect(|_| extend_persistent(e, &key))
}
pub fn set_pending_fee(e: &Env, loan_id: u32, repayment_id: u32, v: &PendingFee) {
    persistent_set(e, &DataKey::PendingFee(loan_id, repayment_id), v);
}
pub fn remove_pending_fee(e: &Env, loan_id: u32, repayment_id: u32) {
    e.storage()
        .persistent()
        .remove(&DataKey::PendingFee(loan_id, repayment_id));
}

// ################## RECORDS ##################

pub fn new_wire_in(e: &Env, v: &WireIn) -> u32 {
    let id = next_id(e, DataKey::NextWireInId);
    persistent_set(e, &DataKey::WireIn(id), v);
    id
}
pub fn set_wire_in(e: &Env, id: u32, v: &WireIn) {
    persistent_set(e, &DataKey::WireIn(id), v);
}
pub fn wire_in(e: &Env, id: u32) -> WireIn {
    persistent_get(e, &DataKey::WireIn(id), MinterError::NonExistentWireIn)
}

pub fn new_wire_out(e: &Env, v: &WireOut) -> u32 {
    let id = next_id(e, DataKey::NextWireOutId);
    persistent_set(e, &DataKey::WireOut(id), v);
    id
}
pub fn set_wire_out(e: &Env, id: u32, v: &WireOut) {
    persistent_set(e, &DataKey::WireOut(id), v);
}
pub fn wire_out(e: &Env, id: u32) -> WireOut {
    persistent_get(e, &DataKey::WireOut(id), MinterError::NonExistentWireOut)
}

pub fn new_ramp(e: &Env, v: &Ramp) -> u32 {
    let id = next_id(e, DataKey::NextRampId);
    persistent_set(e, &DataKey::Ramp(id), v);
    id
}
pub fn set_ramp(e: &Env, id: u32, v: &Ramp) {
    persistent_set(e, &DataKey::Ramp(id), v);
}
pub fn ramp(e: &Env, id: u32) -> Ramp {
    persistent_get(e, &DataKey::Ramp(id), MinterError::NonExistentRamp)
}

pub fn new_cash_entry(e: &Env, v: &CashEntry) -> u32 {
    let id = next_id(e, DataKey::NextEntryId);
    persistent_set(e, &DataKey::CashEntry(id), v);
    id
}
pub fn set_cash_entry(e: &Env, id: u32, v: &CashEntry) {
    persistent_set(e, &DataKey::CashEntry(id), v);
}
pub fn cash_entry(e: &Env, id: u32) -> CashEntry {
    persistent_get(
        e,
        &DataKey::CashEntry(id),
        MinterError::NonExistentCashEntry,
    )
}

pub fn set_repayment(e: &Env, loan_id: u32, repayment_id: u32, v: &Repayment) {
    persistent_set(e, &DataKey::Repayment(loan_id, repayment_id), v);
}
pub fn repayment(e: &Env, loan_id: u32, repayment_id: u32) -> Repayment {
    persistent_get(
        e,
        &DataKey::Repayment(loan_id, repayment_id),
        MinterError::NonExistentRepayment,
    )
}

pub fn ref_seen(e: &Env, hash: &BytesN<32>) -> bool {
    let key = DataKey::RefHash(hash.clone());
    let seen = e.storage().persistent().has(&key);
    if seen {
        extend_persistent(e, &key);
    }
    seen
}
pub fn mark_ref(e: &Env, hash: &BytesN<32>) {
    persistent_set(e, &DataKey::RefHash(hash.clone()), &true);
}
