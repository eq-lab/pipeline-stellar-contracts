use soroban_sdk::{panic_with_error, BytesN, Env};

use crate::{
    crypto,
    error::RequestQueueError,
    event::{RequestClaimed, RequestEnqueued},
    storage,
    types::Request,
};

pub fn enqueue_request(e: &Env, request: Request) -> u128 {
    let request_id = storage::next_request_id(e);
    storage::save_request(e, request_id, &request);
    storage::set_next_request_id(e, request_id + 1);

    RequestEnqueued {
        request_id,
        user: request.user.clone(),
        amount: request.amount,
    }
    .publish(e);

    request_id
}

pub fn claim_request(e: &Env, request_id: u128, signature: BytesN<64>, deadline: u64) -> Request {
    let mut request = storage::get_request(e, request_id);

    if request.claimed {
        panic_with_error!(e, RequestQueueError::AlreadyClaimed);
    }

    crypto::verify_request(e, request_id, signature, deadline);

    request.claimed = true;
    storage::save_request(e, request_id, &request);

    RequestClaimed {
        request_id,
        user: request.user.clone(),
        amount: request.amount,
    }
    .publish(e);

    request
}
