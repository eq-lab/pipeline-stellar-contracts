use soroban_sdk::contracterror;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum WithdrawalQueueError {
    NotInitialized = 1,
    TooEarly = 2,
    InvalidRate = 3,
    InvalidAmount = 4,
    AlreadyInShutdown = 5,
}
