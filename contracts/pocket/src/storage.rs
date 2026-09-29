use soroban_sdk::{contracttype, panic_with_error, Address, Env};
use ttl::extend_persistent;

use crate::error::PocketError;

/// A defaulted loan's pocket.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PocketData {
    /// The ledger `set_default` executed in; claims pay by the sPLUSD
    /// balances at its end (sPLUSD freezes them after the carve-out).
    pub snapshot_ledger: u32,
    pub supply_at_snapshot: i128,
    /// PLUSD still backing the loan's outstanding.
    pub held: i128,
    /// PLUSD released to the snapshot holders, cumulative.
    pub released_total: i128,
    /// PLUSD burned by write-downs, cumulative.
    pub burned_total: i128,
    /// PLUSD paid out by `claim`, cumulative.
    pub claimed_total: i128,
}

/// The contracts allowed to call `open`, `burn` and `release` / `unrelease`.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reporters {
    pub staked_plusd: Address,
    pub loan_registry: Address,
    pub minter: Address,
}

#[contracttype]
pub enum DataKey {
    Reporters,
    Plusd,
    Pocket(u32),
    Claimed(u32, Address),
}

pub fn reporters(e: &Env) -> Reporters {
    e.storage().instance().get(&DataKey::Reporters).unwrap()
}

pub fn set_reporters(e: &Env, reporters: &Reporters) {
    e.storage().instance().set(&DataKey::Reporters, reporters);
}

pub fn plusd(e: &Env) -> Address {
    e.storage().instance().get(&DataKey::Plusd).unwrap()
}

pub fn set_plusd(e: &Env, plusd: &Address) {
    e.storage().instance().set(&DataKey::Plusd, plusd);
}

pub fn has_pocket(e: &Env, loan_id: u32) -> bool {
    e.storage().persistent().has(&DataKey::Pocket(loan_id))
}

/// Panics with [`PocketError::NoPocket`] if the loan has none.
pub fn pocket(e: &Env, loan_id: u32) -> PocketData {
    let key = DataKey::Pocket(loan_id);
    e.storage()
        .persistent()
        .get(&key)
        .inspect(|_| extend_persistent(e, &key))
        .unwrap_or_else(|| panic_with_error!(e, PocketError::NoPocket))
}

pub fn set_pocket(e: &Env, loan_id: u32, pocket: &PocketData) {
    let key = DataKey::Pocket(loan_id);
    e.storage().persistent().set(&key, pocket);
    extend_persistent(e, &key);
}

pub fn claimed(e: &Env, loan_id: u32, holder: &Address) -> i128 {
    let key = DataKey::Claimed(loan_id, holder.clone());
    e.storage()
        .persistent()
        .get(&key)
        .inspect(|_| extend_persistent(e, &key))
        .unwrap_or(0)
}

pub fn set_claimed(e: &Env, loan_id: u32, holder: &Address, amount: i128) {
    let key = DataKey::Claimed(loan_id, holder.clone());
    e.storage().persistent().set(&key, &amount);
    extend_persistent(e, &key);
}
