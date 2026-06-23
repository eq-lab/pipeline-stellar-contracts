use soroban_sdk::{contractevent, Address, BytesN};

#[contractevent]
#[derive(Clone)]
pub struct WithdrawalRequested {
    #[topic]
    pub withdrawer: Address,
    #[topic]
    pub request_id: u128,
    pub amount: i128,
    pub queued: i128,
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

#[contractevent]
#[derive(Clone)]
pub struct RateSet {
    pub new_rate: i128,
}
