use soroban_sdk::{contracttype, panic_with_error, Address, Env, Vec};
use ttl::extend_persistent;

use crate::error::StakedPlusdError;

/// A holder's share balance at carve-out number `carve_out`: what it held
/// when its first share change after that carve-out began.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub carve_out: u32,
    pub balance: i128,
}

/// The contracts allowed to call `carve_out` and `pull`, the minter every
/// vault entry and exit releases the vested yield through, and the pocket
/// `carve_out` pays into.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reporters {
    pub loan_registry: Address,
    pub minter: Address,
    pub pocket: Address,
}

#[contracttype]
pub enum DataKey {
    Reporters,
    /// The ledgers with a carve-out, ascending, each once. Carve-outs are
    /// numbered from 1: number n is the one at index n - 1. Only
    /// `latest_carve_out` and `carve_out_in` translate between the two.
    CarveOutLedgers,
    /// A holder's snapshots, ascending by carve-out.
    HolderSnapshots(Address),
}

// ################## REPORTERS ##################

pub fn reporters(e: &Env) -> Reporters {
    try_reporters(e).unwrap_or_else(|| panic_with_error!(e, StakedPlusdError::NotConfigured))
}

/// The reporters, or `None` before `set_reporters`.
pub fn try_reporters(e: &Env) -> Option<Reporters> {
    e.storage().instance().get(&DataKey::Reporters)
}

pub fn set_reporters(e: &Env, reporters: &Reporters) {
    e.storage().instance().set(&DataKey::Reporters, reporters);
}

// ################## SNAPSHOTS ##################
//
// A pocket reads share balances only at the ledger of its carve-out, so the
// vault keeps one balance per holder per carve-out, not a history.
//
// The keys a share operation touches must not depend on what other accounts
// did since its transaction was simulated: a transaction can only touch the
// keys its simulation found, and fails otherwise. That failure leaves the
// holder's signed auth entry unused, so it can be run again after the holder
// signs the payment a second time. So a holder's snapshots share one entry
// keyed by the holder, and what is appended to it depends only on the
// carve-out count, which only `carve_out` moves. Another account's share
// move can append the current carve-out first, but then the operation finds
// it there and writes nothing.

fn carve_out_ledgers(e: &Env) -> Vec<u32> {
    e.storage()
        .instance()
        .get(&DataKey::CarveOutLedgers)
        .unwrap_or_else(|| Vec::new(e))
}

/// The latest carve-out, as `(number, ledger)`; `None` before the first.
pub fn latest_carve_out(e: &Env) -> Option<(u32, u32)> {
    let ledgers = carve_out_ledgers(e);
    ledgers.last().map(|ledger| (ledgers.len(), ledger))
}

/// The number of the carve-out in `ledger`, if it had one.
fn carve_out_in(e: &Env, ledger: u32) -> Option<u32> {
    carve_out_ledgers(e)
        .binary_search(ledger)
        .ok()
        .map(|index| index + 1)
}

/// Records a carve-out in `ledger`. Several in one ledger count as one:
/// share balances can't change between them.
pub fn add_carve_out(e: &Env, ledger: u32) {
    let mut ledgers = carve_out_ledgers(e);
    if ledgers.last() != Some(ledger) {
        ledgers.push_back(ledger);
        e.storage()
            .instance()
            .set(&DataKey::CarveOutLedgers, &ledgers);
    }
}

fn snapshots(e: &Env, holder: &Address) -> Vec<Snapshot> {
    let key = DataKey::HolderSnapshots(holder.clone());
    e.storage()
        .persistent()
        .get(&key)
        .inspect(|_| extend_persistent(e, &key))
        .unwrap_or_else(|| Vec::new(e))
}

/// Records `before` as `holder`'s balance at `carve_out`, the latest
/// carve-out, unless its balance already changed since then.
pub fn snapshot_holder(e: &Env, holder: &Address, carve_out: u32, before: i128) {
    let mut snapshots = snapshots(e, holder);
    if snapshots.last().is_some_and(|s| s.carve_out == carve_out) {
        return;
    }
    snapshots.push_back(Snapshot {
        carve_out,
        balance: before,
    });
    let key = DataKey::HolderSnapshots(holder.clone());
    e.storage().persistent().set(&key, &snapshots);
    extend_persistent(e, &key);
}

/// `holder`'s balance at the end of `ledger`, which must have a carve-out,
/// `current` being its balance now. With no snapshot at that carve-out, the
/// holder's balance did not change until the next one it has, or until now.
pub fn holder_at(e: &Env, holder: &Address, ledger: u32, current: i128) -> i128 {
    let carve_out = carve_out_in(e, ledger)
        .unwrap_or_else(|| panic_with_error!(e, StakedPlusdError::NotCarveOutLedger));
    snapshots(e, holder)
        .iter()
        .find(|s| s.carve_out >= carve_out)
        .map_or(current, |s| s.balance)
}
