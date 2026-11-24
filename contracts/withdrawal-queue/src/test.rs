#![cfg(test)]

use super::*;
use ed25519_dalek::{Signer, SigningKey};
use request_queue::RequestQueueError;
use soroban_sdk::{
    testutils::{Address as _, IssuerFlags},
    token::StellarAssetClient,
    Address, BytesN, Env,
};
use stellar_contract_utils::pausable::PausableError;

const MAX_DEADLINE: u64 = u64::MAX;
const ONE_TOKEN: i128 = 10_000_000;
const USER_SHARES: i128 = 1_000 * ONE_TOKEN;
const CUSTODIAN_FUNDING: i128 = 1_000_000 * ONE_TOKEN;

struct Setup<'a> {
    env: Env,
    owner: Address,
    user: Address,
    custodian: Address,
    asset: StellarAssetClient<'a>,
    share: StellarAssetClient<'a>,
    signing_key: SigningKey,
    client: WithdrawalQueueClient<'a>,
}

fn setup<'a>() -> Setup<'a> {
    let env = Env::default();

    let owner = Address::generate(&env);
    let token_admin = Address::generate(&env);
    let user = Address::generate(&env);
    let custodian = Address::generate(&env);

    let asset_addr = env
        .register_stellar_asset_contract_v2(token_admin.clone())
        .address();
    let share_sac = env.register_stellar_asset_contract_v2(token_admin.clone());
    // As on PLUSD, so that WHITELIST_ADMIN can freeze a holder.
    share_sac.issuer().set_flag(IssuerFlags::RevocableFlag);
    let share_addr = share_sac.address();

    let signing_key = SigningKey::from_bytes(&[1u8; 32]);
    let verifier = BytesN::from_array(&env, signing_key.verifying_key().as_bytes());

    let contract_id = env.register(
        WithdrawalQueue,
        (
            owner.clone(),
            asset_addr.clone(),
            share_addr.clone(),
            custodian.clone(),
            verifier,
        ),
    );

    let share = StellarAssetClient::new(&env, &share_addr);
    share.mock_all_auths().set_admin(&contract_id);

    let asset = StellarAssetClient::new(&env, &asset_addr);
    asset.mock_all_auths().mint(&custodian, &CUSTODIAN_FUNDING);
    asset.mock_all_auths().approve(
        &custodian,
        &contract_id,
        &i128::MAX,
        &env.ledger().max_live_until_ledger(),
    );

    Setup {
        env: env.clone(),
        owner,
        user,
        custodian,
        asset,
        share,
        signing_key,
        client: WithdrawalQueueClient::new(&env, &contract_id),
    }
}

fn sign(s: &Setup, request_id: u128, amount: i128) -> BytesN<64> {
    sign_for(s, request_id, &s.user, amount)
}

fn sign_for(s: &Setup, request_id: u128, user: &Address, amount: i128) -> BytesN<64> {
    let digest = s.client.digest(&request_id, user, &amount, &MAX_DEADLINE);
    BytesN::from_array(&s.env, &s.signing_key.sign(&digest.to_array()).to_bytes())
}

#[test]
fn constructor() {
    let s = setup();

    assert_eq!(s.client.get_owner(), Some(s.owner.clone()));
    assert_eq!(s.client.asset(), s.asset.address);
    assert_eq!(s.client.share(), s.share.address);
    assert_eq!(s.client.custodian(), s.custodian);
    assert_eq!(s.client.rate(), RATE_ONE);
    assert_eq!(s.client.total_queued(), 0);
    assert_eq!(s.client.total_claimed(), 0);
}

