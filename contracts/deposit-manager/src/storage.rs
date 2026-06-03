use soroban_sdk::{contracttype, panic_with_error, Address, BytesN, Env};

use crate::{error::DepositManagerError, types::request::Request};

#[contracttype]
pub enum DataKey {
    Asset,
    Share,
    Custodian,
    Verifier,
    NextRequestId,
    Request(u128),
}

pub fn asset(e: &Env) -> Address {
    e.storage()
        .instance()
        .get(&DataKey::Asset)
        .unwrap_or_else(|| panic_with_error!(e, DepositManagerError::NotInitialized))
}

pub fn share(e: &Env) -> Address {
    e.storage()
        .instance()
        .get(&DataKey::Share)
        .unwrap_or_else(|| panic_with_error!(e, DepositManagerError::NotInitialized))
}

pub fn verifier(e: &Env) -> BytesN<32> {
    e.storage()
        .instance()
        .get(&DataKey::Verifier)
        .unwrap_or_else(|| panic_with_error!(e, DepositManagerError::NotInitialized))
}

pub fn custodian(e: &Env) -> Address {
    e.storage()
        .instance()
        .get(&DataKey::Custodian)
        .unwrap_or_else(|| panic_with_error!(e, DepositManagerError::NotInitialized))
}

pub fn next_request_id(e: &Env) -> u128 {
    e.storage()
        .instance()
        .get(&DataKey::NextRequestId)
        .unwrap_or(0)
}

pub fn deposit_request(e: &Env, request_id: u128) -> Request {
    e.storage()
        .persistent()
        .get(&DataKey::Request(request_id))
        .unwrap_or_else(|| panic_with_error!(e, DepositManagerError::RequestNotFound))
}

pub fn enqueue_request(e: &Env, request: Request) -> u128 {
    let request_id = next_request_id(e);
    e.storage()
        .persistent()
        .set(&DataKey::Request(request_id), &request);
    e.storage()
        .instance()
        .set(&DataKey::NextRequestId, &(request_id + 1));

    request_id
}

pub fn set_custodian(e: &Env, new_custodian: &Address) {
    e.storage()
        .instance()
        .set(&DataKey::Custodian, &new_custodian);
}

pub fn set_verifier(e: &Env, new_verifier: &BytesN<32>) {
    e.storage()
        .instance()
        .set(&DataKey::Verifier, &new_verifier);
}
