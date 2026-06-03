use soroban_sdk::{contractevent, Address, BytesN};

#[contractevent]
#[derive(Clone)]
pub struct DepositRequested {
    #[topic]
    pub request_id: u128,
    #[topic]
    pub user: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone)]
pub struct RequestClaimed {
    #[topic]
    pub request_id: u128,
    #[topic]
    pub user: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone)]
pub struct CustodianSet {
    #[topic]
    pub new_custodian: Address,
}

#[contractevent]
#[derive(Clone)]
pub struct VerifierSet {
    #[topic]
    pub new_verifier: BytesN<32>,
}
