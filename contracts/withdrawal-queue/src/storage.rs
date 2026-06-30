use soroban_sdk::{contracttype, panic_with_error, Address, Env};
use ttl::extend_persistent;

use crate::{error::WithdrawalQueueError, RATE_ONE};

#[contracttype]
pub enum DataKey {
    Asset,
    Share,
    Custodian,
    Rate,
    TotalQueued,
    TotalClaimed,
    Queued(u128),
}

pub fn asset(e: &Env) -> Address {
    e.storage()
        .instance()
        .get(&DataKey::Asset)
        .unwrap_or_else(|| panic_with_error!(e, WithdrawalQueueError::NotInitialized))
}

pub fn share(e: &Env) -> Address {
    e.storage()
        .instance()
        .get(&DataKey::Share)
        .unwrap_or_else(|| panic_with_error!(e, WithdrawalQueueError::NotInitialized))
}

pub fn total_queued(e: &Env) -> i128 {
    e.storage()
        .instance()
        .get(&DataKey::TotalQueued)
        .unwrap_or(0)
}

pub fn total_claimed(e: &Env) -> i128 {
    e.storage()
        .instance()
        .get(&DataKey::TotalClaimed)
        .unwrap_or(0)
}

pub fn withdrawal_request_queued(e: &Env, request_id: u128) -> i128 {
    let key = DataKey::Queued(request_id);
    e.storage()
        .persistent()
        .get(&key)
        .inspect(|_| extend_persistent(e, &key))
        .unwrap_or(0)
}

pub fn custodian(e: &Env) -> Address {
    e.storage()
        .instance()
        .get(&DataKey::Custodian)
        .unwrap_or_else(|| panic_with_error!(e, WithdrawalQueueError::NotInitialized))
}

pub fn increase_total_queued(e: &Env, delta: i128) -> i128 {
    let new_total_queued = total_queued(e) + delta;
    e.storage()
        .instance()
        .set(&DataKey::TotalQueued, &new_total_queued);

    new_total_queued
}

pub fn increase_total_claimed(e: &Env, delta: i128) -> i128 {
    let new_total_claimed = total_claimed(e) + delta;
    e.storage()
        .instance()
        .set(&DataKey::TotalClaimed, &new_total_claimed);

    new_total_claimed
}

pub fn set_request_queued(e: &Env, request_id: u128, queued: i128) {
    let key = DataKey::Queued(request_id);
    e.storage().persistent().set(&key, &queued);
    extend_persistent(e, &key);
}

pub fn set_custodian(e: &Env, new_custodian: &Address) {
    e.storage()
        .instance()
        .set(&DataKey::Custodian, new_custodian);
}

pub fn rate(e: &Env) -> i128 {
    e.storage()
        .instance()
        .get(&DataKey::Rate)
        .unwrap_or(RATE_ONE)
}

pub fn set_rate(e: &Env, new_rate: &i128) {
    e.storage().instance().set(&DataKey::Rate, new_rate);
}

pub fn convert_to_assets(e: &Env, shares: i128) -> i128 {
    shares * rate(e) / RATE_ONE
}

pub fn convert_to_shares(e: &Env, assets: i128) -> i128 {
    assets * RATE_ONE / rate(e)
}
