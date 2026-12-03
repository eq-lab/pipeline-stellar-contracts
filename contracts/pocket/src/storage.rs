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
    /// PLUSD of principal the loan has repaid, not released to the holders
    /// yet: younger defaults' uncovered parts may still need it, through
    /// `cover` (see `Pocket::exposure`). `settle` releases what they no
    /// longer need.
    pub reserved: i128,
    /// PLUSD released to the snapshot holders, cumulative: principal and
    /// recovery interest.
    pub released_total: i128,
    /// The principal part of `released_total`.
    pub released_principal: i128,
    /// PLUSD burned from `held` and `reserved`, cumulative: the loan's own
    /// write-downs, and this pocket's share of the losses `cover` charged to
    /// it (the vault's, or other loans' write-downs).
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

    /// PLUSD `cover` can burn from the pocket.
    pub fn coverable(&self) -> i128 {
        self.held + self.reserved
    }
}

/// A carved-out loan not yet closed: its write-down may still reach the
/// pockets opened before or with its own.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CarvedOutLoan {
    pub loan_id: u32,
    /// Its pocket's `snapshot_ledger`.
    pub snapshot_ledger: u32,
    /// Its pocket's `held`, kept in step by `set_pocket`: the loan's
    /// outstanding beyond it is uncovered.
    pub held: i128,
}

/// The contracts allowed to call `open`, `burn`, `cover` and `release` /
/// `unrelease`. The loan registry also reports the loans' outstanding and
/// status.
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
    /// The loans whose pocket holds PLUSD (`held + reserved > 0`).
    Holding,
    /// The carved-out loans not yet closed: [`CarvedOutLoan`]s.
    CarvedOut,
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

/// Saves the pocket, keeps [`holding`] in step with whether it holds PLUSD
/// and [`carved_out`] with its `held`. Writes the instance only if either
/// changed.
pub fn set_pocket(e: &Env, loan_id: u32, pocket: &PocketData) {
    save_pocket(e, loan_id, pocket, false);
}

/// [`set_pocket`], writing the instance even if neither list changed: for a
/// call whose footprint must not depend on it.
pub fn set_pocket_writing_instance(e: &Env, loan_id: u32, pocket: &PocketData) {
    save_pocket(e, loan_id, pocket, true);
}

fn save_pocket(e: &Env, loan_id: u32, pocket: &PocketData, write_instance: bool) {
    let key = DataKey::Pocket(loan_id);
    e.storage().persistent().set(&key, pocket);
    extend_persistent(e, &key);

    let mut holding = holding(e);
    let holding_changed = match (holding.first_index_of(loan_id), pocket.coverable() > 0) {
        (None, true) => {
            holding.push_back(loan_id);
            true
        }
        (Some(i), false) => {
            holding.remove(i);
            true
        }
        _ => false,
    };
    if holding_changed {
        e.storage().instance().set(&DataKey::Holding, &holding);
    }

    let mut list = carved_out(e);
    let mut list_changed = false;
    if let Some(i) = index_of(&list, loan_id) {
        let mut loan = list.get_unchecked(i);
        if loan.held != pocket.held {
            loan.held = pocket.held;
            list.set(i, loan);
            list_changed = true;
        }
    }
    // The instance's keys share one ledger entry: writing any writes it.
    if list_changed || write_instance {
        set_carved_out(e, &list);
    }
}

/// The loans whose pocket holds PLUSD, in the order they started holding it.
/// Short: only loans in default (or cured) with PLUSD left are listed.
pub fn holding(e: &Env) -> Vec<u32> {
    e.storage()
        .instance()
        .get(&DataKey::Holding)
        .unwrap_or_else(|| Vec::new(e))
}

/// The carved-out loans not yet closed, in snapshot order. Short: only loans
/// in default (or cured) that are not closed yet are listed.
pub fn carved_out(e: &Env) -> Vec<CarvedOutLoan> {
    e.storage()
        .instance()
        .get(&DataKey::CarvedOut)
        .unwrap_or_else(|| Vec::new(e))
}

pub fn set_carved_out(e: &Env, list: &Vec<CarvedOutLoan>) {
    e.storage().instance().set(&DataKey::CarvedOut, list);
}

/// Lists the loan's pocket, last; a reopened pocket moves.
pub fn add_carved_out(e: &Env, loan_id: u32, snapshot_ledger: u32, held: i128) {
    let mut list = carved_out(e);
    if let Some(i) = index_of(&list, loan_id) {
        list.remove(i);
    }
    list.push_back(CarvedOutLoan {
        loan_id,
        snapshot_ledger,
        held,
    });
    set_carved_out(e, &list);
}

fn index_of(list: &Vec<CarvedOutLoan>, loan_id: u32) -> Option<u32> {
    list.iter()
        .position(|loan| loan.loan_id == loan_id)
        .map(|i| i as u32)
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
