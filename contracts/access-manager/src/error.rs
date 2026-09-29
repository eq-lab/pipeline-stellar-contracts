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
    /// `PUBLIC_ROLE` cannot be granted, revoked or renounced: every account
    /// holds it implicitly.
    RoleIsBuiltin = 3,
    /// The caller holds the admin role of the action only with a non-zero
    /// execution delay. The manager's own functions cannot be scheduled, so
    /// only members with no delay may call them.
    ExecutionDelayRequired = 4,
    /// An account tried to renounce a role on behalf of a different account.
    BadRenounceConfirmation = 5,
    /// No scheduled operation exists for the given parameters (it was never
    /// scheduled, or has already been executed or canceled).
    OperationNotScheduled = 6,
    /// The scheduled operation exists but its delay has not yet elapsed.
    OperationNotReady = 7,
    /// The scheduled operation has expired and can no longer be executed; it
    /// must be scheduled again.
    OperationExpired = 8,
    /// An operation with the same parameters is already scheduled and still
    /// pending.
    OperationAlreadyScheduled = 9,
    /// The requested execution time is sooner than the caller's execution delay
    /// allows.
    InvalidScheduleTime = 10,
    /// The account attempting to cancel a scheduled operation is neither its
    /// scheduler, an admin, nor a guardian of the required role.
    UnauthorizedCancel = 11,
}
