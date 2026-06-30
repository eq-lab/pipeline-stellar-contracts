#![no_std]
mod crypto;
mod error;
mod event;
mod queue;
mod storage;
mod types;

#[cfg(test)]
mod test;

use soroban_sdk::{contracttrait, Address, BytesN, Env};

pub use crypto::{digest, domain_separator, verify_request};
pub use error::RequestQueueError;
pub use event::{RequestClaimed, RequestEnqueued};
pub use queue::{claim_request, enqueue_request};
pub use storage::{get_request, next_request_id, set_verifier, verifier, DataKey};
pub use types::{Domain, Request, Voucher};

#[contracttrait]
pub trait RequestQueue {
    fn get_request(e: &Env, request_id: u128) -> Request {
        storage::get_request(e, request_id)
    }

    fn next_request_id(e: &Env) -> u128 {
        storage::next_request_id(e)
    }

    fn verifier(e: &Env) -> BytesN<32> {
        storage::verifier(e)
    }

    fn domain_separator(e: &Env) -> BytesN<32> {
        crypto::domain_separator(e)
    }

    fn digest(
        e: &Env,
        request_id: u128,
        sender: Address,
        amount: i128,
        deadline: u64,
    ) -> BytesN<32> {
        crypto::digest(e, request_id, sender, amount, deadline)
    }

    fn verify_request(
        e: &Env,
        request_id: u128,
        signature: BytesN<64>,
        deadline: u64,
    ) -> BytesN<32> {
        crypto::verify_request(e, request_id, signature, deadline)
    }

    fn set_verifier(e: &Env, caller: Address, new_verifier: BytesN<32>);
}
