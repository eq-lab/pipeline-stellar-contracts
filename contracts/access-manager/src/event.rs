use soroban_sdk::{contractevent, Address, String, Symbol};

/// Emitted when a role is granted to an account (or its parameters updated).
///
/// * topics - `["role_granted", role: Symbol, account: Address]`
/// * data - `[execution_delay: u32, since: u64, new_member: bool]`
#[contractevent]
#[derive(Clone)]
pub struct RoleGranted {
    #[topic]
    pub role: Symbol,
    #[topic]
    pub account: Address,
    pub execution_delay: u32,
    pub since: u64,
    pub new_member: bool,
}

/// Emitted when a role is revoked from (or renounced by) an account.
///
/// * topics - `["role_revoked", role: Symbol, account: Address]`
#[contractevent]
#[derive(Clone)]
pub struct RoleRevoked {
    #[topic]
    pub role: Symbol,
    #[topic]
    pub account: Address,
}

/// Emitted when the admin role of a role changes.
///
/// * topics - `["role_admin_changed", role: Symbol]`
/// * data - `[admin_role: Symbol]`
#[contractevent]
#[derive(Clone)]
pub struct RoleAdminChanged {
    #[topic]
    pub role: Symbol,
    pub admin_role: Symbol,
}

/// Emitted when the guardian role of a role changes.
///
/// * topics - `["role_guardian_changed", role: Symbol]`
/// * data - `[guardian: Symbol]`
#[contractevent]
#[derive(Clone)]
pub struct RoleGuardianChanged {
    #[topic]
    pub role: Symbol,
    pub guardian: Symbol,
}

/// Emitted when the grant delay of a role changes.
///
/// * topics - `["role_grant_delay_changed", role: Symbol]`
/// * data - `[delay: u32]`
#[contractevent]
#[derive(Clone)]
pub struct RoleGrantDelayChanged {
    #[topic]
    pub role: Symbol,
    pub delay: u32,
}

/// Emitted when a human-readable label is attached to a role.
///
/// * topics - `["role_labeled", role: Symbol]`
/// * data - `[label: String]`
#[contractevent]
#[derive(Clone)]
pub struct RoleLabeled {
    #[topic]
    pub role: Symbol,
    pub label: String,
}

/// Emitted when the role required to call a function on a target changes.
///
/// * topics - `["target_function_role_updated", target: Address, function: Symbol]`
/// * data - `[role: Symbol]`
#[contractevent]
#[derive(Clone)]
pub struct TargetFunctionRoleUpdated {
    #[topic]
    pub target: Address,
    #[topic]
    pub function: Symbol,
    pub role: Symbol,
}

/// Emitted when a target is opened or closed.
///
/// * topics - `["target_closed", target: Address]`
/// * data - `[closed: bool]`
#[contractevent]
#[derive(Clone)]
pub struct TargetClosed {
    #[topic]
    pub target: Address,
    pub closed: bool,
}

/// Emitted when the admin delay of a target changes.
///
/// * topics - `["target_admin_delay_updated", target: Address]`
/// * data - `[delay: u32]`
#[contractevent]
#[derive(Clone)]
pub struct TargetAdminDelayUpdated {
    #[topic]
    pub target: Address,
    pub delay: u32,
}

/// Emitted when the manager relays a call to a target on behalf of a caller.
///
/// * topics - `["operation_executed", target: Address, function: Symbol, caller: Address]`
#[contractevent]
#[derive(Clone)]
pub struct OperationExecuted {
    #[topic]
    pub target: Address,
    #[topic]
    pub function: Symbol,
    #[topic]
    pub caller: Address,
}
