use soroban_sdk::{contracttype, panic_with_error, Address, Env};
use ttl::extend_persistent;

use crate::error::StakedPlusdError;

/// A share balance (of one holder, or the total supply) as of the end of
/// `ledger`.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkpoint {
    pub ledger: u32,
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
    /// Ledger of the last `carve_out`.
    CarveLedger,
    /// Number of checkpoints written for a holder.
    HolderCount(Address),
    HolderCheckpoint(Address, u32),
    SupplyCount,
    SupplyCheckpoint(u32),
}

// ################## REPORTERS ##################

pub fn reporters(e: &Env) -> Reporters {
    e.storage()
        .instance()
        .get(&DataKey::Reporters)
        .unwrap_or_else(|| panic_with_error!(e, StakedPlusdError::NotConfigured))
}

pub fn set_reporters(e: &Env, reporters: &Reporters) {
    e.storage().instance().set(&DataKey::Reporters, reporters);
}

// ################## CARVE-OUT ##################

pub fn carve_ledger(e: &Env) -> Option<u32> {
    e.storage().instance().get(&DataKey::CarveLedger)
}

pub fn set_carve_ledger(e: &Env, ledger: u32) {
    e.storage().instance().set(&DataKey::CarveLedger, &ledger);
}

// ################## CHECKPOINTS ##################
//
// Checkpoints are persistent, append-only and never deleted. The first one
// written for a series seeds it with the balance it had before the change,
// at ledger 0, so balances that predate this upgrade read back correctly.

fn count(e: &Env, key: &DataKey) -> u32 {
    e.storage()
        .persistent()
        .get(key)
        .inspect(|_| extend_persistent(e, key))
        .unwrap_or(0)
}

fn get(e: &Env, key: &DataKey) -> Checkpoint {
    let checkpoint = e.storage().persistent().get(key).unwrap();
    extend_persistent(e, key);
    checkpoint
}

fn put(e: &Env, key: &DataKey, checkpoint: &Checkpoint) {
    e.storage().persistent().set(key, checkpoint);
    extend_persistent(e, key);
}

/// Appends `{now, after}` to a series (or overwrites the last checkpoint if it
/// is from this ledger), seeding an empty series with `{0, before}`.
fn write(e: &Env, count_key: DataKey, item: impl Fn(u32) -> DataKey, before: i128, after: i128) {
    let ledger = e.ledger().sequence();
    let mut n = count(e, &count_key);
    if n == 0 && before != 0 {
        put(
            e,
            &item(0),
            &Checkpoint {
                ledger: 0,
                balance: before,
            },
        );
        n = 1;
    }
    if n > 0 && get(e, &item(n - 1)).ledger == ledger {
        n -= 1;
    }
    put(
        e,
        &item(n),
        &Checkpoint {
            ledger,
            balance: after,
        },
    );
    e.storage().persistent().set(&count_key, &(n + 1));
    extend_persistent(e, &count_key);
}

/// The balance of the last checkpoint at or before `ledger`; 0 if none.
/// `fallback` is the current value, returned for a series that was never
/// written (it has not changed since before this upgrade).
fn read(
    e: &Env,
    count_key: DataKey,
    item: impl Fn(u32) -> DataKey,
    ledger: u32,
    fallback: i128,
) -> i128 {
    let n = count(e, &count_key);
    if n == 0 {
        return fallback;
    }
    // Binary search for the first checkpoint after `ledger`.
    let (mut lo, mut hi) = (0u32, n);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if get(e, &item(mid)).ledger <= ledger {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    if lo == 0 {
        0
    } else {
        get(e, &item(lo - 1)).balance
    }
}

pub fn write_holder(e: &Env, holder: &Address, before: i128, after: i128) {
    write(
        e,
        DataKey::HolderCount(holder.clone()),
        |i| DataKey::HolderCheckpoint(holder.clone(), i),
        before,
        after,
    );
}

pub fn write_supply(e: &Env, before: i128, after: i128) {
    write(
        e,
        DataKey::SupplyCount,
        DataKey::SupplyCheckpoint,
        before,
        after,
    );
}

pub fn holder_at(e: &Env, holder: &Address, ledger: u32, current: i128) -> i128 {
    read(
        e,
        DataKey::HolderCount(holder.clone()),
        |i| DataKey::HolderCheckpoint(holder.clone(), i),
        ledger,
        current,
    )
}

pub fn supply_at(e: &Env, ledger: u32, current: i128) -> i128 {
    read(
        e,
        DataKey::SupplyCount,
        DataKey::SupplyCheckpoint,
        ledger,
        current,
    )
}
