use soroban_sdk::{panic_with_error, xdr::ToXdr, Address, Bytes, BytesN, Env};

use crate::{
    error::RequestQueueError,
    storage,
    types::{Domain, Voucher},
};

pub fn domain_separator(e: &Env) -> BytesN<32> {
    let domain = Domain {
        contract_separator: e.current_contract_address(),
        network_id: e.ledger().network_id(),
    };
    e.crypto().sha256(&domain.to_xdr(e)).into()
}

pub fn digest(
    e: &Env,
    request_id: u128,
    sender: Address,
    amount: i128,
    deadline: u64,
) -> BytesN<32> {
    let domain_separator: Bytes = domain_separator(e).into();
    let voucher: Bytes = e
        .crypto()
        .sha256(
            &Voucher {
                request_id,
                sender,
                amount,
                deadline,
            }
            .to_xdr(e),
        )
        .into();
    let mut combined = Bytes::new(e);
    combined.append(&domain_separator);
    combined.append(&voucher);
    e.crypto().sha256(&combined).into()
}

pub fn verify_request(
    e: &Env,
    request_id: u128,
    signature: BytesN<64>,
    deadline: u64,
) -> BytesN<32> {
    let request = storage::get_request(e, request_id);
    let digest = digest(e, request_id, request.user, request.amount, deadline);
    let message: Bytes = digest.clone().into();
    e.crypto()
        .ed25519_verify(&storage::verifier(e), &message, &signature);

    if e.ledger().timestamp() > deadline {
        panic_with_error!(e, RequestQueueError::DeadlineExpired);
    }

    digest
}
