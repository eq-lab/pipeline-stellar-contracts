#![cfg(test)]

use super::*;
use access_manager::{AccessManager, AccessManagerClient};
use ed25519_dalek::{Signer, SigningKey};
use request_queue::RequestQueueError;
use soroban_sdk::{
    symbol_short,
    testutils::Address as _,
    token::StellarAssetClient,
    Address, BytesN, Env, Symbol,
};

struct Setup<'a> {
    env: Env,
    admin: Address,
    user: Address,
    custodian: Address,
    asset: StellarAssetClient<'a>,
    share: StellarAssetClient<'a>,
    signing_key: SigningKey,
    client: DepositManagerClient<'a>,
}

fn setup<'a>() -> Setup<'a> {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let token_admin = Address::generate(&env);
    let user = Address::generate(&env);
    let custodian = Address::generate(&env);

    let asset_addr = env
        .register_stellar_asset_contract_v2(token_admin.clone())
        .address();
    let share_addr = env
        .register_stellar_asset_contract_v2(token_admin.clone())
        .address();

    let signing_key = SigningKey::from_bytes(&[1u8; 32]);
    let verifier = BytesN::from_array(&env, signing_key.verifying_key().as_bytes());

    let access_manager_addr = env.register(AccessManager, (admin.clone(),));
    let access_manager = AccessManagerClient::new(&env, &access_manager_addr);

    let contract_id = env.register(
        DepositManager,
        (
            admin.clone(),
            asset_addr.clone(),
            share_addr.clone(),
            custodian.clone(),
            access_manager_addr.clone(),
            verifier,
        ),
    );

    // The manager owns the share token and gates `mint` behind the `minter`
    // role, which the deposit-manager holds so its claims can mint shares.
    StellarAssetClient::new(&env, &share_addr).set_admin(&access_manager_addr);
    access_manager.set_target_function_role(
        &share_addr,
        &soroban_sdk::vec![&env, Symbol::new(&env, "mint")],
        &symbol_short!("minter"),
        &admin,
    );
    access_manager.grant_role(&symbol_short!("minter"), &contract_id, &0, &admin);

    Setup {
        env: env.clone(),
        admin,
        user,
        custodian,
        asset: StellarAssetClient::new(&env, &asset_addr),
        share: StellarAssetClient::new(&env, &share_addr),
        signing_key,
        client: DepositManagerClient::new(&env, &contract_id),
    }
}

#[test]
fn request_deposit_transfers_to_custodian_and_records_request() {
    let s = setup();
    s.asset.mint(&s.user, &1_000);

    let request_id = s.client.request_deposit(&s.user, &400);

    assert_eq!(request_id, 0);
    assert_eq!(
        TokenClient::new(&s.env, &s.asset.address).balance(&s.custodian),
        400
    );
    assert_eq!(
        TokenClient::new(&s.env, &s.asset.address).balance(&s.user),
        600
    );

    assert_eq!(s.client.request_deposit(&s.user, &100), 1);
}

#[test]
fn claim_request_with_valid_signature_mints_shares() {
    let s = setup();
    s.asset.mint(&s.user, &1_000);
    let request_id = s.client.request_deposit(&s.user, &400);

    let digest = s.client.digest(&request_id, &s.user, &400);
    let signature = s.signing_key.sign(&digest.to_array());
    let sig = BytesN::from_array(&s.env, &signature.to_bytes());

    s.client.claim_request(&request_id, &sig);

    assert_eq!(s.share.balance(&s.user), 400);
}

#[test]
#[should_panic]
fn claim_request_rejects_bad_signature() {
    let s = setup();
    s.asset.mint(&s.user, &1_000);
    let request_id = s.client.request_deposit(&s.user, &400);

    let digest = s.client.digest(&request_id, &s.user, &999);
    let signature = s.signing_key.sign(&digest.to_array());
    let sig = BytesN::from_array(&s.env, &signature.to_bytes());

    s.client.claim_request(&request_id, &sig);
}

