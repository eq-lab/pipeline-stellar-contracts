#![no_std]
use soroban_sdk::{
    contract, contractimpl, panic_with_error,
    token::{StellarAssetClient, TokenClient},
    Address, BytesN, Env, Symbol, Vec,
};
use stellar_access::access_control::{self as access_control, AccessControl};
use stellar_contract_utils::{
    pausable::{self as pausable, Pausable},
    upgradeable::{self as upgradeable, Upgradeable},
};
use stellar_macros::{only_role, when_not_paused};

use request_queue::{self, Request, RequestQueue};

use crate::{
    event::{CustodianSet, VerifierSet, WithdrawalRequested},
    storage::{
        asset, custodian, increase_total_claimed, increase_total_queued, set_custodian,
        set_request_queued, share, total_claimed, total_queued, withdrawal_request_queued, DataKey,
    },
};

pub use crate::error::WithdrawalQueueError;

mod error;
mod event;
mod storage;

fn admin_role(e: &Env) -> Symbol {
    Symbol::new(e, "WithdrawalQueueAdmin")
}

#[contract]
pub struct WithdrawalQueue;

#[contractimpl]
impl WithdrawalQueue {
    pub fn __constructor(
        e: &Env,
        admin: Address,
        asset: Address,
        share: Address,
        custodian: Address,
        verifier: BytesN<32>,
    ) {
        e.storage().instance().set(&DataKey::Asset, &asset);
        e.storage().instance().set(&DataKey::Share, &share);
        e.storage().instance().set(&DataKey::Custodian, &custodian);

        request_queue::set_verifier(e, &verifier);

        access_control::set_admin(e, &admin);
        access_control::grant_role_no_auth(e, &admin, &admin_role(e), &admin);
    }

    pub fn asset(e: &Env) -> Address {
        asset(e)
    }

    pub fn share(e: &Env) -> Address {
        share(e)
    }

    pub fn custodian(e: &Env) -> Address {
        custodian(e)
    }

    pub fn total_queued(e: &Env) -> i128 {
        total_queued(e)
    }

    pub fn total_claimed(e: &Env) -> i128 {
        total_claimed(e)
    }

    pub fn withdrawal_request_queued(e: &Env, request_id: u128) -> i128 {
        withdrawal_request_queued(e, request_id)
    }

    pub fn withdrawal_request(e: &Env, request_id: u128) -> Request {
        request_queue::get_request(e, request_id)
    }

    #[when_not_paused]
    pub fn request_withdrawal(e: &Env, sender: Address, amount: i128) -> (u128, i128) {
        sender.require_auth();

        let request_id = request_queue::enqueue_request(
            e,
            Request {
                user: sender.clone(),
                amount,
                timestamp: e.ledger().timestamp(),
                claimed: false,
            },
        );

        let queued = increase_total_queued(e, amount);
        set_request_queued(e, request_id, queued);

        let share = Self::share(e);
        TokenClient::new(e, &share).transfer(&sender, e.current_contract_address(), &amount);

        WithdrawalRequested {
            request_id,
            withdrawer: sender,
            amount,
            queued,
        }
        .publish(e);

        (request_id, queued)
    }

    #[when_not_paused]
    pub fn claim_request(e: &Env, request_id: u128, verifier_signature: BytesN<64>) -> i128 {
        let request = request_queue::claim_request(e, request_id, verifier_signature);
        let asset = TokenClient::new(e, &Self::asset(e));

        let claimable_amount = total_claimed(e) + asset.balance(&custodian(e));
        if withdrawal_request_queued(e, request_id) > claimable_amount {
            panic_with_error!(e, WithdrawalQueueError::TooEarly)
        }
        increase_total_claimed(e, request.amount);

        asset.transfer_from(
            &e.current_contract_address(),
            &Self::custodian(e),
            &request.user,
            &request.amount,
        );
        StellarAssetClient::new(e, &Self::share(e))
            .burn(&e.current_contract_address(), &request.amount);

        request.amount
    }

    #[only_role(caller, "WithdrawalQueueAdmin")]
    pub fn set_custodian(e: &Env, caller: Address, new_custodian: Address) {
        set_custodian(e, &new_custodian);

        CustodianSet { new_custodian }.publish(e);
    }
}

#[contractimpl(contracttrait)]
impl RequestQueue for WithdrawalQueue {
    #[only_role(caller, "WithdrawalQueueAdmin")]
    fn set_verifier(e: &Env, caller: Address, new_verifier: BytesN<32>) {
        request_queue::set_verifier(e, &new_verifier);

        VerifierSet { new_verifier }.publish(e);
    }
}

#[contractimpl(contracttrait)]
impl AccessControl for WithdrawalQueue {}

#[contractimpl(contracttrait)]
impl Pausable for WithdrawalQueue {
    #[only_role(caller, "WithdrawalQueueAdmin")]
    fn pause(e: &Env, caller: Address) {
        pausable::pause(e);
    }

    #[only_role(caller, "WithdrawalQueueAdmin")]
    fn unpause(e: &Env, caller: Address) {
        pausable::unpause(e);
    }
}

#[contractimpl]
impl Upgradeable for WithdrawalQueue {
    #[only_role(caller, "WithdrawalQueueAdmin")]
    fn upgrade(e: &Env, new_wasm_hash: BytesN<32>, caller: Address) {
        upgradeable::upgrade(e, &new_wasm_hash);
    }
}

mod test;
