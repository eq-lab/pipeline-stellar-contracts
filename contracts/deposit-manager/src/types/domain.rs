use soroban_sdk::{contracttype, Address, BytesN};

#[contracttype]
#[derive(Clone)]
pub struct Domain {
    pub contract_separator: Address,
    pub network_id: BytesN<32>,
}
