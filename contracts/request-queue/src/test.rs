#![cfg(test)]

use super::*;
use ed25519_dalek::{Signer, SigningKey};
use soroban_sdk::{
    contract, contractimpl,
    testutils::{Address as _, Ledger as _},
    Address, BytesN, Env,
};

#[contract]
struct RequestQueueMock;

#[contractimpl]
impl RequestQueueMock {
    pub fn __constructor(e: &Env, verifier: BytesN<32>) {
        set_verifier(e, &verifier);
    }

    pub fn enqueue(e: &Env, user: Address, amount: i128) -> u128 {
        enqueue_request(
            e,
            Request {
                user,
                amount,
                timestamp: e.ledger().timestamp(),
                claimed: false,
            },
        )
    }

    pub fn claim(e: &Env, request_id: u128, signature: BytesN<64>, deadline: u64) -> Request {
        claim_request(e, request_id, signature, deadline)
    }
}

#[contractimpl(contracttrait)]
impl RequestQueue for RequestQueueMock {
    fn set_verifier(e: &Env, _caller: Address, new_verifier: BytesN<32>) {
        set_verifier(e, &new_verifier);
    }
}

struct Setup<'a> {
    env: Env,
    user: Address,
    signing_key: SigningKey,
    client: RequestQueueMockClient<'a>,
}

fn setup<'a>() -> Setup<'a> {
    let env = Env::default();
    env.mock_all_auths();

    let user = Address::generate(&env);
    let signing_key = SigningKey::from_bytes(&[1u8; 32]);
    let verifier = BytesN::from_array(&env, signing_key.verifying_key().as_bytes());

    let contract_id = env.register(RequestQueueMock, (verifier,));

    Setup {
        env: env.clone(),
        user,
        signing_key,
        client: RequestQueueMockClient::new(&env, &contract_id),
    }
}

const DEADLINE: u64 = 1_000;

fn sign(s: &Setup, request_id: u128, user: &Address, amount: i128, deadline: u64) -> BytesN<64> {
    let digest = s.client.digest(&request_id, user, &amount, &deadline);
    let signature = s.signing_key.sign(&digest.to_array());
    BytesN::from_array(&s.env, &signature.to_bytes())
}

#[test]
fn enqueue_assigns_sequential_ids_and_stores_request() {
    let s = setup();

    assert_eq!(s.client.enqueue(&s.user, &400), 0);
    assert_eq!(s.client.enqueue(&s.user, &100), 1);

    let request = s.client.get_request(&0);
    assert_eq!(request.user, s.user);
    assert_eq!(request.amount, 400);
    assert!(!request.claimed);
}

#[test]
fn claim_with_valid_signature_marks_claimed_and_returns_request() {
    let s = setup();
    let id = s.client.enqueue(&s.user, &400);
    let sig = sign(&s, id, &s.user, 400, DEADLINE);

    let claimed = s.client.claim(&id, &sig, &DEADLINE);

    assert_eq!(claimed.amount, 400);
    assert!(claimed.claimed);
    assert!(s.client.get_request(&id).claimed);
}

#[test]
fn claim_rejects_bad_signature() {
    let s = setup();
    let id = s.client.enqueue(&s.user, &400);
    let sig = sign(&s, id, &s.user, 999, DEADLINE);

    // A bad signature fails inside `ed25519_verify`, which surfaces as a host
    // (crypto) error rather than a contract error.
    assert!(s.client.try_claim(&id, &sig, &DEADLINE).is_err());
}

#[test]
fn claim_cannot_happen_twice() {
    let s = setup();
    let id = s.client.enqueue(&s.user, &400);
    let sig = sign(&s, id, &s.user, 400, DEADLINE);

    s.client.claim(&id, &sig, &DEADLINE);

    match s.client.try_claim(&id, &sig, &DEADLINE) {
        Err(Ok(e)) => assert_eq!(e, RequestQueueError::AlreadyClaimed.into()),
        _ => panic!("expected AlreadyClaimed error on second claim"),
    }
}

#[test]
fn verify_request_returns_digest_for_valid_signature() {
    let s = setup();
    let id = s.client.enqueue(&s.user, &400);
    let sig = sign(&s, id, &s.user, 400, DEADLINE);

    assert_eq!(
        s.client.verify_request(&id, &sig, &DEADLINE),
        s.client.digest(&id, &s.user, &400, &DEADLINE)
    );
}

#[test]
fn claim_rejects_expired_deadline() {
    let s = setup();
    let id = s.client.enqueue(&s.user, &400);
    let sig = sign(&s, id, &s.user, 400, DEADLINE);

    // Advance the ledger past the signed deadline.
    s.env.ledger().set_timestamp(DEADLINE + 1);

    match s.client.try_claim(&id, &sig, &DEADLINE) {
        Err(Ok(e)) => assert_eq!(e, RequestQueueError::DeadlineExpired.into()),
        _ => panic!("expected DeadlineExpired error past the deadline"),
    }
}

#[test]
fn claim_succeeds_at_exact_deadline() {
    let s = setup();
    let id = s.client.enqueue(&s.user, &400);
    let sig = sign(&s, id, &s.user, 400, DEADLINE);

    // Claiming at exactly the deadline is still allowed.
    s.env.ledger().set_timestamp(DEADLINE);

    let claimed = s.client.claim(&id, &sig, &DEADLINE);
    assert!(claimed.claimed);
}

#[test]
fn set_verifier_rotates_the_signing_key() {
    let s = setup();
    let id = s.client.enqueue(&s.user, &400);
    let caller = Address::generate(&s.env);

    let new_key = SigningKey::from_bytes(&[9u8; 32]);
    let new_verifier = BytesN::from_array(&s.env, new_key.verifying_key().as_bytes());
    s.client.set_verifier(&caller, &new_verifier);
    assert_eq!(s.client.verifier(), new_verifier);

    let digest = s.client.digest(&id, &s.user, &400, &DEADLINE);
    let signature = new_key.sign(&digest.to_array());
    let sig = BytesN::from_array(&s.env, &signature.to_bytes());
    let claimed = s.client.claim(&id, &sig, &DEADLINE);
    assert!(claimed.claimed);
}
