use soroban_sdk::{contracttype, Address, BytesN};

#[contracttype]
#[derive(Clone)]
pub struct Request {
    pub user: Address,
    pub amount: i128,
    pub timestamp: u64,
    pub claimed: bool,
}

#[contracttype]
#[derive(Clone)]
pub struct Voucher {
    pub request_id: u128,
    pub sender: Address,
    pub amount: i128,
    pub deadline: u64,
}

#[contracttype]
#[derive(Clone)]
pub struct Domain {
    pub contract_separator: Address,
    pub network_id: BytesN<32>,
}