#[test]
fn request_withdrawal() {
    let s = setup();
    s.share.mock_all_auths().mint(&s.user, &USER_SHARES);

    let next_request_id_before = s.client.next_request_id();

    let requested_amount = 400 * ONE_TOKEN;
    let (request_id, queued) = s
        .client
        .mock_all_auths()
        .request_withdrawal(&s.user, &requested_amount);

    assert_eq!(request_id, 0);
    assert_eq!(s.client.next_request_id(), next_request_id_before + 1);
    assert_eq!(s.share.balance(&s.client.address), requested_amount);
    assert_eq!(s.share.balance(&s.user), USER_SHARES - requested_amount);
    assert_eq!(s.client.total_queued(), queued);
    assert_eq!(s.client.total_claimed(), 0);
    assert_eq!(s.client.withdrawal_request_queued(&request_id), queued);

    let request = s.client.withdrawal_request(&request_id);
    assert_eq!(request.user, s.user);
    assert_eq!(request.amount, requested_amount);
    assert!(!request.claimed);

    let second_amount = 100 * ONE_TOKEN;
    let (request_id_2, queued_2) = s
        .client
        .mock_all_auths()
        .request_withdrawal(&s.user, &second_amount);
    assert_eq!(s.client.total_queued(), queued_2);
    assert_eq!(
        s.client.withdrawal_request_queued(&request_id),
        queued_2 - second_amount
    );
    assert_eq!(s.client.withdrawal_request_queued(&request_id_2), queued_2);
}

#[test]
fn request_withdrawal_non_positive_amount() {
    let s = setup();
    s.share.mock_all_auths().mint(&s.user, &USER_SHARES);

    assert_eq!(
        s.client
            .mock_all_auths()
            .try_request_withdrawal(&s.user, &0),
        Err(Ok(WithdrawalQueueError::InvalidAmount.into()))
    );
    assert_eq!(
        s.client
            .mock_all_auths()
            .try_request_withdrawal(&s.user, &-1),
        Err(Ok(WithdrawalQueueError::InvalidAmount.into()))
    );
}

