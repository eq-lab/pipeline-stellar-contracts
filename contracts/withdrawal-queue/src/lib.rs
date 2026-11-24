#![no_std]
use soroban_sdk::{
    contract, contractimpl, panic_with_error,
    token::{StellarAssetClient, TokenClient},
    Address, BytesN, Env,
};
use stellar_access::ownable::{self as ownable, Ownable};
use stellar_contract_utils::{
    pausable::{self as pausable, Pausable},
    upgradeable::{self as upgradeable, Upgradeable},
};
use stellar_macros::{only_owner, when_not_paused};
use ttl::extend_instance;

use request_queue::{self, Request, RequestQueue};

use crate::{
    event::{CustodianSet, RateSet, VerifierSet, WithdrawalRequested},
    storage::{
        asset, convert_to_assets, convert_to_shares, custodian, increase_total_claimed,
        increase_total_queued, rate, set_custodian, set_rate, set_request_queued, share,
        total_claimed, total_queued, withdrawal_request_queued, DataKey,
    },
};

pub use crate::error::WithdrawalQueueError;

mod error;
mod event;
mod storage;

pub const RATE_ONE: i128 = 1_000_000;

#[contract]
pub struct WithdrawalQueue;

#[contractimpl]
impl WithdrawalQueue {
    pub fn __constructor(
        e: &Env,
        owner: Address,
        asset: Address,
        share: Address,
        custodian: Address,
        verifier: BytesN<32>,
    ) {
        extend_instance(e);
        e.storage().instance().set(&DataKey::Asset, &asset);
        e.storage().instance().set(&DataKey::Share, &share);
        e.storage().instance().set(&DataKey::Custodian, &custodian);
        e.storage().instance().set(&DataKey::Rate, &RATE_ONE);

        request_queue::set_verifier(e, &verifier);

        ownable::set_owner(e, &owner);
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

    pub fn rate(e: &Env) -> i128 {
        rate(e)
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

    /// Whether `request_id` can be claimed with a valid voucher: it exists and
    /// is unclaimed, its user is not frozen on the share token (PLUSD), and the
    /// custodian holds enough for it and every unclaimed request ahead of it.
    /// Does not check whether the queue is paused.
    pub fn claimable(e: &Env, request_id: u128) -> bool {
        if request_id >= request_queue::next_request_id(e) {
            return false;
        }
        let request = request_queue::get_request(e, request_id);
        if request.claimed || Self::is_frozen(e, &request.user) {
            return false;
        }
        Self::is_funded(e, request_id)
    }

    /// Whether `user` must not be paid out: its share-token (PLUSD) balance is
    /// not authorized, i.e. `WHITELIST_ADMIN` has frozen it. Fails closed: a
    /// missing trustline counts as frozen, so a frozen LP cannot get past the
    /// check by removing its empty trustline.
    fn is_frozen(e: &Env, user: &Address) -> bool {
        !matches!(
            StellarAssetClient::new(e, &share(e)).try_authorized(user),
            Ok(Ok(true))
        )
    }

    fn is_funded(e: &Env, request_id: u128) -> bool {
        let asset = TokenClient::new(e, &Self::asset(e));
        let claimable_amount =
            total_claimed(e) + convert_to_shares(e, asset.balance(&custodian(e)));

        withdrawal_request_queued(e, request_id) <= claimable_amount
    }

    #[when_not_paused]
    pub fn request_withdrawal(e: &Env, sender: Address, amount: i128) -> (u128, i128) {
        sender.require_auth();
        extend_instance(e);

        if amount <= 0 {
            panic_with_error!(e, WithdrawalQueueError::InvalidAmount);
        }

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
    pub fn claim_request(
        e: &Env,
        request_id: u128,
        verifier_signature: BytesN<64>,
        deadline: u64,
    ) -> i128 {
        extend_instance(e);
        let request = request_queue::claim_request(e, request_id, verifier_signature, deadline);

        // A frozen user is not paid, even with a voucher signed before the
        // freeze. Panicking undoes the claim recorded above: the request stays
        // open and its shares stay in escrow here.
        if Self::is_frozen(e, &request.user) {
            panic_with_error!(e, WithdrawalQueueError::UserFrozen)
        }
        if !Self::is_funded(e, request_id) {
            panic_with_error!(e, WithdrawalQueueError::TooEarly)
        }
        increase_total_claimed(e, request.amount);

        let asset = TokenClient::new(e, &Self::asset(e));

        let asset_amount = convert_to_assets(e, request.amount);
        asset.transfer_from(
            &e.current_contract_address(),
            &Self::custodian(e),
            &request.user,
            &asset_amount,
        );
        StellarAssetClient::new(e, &Self::share(e))
            .burn(&e.current_contract_address(), &request.amount);

        asset_amount
    }

    #[only_owner]
    pub fn set_custodian(e: &Env, new_custodian: Address) {
        extend_instance(e);
        set_custodian(e, &new_custodian);

        CustodianSet { new_custodian }.publish(e);
    }

    /// Sets the redemption rate: assets paid per share, scaled by `RATE_ONE`.
    /// Accepts any value in `(0, RATE_ONE]`, up or down, any number of times.
    /// Below `RATE_ONE` the queue is in shutdown; `RATE_ONE` ends it. A claim
    /// pays at the rate in force when it is claimed, including for requests
    /// queued earlier. Emits `RateSet`.
    #[only_owner]
    pub fn set_rate(e: &Env, new_rate: i128) {
        extend_instance(e);
        if new_rate <= 0 || new_rate > RATE_ONE {
            panic_with_error!(e, WithdrawalQueueError::InvalidRate);
        }

        set_rate(e, &new_rate);

        RateSet { new_rate }.publish(e);
    }
}

#[contractimpl(contracttrait)]
impl RequestQueue for WithdrawalQueue {
    #[only_owner]
    fn set_verifier(e: &Env, _caller: Address, new_verifier: BytesN<32>) {
        extend_instance(e);
        request_queue::set_verifier(e, &new_verifier);

        VerifierSet { new_verifier }.publish(e);
    }
}

#[contractimpl(contracttrait)]
impl Ownable for WithdrawalQueue {}

#[contractimpl(contracttrait)]
impl Pausable for WithdrawalQueue {
    #[only_owner]
    fn pause(e: &Env, _caller: Address) {
        extend_instance(e);
        pausable::pause(e);
    }

    #[only_owner]
    fn unpause(e: &Env, _caller: Address) {
        extend_instance(e);
        pausable::unpause(e);
    }
}

#[contractimpl]
impl Upgradeable for WithdrawalQueue {
    #[only_owner]
    fn upgrade(e: &Env, new_wasm_hash: BytesN<32>, _caller: Address) {
        extend_instance(e);
        upgradeable::upgrade(e, &new_wasm_hash);
    }
}

mod test;
