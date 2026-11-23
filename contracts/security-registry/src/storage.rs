use soroban_sdk::{contracttype, panic_with_error, Address, BytesN, Env, Vec};
use ttl::extend_persistent;

use crate::error::SecurityRegistryError;
use crate::types::{Inspection, LatestInspection, Lot, Record, Terms};

const MAX_OPEN_RECORDS_PER_LOAN: u32 = 32;
const MAX_INSPECTIONS_PER_RECORD: u32 = 64;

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
    /// The last `inspection_id` assigned (ids start at 1).
    InspectionCount,
    /// The approved inspection companies.
    Inspectors,
    Inspection(u32),
    /// record_id -> its inspection ids, oldest first.
    RecordInspections(u32),
    /// lot_id -> its latest approved inspection, `SamplingAssay` excluded.
    LotLatestInspection(u32),
    /// lot_id -> `true` once a counting record of the lot has gone under
    /// enforcement; never cleared.
    LotEnforcementStarted(u32),
    /// loan_id -> the buyer's extension consent hashes, oldest first.
    ExtensionConsents(u32),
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

pub fn inspectors(e: &Env) -> Vec<Address> {
    e.storage()
        .instance()
        .get(&DataKey::Inspectors)
        .unwrap_or_else(|| Vec::new(e))
}

pub fn set_inspectors(e: &Env, inspectors: &Vec<Address>) {
    e.storage().instance().set(&DataKey::Inspectors, inspectors);
}

// ################## COUNTERS ##################
//
// Global, so instance storage: three fixed entries.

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

/// Assigns the next `inspection_id`.
pub fn next_inspection_id(e: &Env) -> u32 {
    next_id(e, &DataKey::InspectionCount)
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

/// Whether a counting record of the lot went under enforcement: its goods are
/// being sold, or have been.
pub fn is_lot_enforcement_started(e: &Env, lot_id: u32) -> bool {
    get(e, &DataKey::LotEnforcementStarted(lot_id)).unwrap_or(false)
}

pub fn set_lot_enforcement_started(e: &Env, lot_id: u32) {
    set(e, &DataKey::LotEnforcementStarted(lot_id), &true);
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

// ################## INSPECTIONS ##################

pub fn get_inspection(e: &Env, inspection_id: u32) -> Inspection {
    get(e, &DataKey::Inspection(inspection_id))
        .unwrap_or_else(|| panic_with_error!(e, SecurityRegistryError::NonExistentInspection))
}

pub fn set_inspection(e: &Env, inspection: &Inspection) {
    set(
        e,
        &DataKey::Inspection(inspection.inspection_id),
        inspection,
    );
}

pub fn record_inspections(e: &Env, record_id: u32) -> Vec<u32> {
    get(e, &DataKey::RecordInspections(record_id)).unwrap_or_else(|| Vec::new(e))
}

/// Adds `inspection_id` to its record's list, capping it at 64.
pub fn add_record_inspection(e: &Env, record_id: u32, inspection_id: u32) {
    let mut ids = record_inspections(e, record_id);
    if ids.len() >= MAX_INSPECTIONS_PER_RECORD {
        panic_with_error!(e, SecurityRegistryError::TooManyInspections);
    }
    ids.push_back(inspection_id);
    set(e, &DataKey::RecordInspections(record_id), &ids);
}

pub fn latest_inspection(e: &Env, lot_id: u32) -> Option<LatestInspection> {
    get(e, &DataKey::LotLatestInspection(lot_id))
}

pub fn set_latest_inspection(e: &Env, lot_id: u32, latest: &LatestInspection) {
    set(e, &DataKey::LotLatestInspection(lot_id), latest);
}

// ################## EXTENSION CONSENTS ##################

pub fn extension_consents(e: &Env, loan_id: u32) -> Vec<BytesN<32>> {
    get(e, &DataKey::ExtensionConsents(loan_id)).unwrap_or_else(|| Vec::new(e))
}

pub fn add_extension_consent(e: &Env, loan_id: u32, consent_hash: &BytesN<32>) {
    let mut hashes = extension_consents(e, loan_id);
    hashes.push_back(consent_hash.clone());
    set(e, &DataKey::ExtensionConsents(loan_id), &hashes);
}
