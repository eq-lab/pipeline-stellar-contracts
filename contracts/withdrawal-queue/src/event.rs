use soroban_sdk::{contractevent, Address, BytesN};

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
