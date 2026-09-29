use soroban_sdk::contracterror;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum DealTokenFactoryError {
    /// An issuer is a contract address; a classic asset needs a classic
    /// (`G...`) issuer account.
    IssuerMustBeAccount = 1,
    /// Deal codes are four digits: `loan_id` must be at most 9999.
    LoanIdTooLarge = 2,
    /// The loan already has a registered deal.
    AlreadyRegistered = 3,
    /// The loan has no registered deal.
    NotRegistered = 4,
    /// A deal token's SAC admin is not this contract: the issuer has not
    /// signed `set_admin(factory)` yet.
    AdminNotFactory = 5,
    /// A mirrored amount did not fit in an `i128`.
    AmountOverflow = 6,
}
