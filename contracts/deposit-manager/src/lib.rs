#![no_std]
use soroban_sdk::{
    contract, contractimpl, panic_with_error,
    token::{StellarAssetClient, TokenClient},
    xdr::ToXdr,
    Address, Bytes, BytesN, Env, Symbol, Vec,
};
use stellar_access::access_control::{self as access_control, AccessControl};
use stellar_contract_utils::{
    pausable::{self as pausable, Pausable},
    upgradeable::{self as upgradeable, Upgradeable},
};
use stellar_macros::{only_role, when_not_paused};

use crate::{
    error::DepositManagerError,
    event::{CustodianSet, DepositRequested, RequestClaimed, VerifierSet},
    storage::{
        asset, custodian, deposit_request, enqueue_request, set_custodian, set_verifier, share,
        verifier, DataKey,
    },
    types::{domain::Domain, request::Request, voucher::Voucher},
};

mod error;
mod event;
mod storage;
mod types;

fn admin_role(e: &Env) -> Symbol {
    Symbol::new(e, "DepositManagerAdmin")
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
        verifier: BytesN<32>,
    ) {
        e.storage().instance().set(&DataKey::Asset, &asset);
        e.storage().instance().set(&DataKey::Share, &share);
        e.storage().instance().set(&DataKey::Custodian, &custodian);
        e.storage().instance().set(&DataKey::Verifier, &verifier);

        access_control::set_admin(e, &admin);
        access_control::grant_role_no_auth(e, &admin, &admin_role(e), &admin);
    }

    pub fn asset(e: &Env) -> Address {
        asset(e)
    }

    pub fn share(e: &Env) -> Address {
        share(e)
    }

    pub fn verifier(e: &Env) -> BytesN<32> {
        verifier(e)
    }

    pub fn custodian(e: &Env) -> Address {
        custodian(e)
    }

    pub fn deposit_request(e: &Env, request_id: u128) -> Request {
        deposit_request(e, request_id)
    }

    pub fn domain_separator(e: &Env) -> BytesN<32> {
        let domain = Domain {
            contract_separator: e.current_contract_address(),
            network_id: e.ledger().network_id(),
        };
        e.crypto().sha256(&domain.to_xdr(e)).into()
    }

    pub fn digest(e: &Env, request_id: u128, sender: Address, amount: i128) -> BytesN<32> {
        let domain_separator: Bytes = Self::domain_separator(e).into();
        let voucher: Bytes = e
            .crypto()
            .sha256(
                &Voucher {
                    request_id,
                    sender,
                    amount,
                }
                .to_xdr(e),
            )
            .into();
        let mut combined = Bytes::new(e);
        combined.append(&domain_separator);
        combined.append(&voucher);
        e.crypto().sha256(&combined).into()
    }

    pub fn verify_request(e: &Env, request_id: u128, verifier_signature: BytesN<64>) -> BytesN<32> {
        let request = Self::deposit_request(e, request_id);
        let digest = Self::digest(e, request_id, request.user, request.amount);
        let message: Bytes = digest.clone().into();
        e.crypto()
            .ed25519_verify(&Self::verifier(e), &message, &verifier_signature);
        digest
    }

    #[when_not_paused]
    pub fn request_deposit(e: &Env, sender: Address, amount: i128) -> u128 {
        sender.require_auth();

        let asset = Self::asset(e);
        let custodian = Self::custodian(e);
        TokenClient::new(e, &asset).transfer(&sender, &custodian, &amount);

        let request = Request {
            user: sender.clone(),
            amount,
            timestamp: e.ledger().timestamp(),
            claimed: false,
        };
        let request_id = enqueue_request(e, request);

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
        let mut request = deposit_request(e, request_id);

        if request.claimed {
            panic_with_error!(e, DepositManagerError::AlreadyClaimed);
        }

        Self::verify_request(e, request_id, verifier_signature);

        request.claimed = true;
        e.storage()
            .persistent()
            .set(&DataKey::Request(request_id), &request);

        StellarAssetClient::new(e, &Self::share(e)).mint(&request.user, &request.amount);

        RequestClaimed {
            request_id,
            user: request.user.clone(),
            amount: request.amount,
        }
        .publish(e);

        request.amount
    }

    #[only_role(caller, "DepositManagerAdmin")]
    pub fn set_custodian(e: &Env, caller: Address, new_custodian: Address) {
        set_custodian(e, &new_custodian);

        CustodianSet { new_custodian }.publish(e);
    }

    #[only_role(caller, "DepositManagerAdmin")]
    pub fn set_verifier(e: &Env, caller: Address, new_verifier: BytesN<32>) {
        set_verifier(e, &new_verifier);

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
