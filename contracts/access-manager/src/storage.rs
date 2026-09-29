use soroban_sdk::{contracttype, xdr::ToXdr, Address, BytesN, Env, Symbol, Val, Vec};
use ttl::{extend_persistent, DAY_IN_LEDGERS};

// ################## CONSTANTS ##################

/// How long (seconds) a scheduled operation stays executable after it becomes
/// ready before it expires and must be scheduled again. Mirrors the one-week
/// expiration of OpenZeppelin's `AccessManager`.
pub const EXPIRATION: u64 = 7 * 24 * 60 * 60;

/// Assumed ledger close time in seconds, used to size a scheduled operation's
/// temporary-storage TTL from its wall-clock validity window. Soroban targets
/// ~5s; if ledgers close slower the entry merely lives a little longer.
const LEDGER_SECONDS: u64 = 5;

/// The super-role. Members of `ADMIN_ROLE` can administer every role and every
/// target. It is the default admin of every role and the default required role
/// of every (yet unconfigured) target function. Equivalent to OpenZeppelin's
/// `ADMIN_ROLE` (`0`).
pub fn admin_role(e: &Env) -> Symbol {
    Symbol::new(e, "ADMIN")
}

/// The open role. Every account is implicitly a member of `PUBLIC_ROLE` with a
/// zero execution delay. Assign it to a target function to make that function
/// callable by anyone through the manager. Equivalent to OpenZeppelin's
/// `PUBLIC_ROLE` (`type(uint64).max`).
pub fn public_role(e: &Env) -> Symbol {
    Symbol::new(e, "PUBLIC")
}

// ################## TYPES ##################

/// A single account's membership of a role.
#[contracttype]
#[derive(Clone)]
pub struct Membership {
    /// Ledger timestamp (seconds) at which the membership becomes effective.
    /// A grant subject to a grant delay is recorded with a future `since`.
    pub since: u64,
    /// Execution delay (seconds) imposed on this account when acting under the
    /// role. A non-zero delay means the account must schedule its calls via
    /// [`crate::AccessManager::schedule`], and may not use the manager's own
    /// admin functions under the role (those cannot be scheduled).
    pub execution_delay: u64,
}

/// Result of [`crate::AccessManager::has_role`].
#[contracttype]
#[derive(Clone)]
pub struct RoleStatus {
    /// Whether the account is an effective member of the role right now.
    pub is_member: bool,
    /// The execution delay attached to the membership (`0` if not a member).
    pub execution_delay: u64,
}

/// Result of [`crate::AccessManager::can_call`].
#[contracttype]
#[derive(Clone)]
pub struct CanCall {
    /// Whether the call can be performed immediately via
    /// [`crate::AccessManager::execute`].
    pub immediate: bool,
    /// The execution delay that would apply. `0` when the caller is allowed
    /// immediately or not allowed at all; non-zero when the caller holds the
    /// required role but only behind an execution delay.
    pub delay: u64,
}

/// A scheduled, delayed operation awaiting execution.
#[contracttype]
#[derive(Clone)]
pub struct Schedule {
    /// Ledger timestamp (seconds) at which the operation becomes executable. A
    /// value of `0` marks a slot that has been executed or canceled while
    /// retaining its `nonce`.
    pub timepoint: u64,
    /// Monotonic counter incremented each time this operation id is scheduled,
    /// distinguishing successive schedules of identical parameters.
    pub nonce: u32,
}

/// The (caller, target, function, args) tuple that uniquely identifies a
/// schedulable operation. Hashed to produce the operation id.
#[contracttype]
#[derive(Clone)]
pub struct Operation {
    pub caller: Address,
    pub target: Address,
    pub function: Symbol,
    pub args: Vec<Val>,
}

#[contracttype]
pub enum DataKey {
    /// (account, role) -> Membership
    RoleMember(Address, Symbol),
    /// operation id -> Schedule (temporary; TTL sized to outlive its window)
    ScheduledOp(BytesN<32>),
    /// role -> admin role (who may grant/revoke `role`)
    RoleAdmin(Symbol),
    /// role -> guardian role (reserved for cancelling scheduled operations)
    RoleGuardian(Symbol),
    /// role -> grant delay in seconds
    RoleGrantDelay(Symbol),
    /// (target, function) -> required role
    TargetFunctionRole(Address, Symbol),
    /// target -> closed flag
    TargetClosed(Address),
    /// target -> admin delay in seconds (reserved for scheduling)
    TargetAdminDelay(Address),
}

// ################## ROLE MEMBERSHIP ##################

