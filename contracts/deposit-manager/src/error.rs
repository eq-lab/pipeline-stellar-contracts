use soroban_sdk::contracterror;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum DepositManagerError {
    NotInitialized = 1,
    LessThanMinDeposit = 2,
    ExceedsTxLimit = 3,
    ExceedsWindowLimit = 4,
    WrongValue = 5,
}
