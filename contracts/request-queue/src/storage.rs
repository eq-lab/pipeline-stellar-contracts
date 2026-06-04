use soroban_sdk::{contracttype, panic_with_error, BytesN, Env};

use crate::{error::RequestQueueError, types::Request};

#[contracttype]
pub enum DataKey {
    Verifier,
    NextRequestId,
    Request(u128),
}

pub fn verifier(e: &Env) -> BytesN<32> {
    e.storage()
        .instance()
        .get(&DataKey::Verifier)
        .unwrap_or_else(|| panic_with_error!(e, RequestQueueError::NotInitialized))
}

pub fn set_verifier(e: &Env, new_verifier: &BytesN<32>) {
    e.storage().instance().set(&DataKey::Verifier, new_verifier);
}

pub fn next_request_id(e: &Env) -> u128 {
    e.storage()
        .instance()
        .get(&DataKey::NextRequestId)
        .unwrap_or(0)
}

pub fn get_request(e: &Env, request_id: u128) -> Request {
    e.storage()
        .persistent()
        .get(&DataKey::Request(request_id))
        .unwrap_or_else(|| panic_with_error!(e, RequestQueueError::RequestNotFound))
}

pub(crate) fn save_request(e: &Env, request_id: u128, request: &Request) {
    e.storage()
        .persistent()
        .set(&DataKey::Request(request_id), request);
}

pub(crate) fn set_next_request_id(e: &Env, next: u128) {
    e.storage().instance().set(&DataKey::NextRequestId, &next);
}