pub fn get_membership(e: &Env, account: &Address, role: &Symbol) -> Option<Membership> {
    let key = DataKey::RoleMember(account.clone(), role.clone());
    e.storage()
        .persistent()
        .get(&key)
        .inspect(|_| extend_persistent(e, &key))
}

pub fn set_membership(e: &Env, account: &Address, role: &Symbol, membership: &Membership) {
    let key = DataKey::RoleMember(account.clone(), role.clone());
    e.storage().persistent().set(&key, membership);
    extend_persistent(e, &key);
}

pub fn remove_membership(e: &Env, account: &Address, role: &Symbol) {
    e.storage()
        .persistent()
        .remove(&DataKey::RoleMember(account.clone(), role.clone()));
}

/// Returns whether `account` is an effective member of `role` and the execution
/// delay attached to that membership. `PUBLIC_ROLE` matches every account.
pub fn role_status(e: &Env, account: &Address, role: &Symbol) -> RoleStatus {
    if *role == public_role(e) {
        return RoleStatus {
            is_member: true,
            execution_delay: 0,
        };
    }

    match get_membership(e, account, role) {
        Some(m) if e.ledger().timestamp() >= m.since => RoleStatus {
            is_member: true,
            execution_delay: m.execution_delay,
        },
        _ => RoleStatus {
            is_member: false,
            execution_delay: 0,
        },
    }
}

// ################## ROLE CONFIG ##################

/// The admin role of `role`, defaulting to `ADMIN_ROLE` when unset.
pub fn get_role_admin(e: &Env, role: &Symbol) -> Symbol {
    let key = DataKey::RoleAdmin(role.clone());
    e.storage()
        .persistent()
        .get(&key)
        .inspect(|_| extend_persistent(e, &key))
        .unwrap_or_else(|| admin_role(e))
}

pub fn set_role_admin(e: &Env, role: &Symbol, admin: &Symbol) {
    let key = DataKey::RoleAdmin(role.clone());
    e.storage().persistent().set(&key, admin);
    extend_persistent(e, &key);
}

/// The guardian role of `role`, defaulting to `ADMIN_ROLE` when unset.
pub fn get_role_guardian(e: &Env, role: &Symbol) -> Symbol {
    let key = DataKey::RoleGuardian(role.clone());
    e.storage()
        .persistent()
        .get(&key)
        .inspect(|_| extend_persistent(e, &key))
        .unwrap_or_else(|| admin_role(e))
}

pub fn set_role_guardian(e: &Env, role: &Symbol, guardian: &Symbol) {
    let key = DataKey::RoleGuardian(role.clone());
    e.storage().persistent().set(&key, guardian);
    extend_persistent(e, &key);
}

/// The grant delay of `role` in seconds, defaulting to `0`.
pub fn get_role_grant_delay(e: &Env, role: &Symbol) -> u32 {
    let key = DataKey::RoleGrantDelay(role.clone());
    e.storage()
        .persistent()
        .get(&key)
        .inspect(|_| extend_persistent(e, &key))
        .unwrap_or(0)
}

pub fn set_role_grant_delay(e: &Env, role: &Symbol, delay: u32) {
    let key = DataKey::RoleGrantDelay(role.clone());
    e.storage().persistent().set(&key, &delay);
    extend_persistent(e, &key);
}

// ################## TARGET CONFIG ##################

/// The role required to call `function` on `target`, defaulting to `ADMIN_ROLE`
/// so that unconfigured functions are admin-only.
pub fn get_target_function_role(e: &Env, target: &Address, function: &Symbol) -> Symbol {
    let key = DataKey::TargetFunctionRole(target.clone(), function.clone());
    e.storage()
        .persistent()
        .get(&key)
        .inspect(|_| extend_persistent(e, &key))
        .unwrap_or_else(|| admin_role(e))
}

pub fn set_target_function_role(e: &Env, target: &Address, function: &Symbol, role: &Symbol) {
    let key = DataKey::TargetFunctionRole(target.clone(), function.clone());
    e.storage().persistent().set(&key, role);
    extend_persistent(e, &key);
}

pub fn is_target_closed(e: &Env, target: &Address) -> bool {
    let key = DataKey::TargetClosed(target.clone());
    e.storage()
        .persistent()
        .get(&key)
        .inspect(|_| extend_persistent(e, &key))
        .unwrap_or(false)
}

pub fn set_target_closed(e: &Env, target: &Address, closed: bool) {
    let key = DataKey::TargetClosed(target.clone());
    e.storage().persistent().set(&key, &closed);
    extend_persistent(e, &key);
}

