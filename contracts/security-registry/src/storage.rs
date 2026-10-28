use soroban_sdk::{contracttype, panic_with_error, Address, Env, Vec};
use ttl::extend_persistent;

use crate::error::SecurityRegistryError;
use crate::types::{Lot, Record, Terms};

const MAX_OPEN_RECORDS_PER_LOAN: u32 = 32;

/// Deployments upgraded from the lot version may still hold `NextLotId`,
/// `NextSaleId`, `FloorBps`, `Lot` and `Sale` entries; nothing reads them.
#[contracttype]
pub enum DataKey {
    LoanRegistry,
    /// The last `record_id` assigned (ids start at 1).
    RecordCount,
    /// The last `lot_id` assigned (ids start at 1).
    LotCount,
    Record(u32),
    SecurityLot(u32),
    /// loan_id -> its open (not `Released` / `Enforced`) record ids.
    OpenRecords(u32),
    LoanTerms(u32),
}

// ################## CONFIG ##################

pub fn loan_registry(e: &Env) -> Address {
    e.storage()
        .instance()
        .get(&DataKey::LoanRegistry)
        .unwrap_or_else(|| panic_with_error!(e, SecurityRegistryError::NotConfigured))
}

pub fn set_loan_registry(e: &Env, addr: &Address) {
    e.storage().instance().set(&DataKey::LoanRegistry, addr);
}

// ################## COUNTERS ##################
//
// Global, so instance storage: two fixed entries.

fn next_id(e: &Env, key: &DataKey) -> u32 {
    let id = e.storage().instance().get::<_, u32>(key).unwrap_or(0) + 1;
    e.storage().instance().set(key, &id);
    id
}

/// Assigns the next `record_id`.
pub fn next_record_id(e: &Env) -> u32 {
    next_id(e, &DataKey::RecordCount)
}

/// Assigns the next `lot_id`.
pub fn next_lot_id(e: &Env) -> u32 {
    next_id(e, &DataKey::LotCount)
}

// ################## RECORDS ##################
//
// Per record / lot / loan, so persistent: per-key entries in the instance
// would grow it without bound.

fn get<V: soroban_sdk::TryFromVal<Env, soroban_sdk::Val>>(e: &Env, key: &DataKey) -> Option<V> {
    e.storage()
        .persistent()
        .get(key)
        .inspect(|_| extend_persistent(e, key))
}

fn set<V: soroban_sdk::IntoVal<Env, soroban_sdk::Val>>(e: &Env, key: &DataKey, value: &V) {
    e.storage().persistent().set(key, value);
    extend_persistent(e, key);
}

pub fn get_record(e: &Env, record_id: u32) -> Record {
    get(e, &DataKey::Record(record_id))
        .unwrap_or_else(|| panic_with_error!(e, SecurityRegistryError::NonExistentRecord))
}

pub fn set_record(e: &Env, record: &Record) {
    set(e, &DataKey::Record(record.record_id), record);
}

pub fn get_lot(e: &Env, lot_id: u32) -> Lot {
    get(e, &DataKey::SecurityLot(lot_id))
        .unwrap_or_else(|| panic_with_error!(e, SecurityRegistryError::NonExistentLot))
}

pub fn set_lot(e: &Env, lot_id: u32, lot: &Lot) {
    set(e, &DataKey::SecurityLot(lot_id), lot);
}

pub fn open_records(e: &Env, loan_id: u32) -> Vec<u32> {
    get(e, &DataKey::OpenRecords(loan_id)).unwrap_or_else(|| Vec::new(e))
}

/// Adds `record_id` to its loan's open list, capping it at 32.
pub fn open_record(e: &Env, loan_id: u32, record_id: u32) {
    let mut ids = open_records(e, loan_id);
    if ids.len() >= MAX_OPEN_RECORDS_PER_LOAN {
        panic_with_error!(e, SecurityRegistryError::TooManyRecords);
    }
    ids.push_back(record_id);
    set(e, &DataKey::OpenRecords(loan_id), &ids);
}

pub fn close_record(e: &Env, loan_id: u32, record_id: u32) {
    let mut ids = open_records(e, loan_id);
    if let Some(i) = ids.first_index_of(record_id) {
        ids.remove(i);
        set(e, &DataKey::OpenRecords(loan_id), &ids);
    }
}

// ################## TERMS ##################

pub fn terms(e: &Env, loan_id: u32) -> Option<Terms> {
    get(e, &DataKey::LoanTerms(loan_id))
}

pub fn set_terms(e: &Env, loan_id: u32, terms: &Terms) {
    set(e, &DataKey::LoanTerms(loan_id), terms);
}
