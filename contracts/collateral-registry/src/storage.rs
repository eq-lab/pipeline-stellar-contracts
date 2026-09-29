use soroban_sdk::{contracttype, panic_with_error, Address, Env};
use ttl::extend_persistent;

use crate::error::CollateralRegistryError;
use crate::types::{Lot, Sale};

const MAX_LOTS_PER_LOAN: u32 = 32;

#[contracttype]
pub enum DataKey {
    LoanRegistry,
    /// loan_id -> next lot_id to assign (also the loan's lot count).
    NextLotId(u32),
    /// loan_id -> next sale_id to assign.
    NextSaleId(u32),
    /// loan_id -> minimum coverage, in bps. Defaults to 0.
    FloorBps(u32),
    Lot(u32, u32),
    Sale(u32, u32),
}

// ################## CONFIG ##################

pub fn loan_registry(e: &Env) -> Address {
    e.storage()
        .instance()
        .get(&DataKey::LoanRegistry)
        .unwrap_or_else(|| panic_with_error!(e, CollateralRegistryError::NotConfigured))
}

pub fn set_loan_registry(e: &Env, addr: &Address) {
    e.storage().instance().set(&DataKey::LoanRegistry, addr);
}

// ################## COUNTERS / CONFIG PER LOAN ##################
//
// Persistent, not instance: the instance is one ledger entry loaded on every
// call, and per-loan keys would grow it without bound.

fn get_u32(e: &Env, key: &DataKey) -> Option<u32> {
    e.storage()
        .persistent()
        .get(key)
        .inspect(|_| extend_persistent(e, key))
}

fn set_u32(e: &Env, key: &DataKey, value: u32) {
    e.storage().persistent().set(key, &value);
    extend_persistent(e, key);
}

pub fn next_lot_id(e: &Env, loan_id: u32) -> u32 {
    get_u32(e, &DataKey::NextLotId(loan_id)).unwrap_or(0)
}

fn set_next_lot_id(e: &Env, loan_id: u32, id: u32) {
    set_u32(e, &DataKey::NextLotId(loan_id), id);
}

/// Sale ids start at 1: the minter uses `sale_id = 0` for "not a sale".
pub fn next_sale_id(e: &Env, loan_id: u32) -> u32 {
    get_u32(e, &DataKey::NextSaleId(loan_id)).unwrap_or(1)
}

fn set_next_sale_id(e: &Env, loan_id: u32, id: u32) {
    set_u32(e, &DataKey::NextSaleId(loan_id), id);
}

pub fn floor_bps(e: &Env, loan_id: u32) -> u32 {
    get_u32(e, &DataKey::FloorBps(loan_id)).unwrap_or(0)
}

pub fn set_floor_bps(e: &Env, loan_id: u32, bps: u32) {
    set_u32(e, &DataKey::FloorBps(loan_id), bps);
}

// ################## LOTS ##################

pub fn set_lot(e: &Env, loan_id: u32, lot_id: u32, lot: &Lot) {
    let key = DataKey::Lot(loan_id, lot_id);
    e.storage().persistent().set(&key, lot);
    extend_persistent(e, &key);
}

pub fn get_lot(e: &Env, loan_id: u32, lot_id: u32) -> Lot {
    let key = DataKey::Lot(loan_id, lot_id);
    e.storage()
        .persistent()
        .get(&key)
        .inspect(|_| extend_persistent(e, &key))
        .unwrap_or_else(|| panic_with_error!(e, CollateralRegistryError::NonExistentLot))
}

pub fn ensure_lot_exists(e: &Env, loan_id: u32, lot_id: u32) {
    if lot_id >= next_lot_id(e, loan_id) {
        panic_with_error!(e, CollateralRegistryError::NonExistentLot);
    }
}

/// Assigns and reserves the next `lot_id` for `loan_id`, capping at 32 lots.
pub fn reserve_lot_id(e: &Env, loan_id: u32) -> u32 {
    let lot_id = next_lot_id(e, loan_id);
    if lot_id >= MAX_LOTS_PER_LOAN {
        panic_with_error!(e, CollateralRegistryError::TooManyLots);
    }
    set_next_lot_id(e, loan_id, lot_id + 1);
    lot_id
}

// ################## SALES ##################

pub fn set_sale(e: &Env, loan_id: u32, sale_id: u32, sale: &Sale) {
    let key = DataKey::Sale(loan_id, sale_id);
    e.storage().persistent().set(&key, sale);
    extend_persistent(e, &key);
}

/// Assigns and reserves the next `sale_id` for `loan_id`.
pub fn reserve_sale_id(e: &Env, loan_id: u32) -> u32 {
    let sale_id = next_sale_id(e, loan_id);
    set_next_sale_id(e, loan_id, sale_id + 1);
    sale_id
}
