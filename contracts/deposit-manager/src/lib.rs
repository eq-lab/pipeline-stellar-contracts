#![no_std]
use soroban_sdk::{
    contract, contractimpl, panic_with_error, token::TokenClient, vec, Address, BytesN, Env,
    IntoVal, Symbol, Val, Vec,
};
use stellar_access::ownable::{self, Ownable};
use stellar_contract_utils::{
    pausable::{self as pausable, Pausable},
    upgradeable::{self as upgradeable, Upgradeable},
};
use stellar_macros::{only_owner, when_not_paused};

use ttl::extend_instance;

use request_queue::{self, Request, RequestQueue};

use crate::{event::*, storage::*};

pub mod error;
mod event;
mod storage;
pub mod types;

pub use crate::error::DepositManagerError;
pub use crate::types::{DepositManagerConfig, RateLimitConfig};

/// Relays a privileged call on the `share` token through the access-manager.
///
/// The access-manager is the owner/admin of the `share` token; this contract
/// holds a role on the manager that authorizes `function` on `share`, so the
/// manager checks that role and then invokes the call on our behalf.
fn access_manager_invoke(e: &Env, function: &str, args: Vec<Val>) {
    let manager = ownable::get_owner(e)
        .unwrap_or_else(|| panic_with_error!(e, DepositManagerError::NotInitialized));
    let caller = e.current_contract_address();

    // AccessManager::execute(target, function, args, caller)
    let call_args = vec![
        e,
        share(e).into_val(e),
        Symbol::new(e, function).into_val(e),
        args.into_val(e),
        caller.into_val(e),
    ];

    e.invoke_contract::<Val>(&manager, &Symbol::new(e, "execute"), call_args);
}

#[contract]
pub struct DepositManager;

