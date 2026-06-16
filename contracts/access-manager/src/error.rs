use soroban_sdk::contracterror;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum AccessManagerError {
    /// The caller is not allowed to perform the requested action.
    Unauthorized = 1,
    /// The target contract is closed and rejects all calls routed through the
    /// manager.
    TargetClosed = 2,
    /// `ADMIN_ROLE` / `PUBLIC_ROLE` cannot be granted, revoked or used as a
    /// regular role in this context.
    RoleIsBuiltin = 3,
    /// The caller holds the role but only with a non-zero execution delay. Such
    /// calls must be scheduled, which this manager does not implement.
    ExecutionDelayRequired = 4,
    /// An account tried to renounce a role on behalf of a different account.
    BadRenounceConfirmation = 5,
}
