use soroban_sdk::contracterror;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum DealTokenFactoryError {
    /// An issuer is a contract address; a classic asset needs a classic
    /// (`G...`) issuer account.
    IssuerMustBeAccount = 1,
    /// `loan_id` exceeds [`crate::MAX_LOAN_ID`], the most a 12-character
    /// deal code can carry.
    LoanIdTooLarge = 2,
    /// The loan already has a registered deal.
    AlreadyRegistered = 3,
    /// The loan has no registered deal.
    NotRegistered = 4,
    /// The DEBT SAC's admin is neither this contract nor the issuer: the
    /// issuer handed it elsewhere, so this contract cannot take it.
    AdminNotFactory = 5,
    /// A mirrored amount did not fit in an `i128`.
    AmountOverflow = 6,
}
