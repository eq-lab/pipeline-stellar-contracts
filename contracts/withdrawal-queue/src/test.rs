#![cfg(test)]

use super::*;
use ed25519_dalek::{Signer, SigningKey};
use request_queue::RequestQueueError;
use soroban_sdk::{testutils::Address as _, Address, BytesN, Env, Symbol};

struct Setup<'a> {
    env: Env,
    admin: Address,
    user: Address,
    custodian: Address,
    asset: StellarAssetClient<'a>,
    share: StellarAssetClient<'a>,
    signing_key: SigningKey,
    client: WithdrawalQueueClient<'a>,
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

    let contract_id = env.register(
        WithdrawalQueue,
        (
            admin.clone(),
            asset_addr.clone(),
            share_addr.clone(),
            custodian.clone(),
            verifier,
        ),
    );

    StellarAssetClient::new(&env, &share_addr).set_admin(&contract_id);

    let asset = StellarAssetClient::new(&env, &asset_addr);
    asset.mint(&custodian, &i128::MAX);
    asset.approve(
        &custodian,
        &contract_id,
        &i128::MAX,
        &env.ledger().max_live_until_ledger(),
    );

    Setup {
        env: env.clone(),
        admin,
        user,
        custodian,
        asset,
        share: StellarAssetClient::new(&env, &share_addr),
        signing_key,
        client: WithdrawalQueueClient::new(&env, &contract_id),
    }
}

#[test]
fn request_withdrawal_transfers_shares_and_records_request() {
    let s = setup();
    s.share.mint(&s.user, &1_000);

    let mut requested_amount = 400;
    let (mut request_id, mut queued) = s.client.request_withdrawal(&s.user, &requested_amount);

    assert_eq!(request_id, 0);
    assert_eq!(
        TokenClient::new(&s.env, &s.share.address).balance(&s.client.address),
        400
    );
    assert_eq!(
        TokenClient::new(&s.env, &s.share.address).balance(&s.user),
        600
    );
    assert_eq!(s.client.total_queued(), queued);
    assert_eq!(s.client.total_claimed(), 0);
    assert_eq!(s.client.withdrawal_request_queued(&request_id), queued);

    let mut request = s.client.withdrawal_request(&request_id);
    assert_eq!(request.user, s.user);
    assert_eq!(request.amount, requested_amount);
    assert!(!request.claimed);

    requested_amount = 100;
    (request_id, queued) = s.client.request_withdrawal(&s.user, &requested_amount);
    assert_eq!(s.client.total_queued(), queued);
    assert_eq!(s.client.total_claimed(), 0);
    assert_eq!(
        s.client.withdrawal_request_queued(&(request_id - 1)),
        queued - requested_amount
    );
    assert_eq!(s.client.withdrawal_request_queued(&request_id), queued);

    request = s.client.withdrawal_request(&request_id);
    assert_eq!(request.user, s.user);
    assert_eq!(request.amount, requested_amount);
    assert!(!request.claimed);
}

#[test]
fn claim_request_with_valid_signature_transfers_asset() {
    let s = setup();
    s.share.mint(&s.user, &1_000);

    let requested_amount = 400;
    let (request_id, _) = s.client.request_withdrawal(&s.user, &requested_amount);

    let digest = s.client.digest(&request_id, &s.user, &requested_amount);
    let signature = s.signing_key.sign(&digest.to_array());
    let sig = BytesN::from_array(&s.env, &signature.to_bytes());

    let claimed_amount = s.client.claim_request(&request_id, &sig);
    assert_eq!(claimed_amount, requested_amount);
    assert_eq!(s.client.total_queued(), requested_amount);
    assert_eq!(s.client.total_claimed(), requested_amount);
    assert_eq!(
        s.client.withdrawal_request_queued(&request_id),
        requested_amount
    );

    assert_eq!(s.asset.balance(&s.user), requested_amount);
    assert!(s.client.withdrawal_request(&request_id).claimed);
}