/// The admin delay of `target` in seconds, defaulting to `0`. Stored only;
/// nothing enforces it.
pub fn get_target_admin_delay(e: &Env, target: &Address) -> u32 {
    let key = DataKey::TargetAdminDelay(target.clone());
    e.storage()
        .persistent()
        .get(&key)
        .inspect(|_| extend_persistent(e, &key))
        .unwrap_or(0)
}

pub fn set_target_admin_delay(e: &Env, target: &Address, delay: u32) {
    let key = DataKey::TargetAdminDelay(target.clone());
    e.storage().persistent().set(&key, &delay);
    extend_persistent(e, &key);
}

/// Computes whether `caller` may call `function` on `target` right now.
pub fn can_call(e: &Env, caller: &Address, target: &Address, function: &Symbol) -> CanCall {
    if is_target_closed(e, target) {
        return CanCall {
            immediate: false,
            delay: 0,
        };
    }

    let role = get_target_function_role(e, target, function);
    let status = role_status(e, caller, &role);
    if !status.is_member {
        return CanCall {
            immediate: false,
            delay: 0,
        };
    }

    CanCall {
        immediate: status.execution_delay == 0,
        delay: status.execution_delay,
    }
}

// ################## SCHEDULING ##################

/// Deterministic identifier of the operation `caller` wants to run: a hash over
/// `(caller, target, function, args)`. The caller is part of the preimage so
/// that two accounts scheduling the same call get distinct ids.
pub fn hash_operation(
    e: &Env,
    caller: &Address,
    target: &Address,
    function: &Symbol,
    args: &Vec<Val>,
) -> BytesN<32> {
    let operation = Operation {
        caller: caller.clone(),
        target: target.clone(),
        function: function.clone(),
        args: args.clone(),
    };
    e.crypto().sha256(&operation.to_xdr(e)).into()
}

/// Whether a non-zero `timepoint` lies far enough in the past that its
/// operation can no longer be executed.
pub fn is_expired(e: &Env, timepoint: u64) -> bool {
    timepoint != 0 && e.ledger().timestamp() >= timepoint + EXPIRATION
}

pub fn get_schedule_entry(e: &Env, id: &BytesN<32>) -> Option<Schedule> {
    e.storage()
        .temporary()
        .get(&DataKey::ScheduledOp(id.clone()))
}

/// Ledgers a scheduled-operation entry should live for, sized from its own
/// validity window. An active entry (`timepoint != 0`) must outlive its
/// execution window — from now until `timepoint + EXPIRATION` — so it can never
/// be reclaimed while still executable. A consumed/canceled slot (`timepoint
/// == 0`) only lingers to keep its nonce readable for an imminent re-schedule;
/// once that lapses the nonce resets, which is harmless as the operation is long
/// dead. Schedule entries are temporary, and the host refuses to extend a
/// temporary entry past the network max entry TTL (it only clamps persistent
/// ones), so a schedule horizon beyond that (~6 months) is rejected rather
/// than silently lost.
fn schedule_ttl(e: &Env, timepoint: u64) -> u32 {
    let seconds = if timepoint == 0 {
        EXPIRATION
    } else {
        timepoint.saturating_sub(e.ledger().timestamp()) + EXPIRATION
    };
    // Round up to ledgers and add a day of slack against faster-than-assumed
    // ledger closes.
    let ledgers = seconds / LEDGER_SECONDS + u64::from(DAY_IN_LEDGERS);
    ledgers.min(u64::from(u32::MAX)) as u32
}

pub fn set_schedule_entry(e: &Env, id: &BytesN<32>, timepoint: u64, nonce: u32) {
    let key = DataKey::ScheduledOp(id.clone());
    let live_for = schedule_ttl(e, timepoint);
    e.storage()
        .temporary()
        .set(&key, &Schedule { timepoint, nonce });
    e.storage().temporary().extend_ttl(&key, live_for, live_for);
}

/// The timepoint at which operation `id` becomes (or became) executable, or `0`
/// if it is not scheduled or has expired.
pub fn get_schedule(e: &Env, id: &BytesN<32>) -> u64 {
    match get_schedule_entry(e, id) {
        Some(s) if s.timepoint != 0 && !is_expired(e, s.timepoint) => s.timepoint,
        _ => 0,
    }
}

/// The latest nonce assigned to operation `id` (`0` if it was never scheduled).
pub fn get_nonce(e: &Env, id: &BytesN<32>) -> u32 {
    get_schedule_entry(e, id).map_or(0, |s| s.nonce)
}