#[contractimpl]
impl DepositManager {
    pub fn __constructor(
        e: &Env,
        access_manager: Address,
        deposit_manager_config: DepositManagerConfig,
        rate_limit_config: RateLimitConfig,
    ) {
        extend_instance(e);
        rate_limit_config.require_valid(e);

        if deposit_manager_config.min_deposit <= 0
            || deposit_manager_config.min_deposit > rate_limit_config.window_limit
        {
            panic_with_error!(e, DepositManagerError::WrongValue);
        }

        e.storage()
            .instance()
            .set(&DataKey::Asset, &deposit_manager_config.asset);
        e.storage()
            .instance()
            .set(&DataKey::Share, &deposit_manager_config.share);
        e.storage()
            .instance()
            .set(&DataKey::Custodian, &deposit_manager_config.custodian);

        request_queue::set_verifier(e, &deposit_manager_config.verifier);

        e.storage()
            .instance()
            .set(&DataKey::Window, &rate_limit_config.window);
        e.storage()
            .instance()
            .set(&DataKey::Shift, &rate_limit_config.shift);
        set_tx_limit(e, &rate_limit_config.tx_limit);
        set_window_limit(e, &rate_limit_config.window_limit);

        set_min_deposit(e, &deposit_manager_config.min_deposit);

        ownable::set_owner(e, &access_manager);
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

    pub fn min_deposit(e: &Env) -> i128 {
        min_deposit(e)
    }

    pub fn rate_limit_config(e: &Env) -> RateLimitConfig {
        RateLimitConfig {
            tx_limit: tx_limit(e),
            window_limit: window_limit(e),
            window: window(e),
            shift: shift(e),
        }
    }

    pub fn deposit_request(e: &Env, request_id: u128) -> Request {
        request_queue::get_request(e, request_id)
    }

    #[when_not_paused]
    pub fn request_deposit(e: &Env, sender: Address, amount: i128) -> u128 {
        sender.require_auth();
        extend_instance(e);

        if amount == 0 || amount < min_deposit(e) {
            panic_with_error!(e, DepositManagerError::LessThanMinDeposit);
        }
        Self::apply_rate_limits(e, amount);

        let asset = Self::asset(e);
        let custodian = Self::custodian(e);
        TokenClient::new(e, &asset).transfer(&sender, &custodian, &amount);

        let request_id = request_queue::enqueue_request(
            e,
            Request {
                user: sender.clone(),
                amount,
                timestamp: e.ledger().timestamp(),
                claimed: false,
            },
        );

        DepositRequested {
            request_id,
            user: sender,
            amount,
        }
        .publish(e);

        request_id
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

        access_manager_invoke(
            e,
            "mint",
            vec![e, request.user.into_val(e), request.amount.into_val(e)],
        );

        request.amount
    }

    #[only_owner]
    pub fn set_custodian(e: &Env, new_custodian: Address) {
        extend_instance(e);
        set_custodian(e, &new_custodian);

        CustodianSet { new_custodian }.publish(e);
    }

    #[only_owner]
    pub fn set_min_deposit(e: &Env, new_min_deposit: i128) {
        extend_instance(e);
        if new_min_deposit < 0 {
            panic_with_error!(e, DepositManagerError::WrongValue);
        }

        set_min_deposit(e, &new_min_deposit);

        MinDepositSet { new_min_deposit }.publish(e);
    }

    #[only_owner]
    pub fn increase_tx_limit(e: &Env, new_tx_limit: i128) {
        extend_instance(e);
        // Must strictly increase and stay within the window limit.
        if new_tx_limit <= tx_limit(e) || new_tx_limit > window_limit(e) {
            panic_with_error!(e, DepositManagerError::WrongValue);
        }

        set_tx_limit(e, &new_tx_limit);

        TxLimitIncreased { new_tx_limit }.publish(e);
    }

    #[only_owner]
    pub fn decrease_tx_limit(e: &Env, new_tx_limit: i128) {
        extend_instance(e);
        if new_tx_limit >= tx_limit(e) || new_tx_limit < 0 {
            panic_with_error!(e, DepositManagerError::WrongValue);
        }

        set_tx_limit(e, &new_tx_limit);

        TxLimitDecreased { new_tx_limit }.publish(e);
    }

    #[only_owner]
    pub fn increase_window_limit(e: &Env, new_window_limit: i128) {
        extend_instance(e);
        if new_window_limit <= window_limit(e) {
            panic_with_error!(e, DepositManagerError::WrongValue);
        }

        set_window_limit(e, &new_window_limit);

        WindowLimitIncreased { new_window_limit }.publish(e);
    }

    #[only_owner]
    pub fn decrease_window_limit(e: &Env, new_window_limit: i128) {
        extend_instance(e);
        if new_window_limit >= window_limit(e)
            || new_window_limit <= 0
            || new_window_limit < tx_limit(e)
        {
            panic_with_error!(e, DepositManagerError::WrongValue);
        }

        set_window_limit(e, &new_window_limit);

        WindowLimitDecreased { new_window_limit }.publish(e);
    }

    fn apply_rate_limits(e: &Env, amount: i128) {
        if tx_limit(e) < amount {
            panic_with_error!(e, DepositManagerError::ExceedsTxLimit);
        }

        let window_cumulative_mint = current_window_cumulative_mint(e);

        if window_cumulative_mint + amount > window_limit(e) {
            panic_with_error!(e, DepositManagerError::ExceedsWindowLimit);
        }

        update_last_mint_timestamp(e);

        let updated_window_cumulative_mint = window_cumulative_mint + amount;
        set_window_cumulative_mint(e, &updated_window_cumulative_mint);

        RateLimitApplied {
            timestamp: e.ledger().timestamp(),
            updated_window_cumulative_mint,
        }
        .publish(e);
    }
}

#[contractimpl(contracttrait)]
impl RequestQueue for DepositManager {
    #[only_owner]
    fn set_verifier(e: &Env, _caller: Address, new_verifier: BytesN<32>) {
        extend_instance(e);
        request_queue::set_verifier(e, &new_verifier);

        VerifierSet { new_verifier }.publish(e);
    }
}

#[contractimpl(contracttrait)]
impl Ownable for DepositManager {}

#[contractimpl(contracttrait)]
impl Pausable for DepositManager {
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
impl Upgradeable for DepositManager {
    #[only_owner]
    fn upgrade(e: &Env, new_wasm_hash: BytesN<32>, _caller: Address) {
        extend_instance(e);
        upgradeable::upgrade(e, &new_wasm_hash);
    }
}

mod test;