#[test]
fn claim_request_enforces_fifo_funding_gate() {
    let s = setup();
    s.share.mint(&s.user, &1_000);

    let asset = TokenClient::new(&s.env, &s.asset.address);
    let sink = Address::generate(&s.env);
    asset.transfer(&s.custodian, &sink, &asset.balance(&s.custodian));
    assert_eq!(asset.balance(&s.custodian), 0);

    let (request_id_0, queued_0) = s.client.request_withdrawal(&s.user, &300);
    let (request_id_1, queued_1) = s.client.request_withdrawal(&s.user, &200);
    assert_eq!(queued_0, 300);
    assert_eq!(queued_1, 500);

    let sig_0 = {
        let digest = s.client.digest(&request_id_0, &s.user, &300);
        BytesN::from_array(&s.env, &s.signing_key.sign(&digest.to_array()).to_bytes())
    };
    let sig_1 = {
        let digest = s.client.digest(&request_id_1, &s.user, &200);
        BytesN::from_array(&s.env, &s.signing_key.sign(&digest.to_array()).to_bytes())
    };

    assert_eq!(
        s.client.try_claim_request(&request_id_0, &sig_0),
        Err(Ok(WithdrawalQueueError::TooEarly.into()))
    );

    s.asset.mint(&s.custodian, &300);
    assert_eq!(
        s.client.try_claim_request(&request_id_1, &sig_1),
        Err(Ok(WithdrawalQueueError::TooEarly.into()))
    );

    assert_eq!(s.client.claim_request(&request_id_0, &sig_0), 300);
    assert_eq!(s.client.total_claimed(), 300);
    assert_eq!(s.asset.balance(&s.user), 300);

    assert_eq!(
        s.client.try_claim_request(&request_id_1, &sig_1),
        Err(Ok(WithdrawalQueueError::TooEarly.into()))
    );

    s.asset.mint(&s.custodian, &200);
    assert_eq!(s.client.claim_request(&request_id_1, &sig_1), 200);
    assert_eq!(s.client.total_claimed(), 500);
    assert_eq!(s.asset.balance(&s.user), 500);
}

#[test]
#[should_panic]
fn claim_request_rejects_bad_signature() {
    let s = setup();
    s.share.mint(&s.user, &1_000);
    let (request_id, _) = s.client.request_withdrawal(&s.user, &400);

    let digest = s.client.digest(&request_id, &s.user, &999);
    let signature = s.signing_key.sign(&digest.to_array());
    let sig = BytesN::from_array(&s.env, &signature.to_bytes());

    s.client.claim_request(&request_id, &sig);
}

#[test]
fn claim_request_cannot_be_claimed_twice() {
    let s = setup();
    s.share.mint(&s.user, &1_000);
    let (request_id, _) = s.client.request_withdrawal(&s.user, &400);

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
    s.share.mint(&s.user, &1_000);
    let (request_id, _) = s.client.request_withdrawal(&s.user, &400);

    let digest = s.client.digest(&request_id, &s.user, &400);
    let signature = s.signing_key.sign(&digest.to_array());
    let sig = BytesN::from_array(&s.env, &signature.to_bytes());

    assert_eq!(s.client.verify_request(&request_id, &sig), digest);
}

#[test]
fn getters_and_request_lookup() {
    let s = setup();
    s.share.mint(&s.user, &1_000);
    let (request_id, _) = s.client.request_withdrawal(&s.user, &400);

    assert_eq!(s.client.custodian(), s.custodian);

    let request = s.client.withdrawal_request(&request_id);
    assert_eq!(request.user, s.user);
    assert_eq!(request.amount, 400);
    assert!(!request.claimed);
}

#[test]
fn set_custodian_and_verifier_redirect_withdrawals_and_signers() {
    let s = setup();
    s.share.mint(&s.user, &1_000);

    let new_custodian = Address::generate(&s.env);
    s.client.set_custodian(&s.admin, &new_custodian);
    assert_eq!(s.client.custodian(), new_custodian);

    let new_key = SigningKey::from_bytes(&[9u8; 32]);
    let new_verifier = BytesN::from_array(&s.env, new_key.verifying_key().as_bytes());
    s.client.set_verifier(&s.admin, &new_verifier);
    assert_eq!(s.client.verifier(), new_verifier);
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
    let role = Symbol::new(&s.env, "WithdrawalQueueAdmin");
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
fn request_withdrawal_blocked_while_paused() {
    let s = setup();
    s.share.mint(&s.user, &1_000);

    s.client.pause(&s.admin);
    assert!(s.client.paused());

    s.client.request_withdrawal(&s.user, &400);
}

#[test]
fn unpause_restores_withdrawals() {
    let s = setup();
    s.share.mint(&s.user, &1_000);

    s.client.pause(&s.admin);
    s.client.unpause(&s.admin);
    assert!(!s.client.paused());

    let (request_id, _) = s.client.request_withdrawal(&s.user, &400);
    assert_eq!(request_id, 0);
}