#[test]
fn claim_request_cannot_be_claimed_twice() {
    let s = setup();
    s.asset.mint(&s.user, &1_000);
    let request_id = s.client.request_deposit(&s.user, &400);

    let digest = s.client.digest(&request_id, &s.user, &400);
    let signature = s.signing_key.sign(&digest.to_array());
    let sig = BytesN::from_array(&s.env, &signature.to_bytes());

    s.client.claim_request(&request_id, &sig);

    assert_eq!(
        s.client.try_claim_request(&request_id, &sig),
        Err(Ok(RequestQueueError::AlreadyClaimed.into()))
    );
}

#[test]
fn verify_request_returns_digest_for_valid_signature() {
    let s = setup();
    s.asset.mint(&s.user, &1_000);
    let request_id = s.client.request_deposit(&s.user, &400);

    let digest = s.client.digest(&request_id, &s.user, &400);
    let signature = s.signing_key.sign(&digest.to_array());
    let sig = BytesN::from_array(&s.env, &signature.to_bytes());

    assert_eq!(s.client.verify_request(&request_id, &sig), digest);
}

#[test]
fn getters_and_request_lookup() {
    let s = setup();
    s.asset.mint(&s.user, &1_000);
    let request_id = s.client.request_deposit(&s.user, &400);

    assert_eq!(s.client.custodian(), s.custodian);

    let request = s.client.deposit_request(&request_id);
    assert_eq!(request.user, s.user);
    assert_eq!(request.amount, 400);
    assert!(!request.claimed);
}

#[test]
fn set_custodian_and_verifier_redirect_deposits_and_signers() {
    let s = setup();
    s.asset.mint(&s.user, &1_000);

    let new_custodian = Address::generate(&s.env);
    s.client.set_custodian(&s.admin, &new_custodian);
    assert_eq!(s.client.custodian(), new_custodian);

    let request_id = s.client.request_deposit(&s.user, &400);
    let asset = TokenClient::new(&s.env, &s.asset.address);
    assert_eq!(asset.balance(&new_custodian), 400);
    assert_eq!(asset.balance(&s.custodian), 0);

    let new_key = SigningKey::from_bytes(&[9u8; 32]);
    let new_verifier = BytesN::from_array(&s.env, new_key.verifying_key().as_bytes());
    s.client.set_verifier(&s.admin, &new_verifier);
    assert_eq!(s.client.verifier(), new_verifier);

    let digest = s.client.digest(&request_id, &s.user, &400);
    let signature = new_key.sign(&digest.to_array());
    let sig = BytesN::from_array(&s.env, &signature.to_bytes());
    s.client.claim_request(&request_id, &sig);
    assert_eq!(s.share.balance(&s.user), 400);
}

#[test]
#[should_panic]
fn set_custodian_rejects_caller_without_admin_role() {
    let s = setup();
    let stranger = Address::generate(&s.env);
    s.client
        .set_custodian(&stranger, &Address::generate(&s.env));
}

#[test]
fn admin_can_delegate_admin_role() {
    let s = setup();
    let role = Symbol::new(&s.env, "DepositManagerAdmin");
    let delegate = Address::generate(&s.env);

    s.client.grant_role(&delegate, &role, &s.admin);
    assert!(s.client.has_role(&delegate, &role).is_some());

    let new_custodian = Address::generate(&s.env);
    s.client.set_custodian(&delegate, &new_custodian);
    assert_eq!(s.client.custodian(), new_custodian);
}

#[test]
#[should_panic]
fn pause_rejects_caller_without_admin_role() {
    let s = setup();
    let stranger = Address::generate(&s.env);
    s.client.pause(&stranger);
}

#[test]
#[should_panic]
fn request_deposit_blocked_while_paused() {
    let s = setup();
    s.asset.mint(&s.user, &1_000);

    s.client.pause(&s.admin);
    assert!(s.client.paused());

    s.client.request_deposit(&s.user, &400);
}

#[test]
fn unpause_restores_deposits() {
    let s = setup();
    s.asset.mint(&s.user, &1_000);

    s.client.pause(&s.admin);
    s.client.unpause(&s.admin);
    assert!(!s.client.paused());

    let request_id = s.client.request_deposit(&s.user, &400);
    assert_eq!(request_id, 0);
}
