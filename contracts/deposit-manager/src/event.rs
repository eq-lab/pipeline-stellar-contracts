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
pub struct RateLimitApplied {
    pub timestamp: u64,
    pub updated_window_cumulative_mint: i128,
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
pub struct MinDepositSet {
    pub new_min_deposit: i128,
}

#[contractevent]
#[derive(Clone)]
pub struct TxLimitIncreased {
    pub new_tx_limit: i128,
}

#[contractevent]
#[derive(Clone)]
pub struct TxLimitDecreased {
    pub new_tx_limit: i128,
}

#[contractevent]
#[derive(Clone)]
pub struct WindowLimitIncreased {
    pub new_window_limit: i128,
}

#[contractevent]
#[derive(Clone)]
pub struct WindowLimitDecreased {
    pub new_window_limit: i128,
}