#[test]
fn claim_request() {
    let s = setup();
    s.share.mock_all_auths().mint(&s.user, &USER_SHARES);

    let requested_amount = 400 * ONE_TOKEN;
    let (request_id, _) = s
        .client
        .mock_all_auths()
        .request_withdrawal(&s.user, &requested_amount);

    let sig = sign(&s, request_id, requested_amount);
    let claimed_amount = s.client.claim_request(&request_id, &sig, &MAX_DEADLINE);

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
fn claim_request_applies_rate() {
    let s = setup();
    s.share.mock_all_auths().mint(&s.user, &USER_SHARES);

    let new_rate = RATE_ONE / 2;
    s.client.mock_all_auths().set_rate(&new_rate);
    assert_eq!(s.client.rate(), new_rate);

    let requested_amount = 400 * ONE_TOKEN;
    let (request_id, _) = s
        .client
        .mock_all_auths()
        .request_withdrawal(&s.user, &requested_amount);

    let sig = sign(&s, request_id, requested_amount);
    let claimed_amount = s.client.claim_request(&request_id, &sig, &MAX_DEADLINE);

    assert_eq!(claimed_amount, requested_amount / 2);
    assert_eq!(s.asset.balance(&s.user), requested_amount / 2);
    assert_eq!(s.client.total_claimed(), requested_amount);
    assert_eq!(s.share.balance(&s.client.address), 0);
}

#[test]
fn claim_request_fifo() {
    let s = setup();
    s.share.mock_all_auths().mint(&s.user, &USER_SHARES);

    let asset = &s.asset;
    let sink = Address::generate(&s.env);
    asset
        .mock_all_auths()
        .transfer(&s.custodian, &sink, &asset.balance(&s.custodian));
    assert_eq!(asset.balance(&s.custodian), 0);

    let first_amount = 300 * ONE_TOKEN;
    let second_amount = 200 * ONE_TOKEN;
    let (request_id_0, queued_0) = s
        .client
        .mock_all_auths()
        .request_withdrawal(&s.user, &first_amount);
    let (request_id_1, queued_1) = s
        .client
        .mock_all_auths()
        .request_withdrawal(&s.user, &second_amount);
    assert_eq!(queued_0, first_amount);
    assert_eq!(queued_1, first_amount + second_amount);

    let sig_0 = sign(&s, request_id_0, first_amount);
    let sig_1 = sign(&s, request_id_1, second_amount);

    assert_eq!(
        s.client
            .try_claim_request(&request_id_0, &sig_0, &MAX_DEADLINE),
        Err(Ok(WithdrawalQueueError::TooEarly.into()))
    );

    s.asset.mock_all_auths().mint(&s.custodian, &first_amount);
    assert_eq!(
        s.client
            .try_claim_request(&request_id_1, &sig_1, &MAX_DEADLINE),
        Err(Ok(WithdrawalQueueError::TooEarly.into()))
    );

    assert_eq!(
        s.client.claim_request(&request_id_0, &sig_0, &MAX_DEADLINE),
        first_amount
    );
    assert_eq!(s.client.total_claimed(), first_amount);
    assert_eq!(s.asset.balance(&s.user), first_amount);

    assert_eq!(
        s.client
            .try_claim_request(&request_id_1, &sig_1, &MAX_DEADLINE),
        Err(Ok(WithdrawalQueueError::TooEarly.into()))
    );

    s.asset.mock_all_auths().mint(&s.custodian, &second_amount);
    assert_eq!(
        s.client.claim_request(&request_id_1, &sig_1, &MAX_DEADLINE),
        second_amount
    );
    assert_eq!(s.client.total_claimed(), first_amount + second_amount);
    assert_eq!(s.asset.balance(&s.user), first_amount + second_amount);
}

#[test]
fn total_queued_and_claimed_track_shares_under_non_par_rate() {
    let s = setup();
    s.share.mock_all_auths().mint(&s.user, &USER_SHARES);

    let new_rate = RATE_ONE / 2;
    s.client.mock_all_auths().set_rate(&new_rate);

    let sink = Address::generate(&s.env);
    s.asset
        .mock_all_auths()
        .transfer(&s.custodian, &sink, &s.asset.balance(&s.custodian));
    assert_eq!(s.asset.balance(&s.custodian), 0);

    let first_shares = 300 * ONE_TOKEN;
    let second_shares = 200 * ONE_TOKEN;
    let (request_id_0, queued_0) = s
        .client
        .mock_all_auths()
        .request_withdrawal(&s.user, &first_shares);
    let (request_id_1, queued_1) = s
        .client
        .mock_all_auths()
        .request_withdrawal(&s.user, &second_shares);

    assert_eq!(queued_0, first_shares);
    assert_eq!(queued_1, first_shares + second_shares);
    assert_eq!(s.client.total_queued(), first_shares + second_shares);
    assert_eq!(s.client.total_claimed(), 0);

    let fund_0 = first_shares / 2;
    let fund_1 = second_shares / 2;

    let sig_0 = sign(&s, request_id_0, first_shares);
    let sig_1 = sign(&s, request_id_1, second_shares);

    assert!(!s.client.claimable(&request_id_0));
    assert!(!s.client.claimable(&request_id_1));

    s.asset.mock_all_auths().mint(&s.custodian, &fund_0);
    assert!(s.client.claimable(&request_id_0));
    assert!(!s.client.claimable(&request_id_1));

    assert_eq!(
        s.client.claim_request(&request_id_0, &sig_0, &MAX_DEADLINE),
        fund_0
    );
    assert_eq!(s.client.total_claimed(), first_shares);
    assert_eq!(s.asset.balance(&s.user), fund_0);
    assert!(!s.client.claimable(&request_id_0));

    assert!(!s.client.claimable(&request_id_1));
    s.asset.mock_all_auths().mint(&s.custodian, &fund_1);
    assert!(s.client.claimable(&request_id_1));

    assert_eq!(
        s.client.claim_request(&request_id_1, &sig_1, &MAX_DEADLINE),
        fund_1
    );
    assert_eq!(s.client.total_claimed(), first_shares + second_shares);
    assert_eq!(s.asset.balance(&s.user), fund_0 + fund_1);
    assert_eq!(s.share.balance(&s.client.address), 0);
}

#[test]
fn queued_request_pays_rate_in_force_at_claim() {
    let s = setup();
    s.share.mock_all_auths().mint(&s.user, &USER_SHARES);

    let sink = Address::generate(&s.env);
    s.asset
        .mock_all_auths()
        .transfer(&s.custodian, &sink, &s.asset.balance(&s.custodian));

    // Queued at par.
    let shares = 100 * ONE_TOKEN;
    let (request_id, _) = s
        .client
        .mock_all_auths()
        .request_withdrawal(&s.user, &shares);
    let sig = sign(&s, request_id, shares);

    // Half the assets cover the request only once the rate is cut to half.
    s.asset.mock_all_auths().mint(&s.custodian, &(shares / 2));
    assert!(!s.client.claimable(&request_id));

    s.client.mock_all_auths().set_rate(&(RATE_ONE / 2));
    assert!(s.client.claimable(&request_id));

    // Raising the rate again makes the same funding insufficient.
    s.client.mock_all_auths().set_rate(&RATE_ONE);
    assert!(!s.client.claimable(&request_id));
    assert_eq!(
        s.client.try_claim_request(&request_id, &sig, &MAX_DEADLINE),
        Err(Ok(WithdrawalQueueError::TooEarly.into()))
    );

    // A further cut lowers the payout of the request already queued.
    s.client.mock_all_auths().set_rate(&(RATE_ONE / 4));
    assert_eq!(
        s.client.claim_request(&request_id, &sig, &MAX_DEADLINE),
        shares / 4
    );
    assert_eq!(s.asset.balance(&s.user), shares / 4);
    assert_eq!(s.asset.balance(&s.custodian), shares / 4);
    assert_eq!(s.client.total_claimed(), shares);
    assert_eq!(s.share.balance(&s.client.address), 0);
}

#[test]
fn claimable_view() {
    let s = setup();
    s.share.mock_all_auths().mint(&s.user, &USER_SHARES);

    assert!(!s.client.claimable(&0));

    let sink = Address::generate(&s.env);
    s.asset
        .mock_all_auths()
        .transfer(&s.custodian, &sink, &s.asset.balance(&s.custodian));

    let requested_amount = 400 * ONE_TOKEN;
    let (request_id, _) = s
        .client
        .mock_all_auths()
        .request_withdrawal(&s.user, &requested_amount);

    assert!(!s.client.claimable(&request_id));

    s.asset
        .mock_all_auths()
        .mint(&s.custodian, &requested_amount);
    assert!(s.client.claimable(&request_id));

    let sig = sign(&s, request_id, requested_amount);
    s.client.claim_request(&request_id, &sig, &MAX_DEADLINE);
    assert!(!s.client.claimable(&request_id));
}

#[test]
fn claim_request_rejects_bad_signature() {
    let s = setup();
    s.share.mock_all_auths().mint(&s.user, &USER_SHARES);

    let requested_amount = 400 * ONE_TOKEN;
    let (request_id, _) = s
        .client
        .mock_all_auths()
        .request_withdrawal(&s.user, &requested_amount);

    let sig = sign(&s, request_id, requested_amount + 1);
    assert!(s
        .client
        .try_verify_request(&request_id, &sig, &MAX_DEADLINE)
        .is_err());
    assert!(s
        .client
        .try_claim_request(&request_id, &sig, &MAX_DEADLINE)
        .is_err());
}

#[test]
fn claim_request_cannot_be_claimed_twice() {
    let s = setup();
    s.share.mock_all_auths().mint(&s.user, &USER_SHARES);

    let requested_amount = 400 * ONE_TOKEN;
    let (request_id, _) = s
        .client
        .mock_all_auths()
        .request_withdrawal(&s.user, &requested_amount);

    let sig = sign(&s, request_id, requested_amount);
    s.client.claim_request(&request_id, &sig, &MAX_DEADLINE);

    assert_eq!(
        s.client.try_claim_request(&request_id, &sig, &MAX_DEADLINE),
        Err(Ok(RequestQueueError::AlreadyClaimed.into()))
    );
}

#[test]
fn claim_request_rejects_frozen_user() {
    let s = setup();
    s.share.mock_all_auths().mint(&s.user, &USER_SHARES);

    let requested_amount = 400 * ONE_TOKEN;
    let (request_id, _) = s
        .client
        .mock_all_auths()
        .request_withdrawal(&s.user, &requested_amount);
    // The voucher is signed while the user is still whitelisted.
    let sig = sign(&s, request_id, requested_amount);

    s.share.mock_all_auths().set_authorized(&s.user, &false);

    assert!(!s.client.claimable(&request_id));
    assert_eq!(
        s.client.try_claim_request(&request_id, &sig, &MAX_DEADLINE),
        Err(Ok(WithdrawalQueueError::UserFrozen.into()))
    );
    assert!(!s.client.withdrawal_request(&request_id).claimed);
    assert_eq!(s.client.total_claimed(), 0);
    assert_eq!(s.asset.balance(&s.user), 0);
    assert_eq!(s.asset.balance(&s.custodian), CUSTODIAN_FUNDING);
    assert_eq!(s.share.balance(&s.client.address), requested_amount);

    // Once whitelisted again, the same voucher pays.
    s.share.mock_all_auths().set_authorized(&s.user, &true);
    assert!(s.client.claimable(&request_id));
    assert_eq!(
        s.client.claim_request(&request_id, &sig, &MAX_DEADLINE),
        requested_amount
    );
    assert_eq!(s.asset.balance(&s.user), requested_amount);
    assert_eq!(s.share.balance(&s.client.address), 0);
}

#[test]
fn frozen_request_keeps_its_reserve_but_does_not_block_others() {
    let s = setup();
    let other = Address::generate(&s.env);
    s.share.mock_all_auths().mint(&s.user, &USER_SHARES);
    s.share.mock_all_auths().mint(&other, &USER_SHARES);

    let sink = Address::generate(&s.env);
    s.asset
        .mock_all_auths()
        .transfer(&s.custodian, &sink, &s.asset.balance(&s.custodian));

    let frozen_amount = 300 * ONE_TOKEN;
    let other_amount = 200 * ONE_TOKEN;
    let (frozen_id, _) = s
        .client
        .mock_all_auths()
        .request_withdrawal(&s.user, &frozen_amount);
    let (other_id, _) = s
        .client
        .mock_all_auths()
        .request_withdrawal(&other, &other_amount);
    let frozen_sig = sign(&s, frozen_id, frozen_amount);
    let other_sig = sign_for(&s, other_id, &other, other_amount);

    s.share.mock_all_auths().set_authorized(&s.user, &false);

    // The frozen request is still queued ahead, so the custodian must also
    // hold its amount before the later request is funded.
    s.asset.mock_all_auths().mint(&s.custodian, &other_amount);
    assert!(!s.client.claimable(&other_id));
    assert_eq!(
        s.client
            .try_claim_request(&other_id, &other_sig, &MAX_DEADLINE),
        Err(Ok(WithdrawalQueueError::TooEarly.into()))
    );

    s.asset.mock_all_auths().mint(&s.custodian, &frozen_amount);
    assert!(s.client.claimable(&other_id));
    assert_eq!(
        s.client.claim_request(&other_id, &other_sig, &MAX_DEADLINE),
        other_amount
    );
    assert_eq!(s.asset.balance(&other), other_amount);

    // The frozen request is still refused, and its reserve stays in custody.
    assert_eq!(
        s.client
            .try_claim_request(&frozen_id, &frozen_sig, &MAX_DEADLINE),
        Err(Ok(WithdrawalQueueError::UserFrozen.into()))
    );
    assert_eq!(s.asset.balance(&s.custodian), frozen_amount);
    assert_eq!(s.share.balance(&s.client.address), frozen_amount);
}

#[test]
fn user_without_share_trustline_counts_as_frozen() {
    let s = setup();
    // A classic account with no share-token trustline: `authorized` would trap,
    // and the check must treat it as frozen rather than fail.
    let account = Address::from_str(
        &s.env,
        "GAAZI4TCR3TY5OJHCTJC2A4QSY6CJWJH5IAJTGKIN2ER7LBNVKOCCWN7",
    );
    assert!(s.share.try_authorized(&account).is_err());

    let frozen = s.env.as_contract(&s.client.address, || {
        WithdrawalQueue::is_frozen(&s.env, &account)
    });
    assert!(frozen);
}

#[test]
fn verify_request_returns_digest_for_valid_signature() {
    let s = setup();
    s.share.mock_all_auths().mint(&s.user, &USER_SHARES);

    let requested_amount = 400 * ONE_TOKEN;
    let (request_id, _) = s
        .client
        .mock_all_auths()
        .request_withdrawal(&s.user, &requested_amount);

    let digest = s
        .client
        .digest(&request_id, &s.user, &requested_amount, &MAX_DEADLINE);
    let sig = sign(&s, request_id, requested_amount);
    assert_eq!(
        s.client.verify_request(&request_id, &sig, &MAX_DEADLINE),
        digest
    );
}

#[test]
fn set_custodian() {
    let s = setup();
    let new_custodian = Address::generate(&s.env);

    s.client.mock_all_auths().set_custodian(&new_custodian);
    assert_eq!(s.client.custodian(), new_custodian);
}

#[test]
fn set_verifier() {
    let s = setup();

    let new_key = SigningKey::from_bytes(&[9u8; 32]);
    let new_verifier = BytesN::from_array(&s.env, new_key.verifying_key().as_bytes());
    s.client
        .mock_all_auths()
        .set_verifier(&s.owner, &new_verifier);
    assert_eq!(s.client.verifier(), new_verifier);
}

#[test]
fn set_rate() {
    let s = setup();
    let new_rate = RATE_ONE / 4;

    s.client.mock_all_auths().set_rate(&new_rate);
    assert_eq!(s.client.rate(), new_rate);
}

#[test]
fn set_rate_invalid_rates() {
    let s = setup();

    assert_eq!(
        s.client.mock_all_auths().try_set_rate(&(RATE_ONE + 1)),
        Err(Ok(WithdrawalQueueError::InvalidRate.into()))
    );
    assert_eq!(
        s.client.mock_all_auths().try_set_rate(&0),
        Err(Ok(WithdrawalQueueError::InvalidRate.into()))
    );
    assert_eq!(
        s.client.mock_all_auths().try_set_rate(&-1),
        Err(Ok(WithdrawalQueueError::InvalidRate.into()))
    );
}

#[test]
fn set_rate_can_be_called_repeatedly() {
    let s = setup();

    // Down, up, back to par (ends shutdown), then into shutdown again.
    for rate in [
        RATE_ONE / 4,
        RATE_ONE / 8,
        RATE_ONE / 2,
        RATE_ONE,
        RATE_ONE / 3,
    ] {
        s.client.mock_all_auths().set_rate(&rate);
        assert_eq!(s.client.rate(), rate);
    }

    // Above par is still rejected after earlier calls.
    assert_eq!(
        s.client.mock_all_auths().try_set_rate(&(RATE_ONE + 1)),
        Err(Ok(WithdrawalQueueError::InvalidRate.into()))
    );
    assert_eq!(s.client.rate(), RATE_ONE / 3);
}

#[test]
fn pauses() {
    let s = setup();
    s.share.mock_all_auths().mint(&s.user, &USER_SHARES);

    s.client.mock_all_auths().pause(&s.owner);
    assert!(s.client.paused());

    let requested_amount = 400 * ONE_TOKEN;
    assert_eq!(
        s.client.try_request_withdrawal(&s.user, &requested_amount),
        Err(Ok(PausableError::EnforcedPause.into()))
    );

    s.client.mock_all_auths().unpause(&s.owner);
    assert!(!s.client.paused());

    let (request_id, _) = s
        .client
        .mock_all_auths()
        .request_withdrawal(&s.user, &requested_amount);
    assert_eq!(request_id, 0);
}

#[test]
fn only_owner_methods_reject_missing_owner_auth() {
    let s = setup();

    let new_custodian = Address::generate(&s.env);
    let new_verifier = BytesN::from_array(&s.env, &[0u8; 32]);
    let wasm_hash = BytesN::from_array(&s.env, &[0u8; 32]);

    assert!(s.client.try_set_custodian(&new_custodian).is_err());
    assert!(s.client.try_set_rate(&(RATE_ONE / 2)).is_err());
    assert!(s.client.try_set_verifier(&s.owner, &new_verifier).is_err());
    assert!(s.client.try_pause(&s.owner).is_err());
    assert!(s.client.try_unpause(&s.owner).is_err());
    assert!(s.client.try_upgrade(&wasm_hash, &s.owner).is_err());
}
