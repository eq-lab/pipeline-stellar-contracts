#![no_std]
use soroban_sdk::{
    contract, contractimpl, token::TokenClient, vec, Address, BytesN, Env, IntoVal, Symbol, Val,
    Vec,
};
use stellar_access::access_control::{self as access_control, AccessControl};
use stellar_contract_utils::{
    pausable::{self as pausable, Pausable},
    upgradeable::{self as upgradeable, Upgradeable},
};
use stellar_governance::timelock::Operation;
use stellar_macros::{only_role, when_not_paused};

use request_queue::{self, Request, RequestQueue};

use crate::{
    event::{CustodianSet, DepositRequested, VerifierSet},
    storage::{access_manager, asset, custodian, set_custodian, share, DataKey},
};

mod error;
mod event;
mod storage;

fn admin_role(e: &Env) -> Symbol {
    Symbol::new(e, "DepositManagerAdmin")
}

fn salt_from_id(e: &Env, id: u128) -> BytesN<32> {
    let mut bytes = [0u8; 32];
    bytes[16..].copy_from_slice(&id.to_be_bytes());
    BytesN::from_array(e, &bytes)
}

fn access_manager_mint_invocation(e: &Env, function: &str, args: Vec<Val>, salt_seed: u128) {
    let manager = access_manager(e);
    let caller = e.current_contract_address();

    let op = Operation {
        target: share(e),
        function: Symbol::new(e, function),
        args,
        predecessor: BytesN::from_array(e, &[0u8; 32]),
        salt: salt_from_id(e, salt_seed),
    };

    e.invoke_contract::<Val>(
        &manager,
        &Symbol::new(e, "execute"),
        vec![e, op.into_val(e), caller.into_val(e)],
    );
}

#[contract]
pub struct DepositManager;

#[contractimpl]
impl DepositManager {
    pub fn __constructor(
        e: &Env,
        admin: Address,
        asset: Address,
        share: Address,
        custodian: Address,
        access_manager: Address,
        verifier: BytesN<32>,
    ) {
        e.storage().instance().set(&DataKey::Asset, &asset);
        e.storage().instance().set(&DataKey::Share, &share);
        e.storage().instance().set(&DataKey::Custodian, &custodian);
        e.storage()
            .instance()
            .set(&DataKey::AccessManager, &access_manager);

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

    pub fn access_manager(e: &Env) -> Address {
        access_manager(e)
    }

    pub fn deposit_request(e: &Env, request_id: u128) -> Request {
        request_queue::get_request(e, request_id)
    }

    #[when_not_paused]
    pub fn request_deposit(e: &Env, sender: Address, amount: i128) -> u128 {
        sender.require_auth();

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
    pub fn claim_request(e: &Env, request_id: u128, verifier_signature: BytesN<64>) -> i128 {
        let request = request_queue::claim_request(e, request_id, verifier_signature);

        access_manager_mint_invocation(
            e,
            "mint",
            vec![e, request.user.into_val(e), request.amount.into_val(e)],
            request_id,
        );

        request.amount
    }

    #[only_role(caller, "DepositManagerAdmin")]
    pub fn set_custodian(e: &Env, caller: Address, new_custodian: Address) {
        set_custodian(e, &new_custodian);

        CustodianSet { new_custodian }.publish(e);
    }
}

#[contractimpl(contracttrait)]
impl RequestQueue for DepositManager {
    #[only_role(caller, "DepositManagerAdmin")]
    fn set_verifier(e: &Env, caller: Address, new_verifier: BytesN<32>) {
        request_queue::set_verifier(e, &new_verifier);

        VerifierSet { new_verifier }.publish(e);
    }
}

#[contractimpl(contracttrait)]
impl AccessControl for DepositManager {}

#[contractimpl(contracttrait)]
impl Pausable for DepositManager {
    #[only_role(caller, "DepositManagerAdmin")]
    fn pause(e: &Env, caller: Address) {
        pausable::pause(e);
    }

    #[only_role(caller, "DepositManagerAdmin")]
    fn unpause(e: &Env, caller: Address) {
        pausable::unpause(e);
    }
}

#[contractimpl]
impl Upgradeable for DepositManager {
    #[only_role(caller, "DepositManagerAdmin")]
    fn upgrade(e: &Env, new_wasm_hash: BytesN<32>, caller: Address) {
        upgradeable::upgrade(e, &new_wasm_hash);
    }
}

mod test;
