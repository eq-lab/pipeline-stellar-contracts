use soroban_sdk::{contracttype, panic_with_error, Address, Env, Vec};
use ttl::extend_persistent;

use crate::error::PocketError;

/// A defaulted loan's pocket.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PocketData {
    /// The ledger `set_default` executed in; claims pay by the sPLUSD
    /// balances at its end (sPLUSD freezes them after the carve-out).
    pub snapshot_ledger: u32,
    /// sPLUSD's total supply at the snapshot; 0 if the pocket has no holders.
    pub supply_at_snapshot: i128,
    /// PLUSD still backing the loan's outstanding.
    pub held: i128,
    /// PLUSD released to the snapshot holders, cumulative.
    pub released_total: i128,
    /// PLUSD burned from `held`, cumulative: the loan's own write-downs, and
    /// this pocket's share of the losses `cover` charged to it (the vault's,
    /// or other loans' write-downs).
    pub burned_total: i128,
    /// PLUSD paid out by `claim`, cumulative.
    pub claimed_total: i128,
}

impl PocketData {
    /// Whether anyone can claim from the pocket: false if it opened with no
    /// shares outstanding.
    pub fn has_holders(&self) -> bool {
        self.supply_at_snapshot > 0
    }
}

/// The contracts allowed to call `open`, `burn`, `cover` and `release` /
/// `unrelease`.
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
    /// The loans whose pocket holds PLUSD (`held > 0`).
    Holding,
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

/// The loan's pocket, if it has one.
pub fn try_pocket(e: &Env, loan_id: u32) -> Option<PocketData> {
    let key = DataKey::Pocket(loan_id);
    e.storage()
        .persistent()
        .get(&key)
        .inspect(|_| extend_persistent(e, &key))
}

/// Panics with [`PocketError::NoPocket`] if the loan has none.
pub fn pocket(e: &Env, loan_id: u32) -> PocketData {
    try_pocket(e, loan_id).unwrap_or_else(|| panic_with_error!(e, PocketError::NoPocket))
}

/// Saves the pocket and keeps [`holding`] in step with whether it holds PLUSD.
pub fn set_pocket(e: &Env, loan_id: u32, pocket: &PocketData) {
    let key = DataKey::Pocket(loan_id);
    e.storage().persistent().set(&key, pocket);
    extend_persistent(e, &key);

    let mut holding = holding(e);
    match (holding.first_index_of(loan_id), pocket.held > 0) {
        (None, true) => holding.push_back(loan_id),
        (Some(i), false) => {
            holding.remove(i);
        }
        _ => return,
    }
    e.storage().instance().set(&DataKey::Holding, &holding);
}

/// The loans whose pocket holds PLUSD, in the order they started holding it.
/// Short: only loans in default (or cured) with PLUSD left are listed.
pub fn holding(e: &Env) -> Vec<u32> {
    e.storage()
        .instance()
        .get(&DataKey::Holding)
        .unwrap_or_else(|| Vec::new(e))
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
