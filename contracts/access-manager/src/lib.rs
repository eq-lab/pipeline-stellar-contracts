#![no_std]
use soroban_sdk::{
    contract, contractimpl, panic_with_error, Address, BytesN, Env, Symbol, Val, Vec,
};
use ttl::extend_instance;

mod error;
mod event;
mod storage;

pub use error::AccessManagerError;
pub use storage::{CanCall, Membership, RoleStatus};

use storage as store;

#[contract]
pub struct AccessManager;

#[contractimpl]
impl AccessManager {
    /// Initializes the manager, granting `admin` the `ADMIN_ROLE` effective
    /// immediately and with no execution delay.
    pub fn __constructor(e: &Env, admin: Address) {
        extend_instance(e);
        let since = e.ledger().timestamp();
        let role = store::admin_role(e);
        store::set_membership(
            e,
            &admin,
            &role,
            &Membership {
                since,
                execution_delay: 0,
            },
        );

        event::RoleGranted {
            role,
            account: admin,
            execution_delay: 0,
            since,
            new_member: true,
        }
        .publish(e);
    }

    // ################## BUILT-IN ROLES ##################

    /// The super-role.
    pub fn admin_role(e: &Env) -> Symbol {
        store::admin_role(e)
    }

    /// The open role implicitly held by every account.
    pub fn public_role(e: &Env) -> Symbol {
        store::public_role(e)
    }

    // ################## QUERIES ##################

    /// Returns whether `account` is an effective member of `role` and the
    /// execution delay attached to that membership.
    pub fn has_role(e: &Env, role: Symbol, account: Address) -> RoleStatus {
        store::role_status(e, &account, &role)
    }

    /// Returns the raw membership record for `(account, role)`, if any. The
    /// membership may exist but not yet be effective (its `since` is in the
    /// future) when granted under a grant delay.
    pub fn get_access(e: &Env, role: Symbol, account: Address) -> Option<Membership> {
        store::get_membership(e, &account, &role)
    }

    /// Returns whether `caller` may call `function` on `target` right now, and
    /// the execution delay that applies.
    pub fn can_call(e: &Env, caller: Address, target: Address, function: Symbol) -> CanCall {
        store::can_call(e, &caller, &target, &function)
    }

    pub fn get_role_admin(e: &Env, role: Symbol) -> Symbol {
        store::get_role_admin(e, &role)
    }

    pub fn get_role_guardian(e: &Env, role: Symbol) -> Symbol {
        store::get_role_guardian(e, &role)
    }

    pub fn get_role_grant_delay(e: &Env, role: Symbol) -> u32 {
        store::get_role_grant_delay(e, &role)
    }

    pub fn get_target_function_role(e: &Env, target: Address, function: Symbol) -> Symbol {
        store::get_target_function_role(e, &target, &function)
    }

    pub fn is_target_closed(e: &Env, target: Address) -> bool {
        store::is_target_closed(e, &target)
    }

    pub fn get_target_admin_delay(e: &Env, target: Address) -> u32 {
        store::get_target_admin_delay(e, &target)
    }

    /// Returns the operation id (a hash over `caller`, `target`, `function` and
    /// `args`) used to schedule, execute and cancel a delayed call.
    pub fn hash_operation(
        e: &Env,
        caller: Address,
        target: Address,
        function: Symbol,
        args: Vec<Val>,
    ) -> BytesN<32> {
        store::hash_operation(e, &caller, &target, &function, &args)
    }

    /// Returns the timestamp at which the operation `id` becomes executable, or
    /// `0` if it is not currently scheduled (never scheduled, already executed,
    /// canceled, or expired).
    pub fn get_schedule(e: &Env, id: BytesN<32>) -> u64 {
        store::get_schedule(e, &id)
    }

    /// Returns the latest nonce assigned to operation `id` (`0` if it was never
    /// scheduled).
    pub fn get_nonce(e: &Env, id: BytesN<32>) -> u32 {
        store::get_nonce(e, &id)
    }

    // ################## ROLE MANAGEMENT ##################

    /// Grants `role` to `account` with the given `execution_delay`.
    ///
    /// `caller` must be an effective member of `role`'s admin role. The grant
    /// becomes effective after the role's grant delay; for an account that is
    /// already a member, only the execution delay is updated.
    ///
    /// `PUBLIC_ROLE` cannot be granted (everyone holds it implicitly).
    pub fn grant_role(
        e: &Env,
        role: Symbol,
        account: Address,
        execution_delay: u64,
        caller: Address,
    ) {
        caller.require_auth();
        extend_instance(e);
        Self::ensure_not_public(e, &role);
        Self::ensure_can_administer_role(e, &role, &caller);

        let existing = store::get_membership(e, &account, &role);
        let new_member = existing.is_none();
        let since = match existing {
            Some(m) => m.since,
            None => e.ledger().timestamp() + u64::from(store::get_role_grant_delay(e, &role)),
        };

        store::set_membership(
            e,
            &account,
            &role,
            &Membership {
                since,
                execution_delay,
            },
        );

        event::RoleGranted {
            role,
            account,
            execution_delay,
            since,
            new_member,
        }
        .publish(e);
    }

    /// Revokes `role` from `account`. `caller` must be an effective member of
    /// `role`'s admin role. `PUBLIC_ROLE` cannot be revoked.
    pub fn revoke_role(e: &Env, role: Symbol, account: Address, caller: Address) {
        caller.require_auth();
        extend_instance(e);
        Self::ensure_not_public(e, &role);
        Self::ensure_can_administer_role(e, &role, &caller);

        if store::get_membership(e, &account, &role).is_some() {
            store::remove_membership(e, &account, &role);
            event::RoleRevoked { role, account }.publish(e);
        }
    }

    /// Renounces `role` for the caller's own account. `account` must equal
    /// `caller`.
    pub fn renounce_role(e: &Env, role: Symbol, account: Address, caller: Address) {
        caller.require_auth();
        extend_instance(e);
        if account != caller {
            panic_with_error!(e, AccessManagerError::BadRenounceConfirmation);
        }
        Self::ensure_not_public(e, &role);

        if store::get_membership(e, &account, &role).is_some() {
            store::remove_membership(e, &account, &role);
            event::RoleRevoked { role, account }.publish(e);
        }
    }

    /// Sets the admin role of `role` (the role allowed to grant/revoke it).
    /// `caller` must be an effective `ADMIN_ROLE` member.
    pub fn set_role_admin(e: &Env, role: Symbol, admin_role: Symbol, caller: Address) {
        caller.require_auth();
        extend_instance(e);
        Self::ensure_admin(e, &caller);
        store::set_role_admin(e, &role, &admin_role);
        event::RoleAdminChanged { role, admin_role }.publish(e);
    }

    /// Sets the guardian role of `role`. `caller` must be an effective
    /// `ADMIN_ROLE` member.
    pub fn set_role_guardian(e: &Env, role: Symbol, guardian: Symbol, caller: Address) {
        caller.require_auth();
        extend_instance(e);
        Self::ensure_admin(e, &caller);
        store::set_role_guardian(e, &role, &guardian);
        event::RoleGuardianChanged { role, guardian }.publish(e);
    }

    /// Sets the grant delay (seconds) of `role`. `caller` must be an effective
    /// `ADMIN_ROLE` member.
    pub fn set_grant_delay(e: &Env, role: Symbol, delay: u32, caller: Address) {
        caller.require_auth();
        extend_instance(e);
        Self::ensure_admin(e, &caller);
        store::set_role_grant_delay(e, &role, delay);
        event::RoleGrantDelayChanged { role, delay }.publish(e);
    }

    // ################## TARGET MANAGEMENT ##################

    /// Sets the role required to call each function in `functions` on `target`.
    /// `caller` must be an effective `ADMIN_ROLE` member.
    pub fn set_target_function_role(
        e: &Env,
        target: Address,
        functions: Vec<Symbol>,
        role: Symbol,
        caller: Address,
    ) {
        caller.require_auth();
        extend_instance(e);
        Self::ensure_admin(e, &caller);

        for function in functions.iter() {
            store::set_target_function_role(e, &target, &function, &role);
            event::TargetFunctionRoleUpdated {
                target: target.clone(),
                function,
                role: role.clone(),
            }
            .publish(e);
        }
    }

    /// Opens or closes `target`. A closed target rejects every call routed
    /// through [`AccessManager::execute`]. `caller` must be an effective
    /// `ADMIN_ROLE` member.
    pub fn set_target_closed(e: &Env, target: Address, closed: bool, caller: Address) {
        caller.require_auth();
        extend_instance(e);
        Self::ensure_admin(e, &caller);
        store::set_target_closed(e, &target, closed);
        event::TargetClosed { target, closed }.publish(e);
    }

    /// Sets the admin delay (seconds) of `target`. Stored for parity with the
    /// EVM contract but not enforced: the manager's own functions cannot be
    /// scheduled, so there is nothing to delay. `caller` must be an effective
    /// `ADMIN_ROLE` member.
    pub fn set_target_admin_delay(e: &Env, target: Address, delay: u32, caller: Address) {
        caller.require_auth();
        extend_instance(e);
        Self::ensure_admin(e, &caller);
        store::set_target_admin_delay(e, &target, delay);
        event::TargetAdminDelayUpdated { target, delay }.publish(e);
    }

    // ################## EXECUTION ##################

    /// Schedules a delayed call to `function` on `target` with `args`, on behalf
    /// of `caller`, so it can later be run through [`AccessManager::execute`]
    /// once the caller's execution delay has elapsed.
    ///
    /// `when` is the desired execution timestamp; pass `0` to schedule at the
    /// earliest permitted time (`now + execution_delay`). Returns the operation
    /// id and its nonce.
    ///
    /// # Errors
    ///
    /// * [`AccessManagerError::TargetClosed`] - The target is closed.
    /// * [`AccessManagerError::Unauthorized`] - The caller is not a member of
    ///   the required role, or holds it with no execution delay (in which case
    ///   it can call [`AccessManager::execute`] directly without scheduling).
    /// * [`AccessManagerError::InvalidScheduleTime`] - `when` is earlier than
    ///   `now + execution_delay`.
    /// * [`AccessManagerError::OperationAlreadyScheduled`] - An identical
    ///   operation is already scheduled and still pending.
    pub fn schedule(
        e: &Env,
        target: Address,
        function: Symbol,
        args: Vec<Val>,
        when: u64,
        caller: Address,
    ) -> (BytesN<32>, u32) {
        caller.require_auth();
        extend_instance(e);

        if store::is_target_closed(e, &target) {
            panic_with_error!(e, AccessManagerError::TargetClosed);
        }

        let outcome = store::can_call(e, &caller, &target, &function);
        // Only delayed members schedule; an immediate caller (delay 0) has
        // nothing to schedule and a non-member is not allowed to.
        if outcome.delay == 0 {
            panic_with_error!(e, AccessManagerError::Unauthorized);
        }

        let min_when = e.ledger().timestamp() + outcome.delay;
        let when = if when == 0 {
            min_when
        } else if when < min_when {
            panic_with_error!(e, AccessManagerError::InvalidScheduleTime);
        } else {
            when
        };

        let id = store::hash_operation(e, &caller, &target, &function, &args);

        // Reject a duplicate that is still pending; reuse the nonce otherwise so
        // it keeps increasing monotonically across re-schedules.
        let prev_nonce = match store::get_schedule_entry(e, &id) {
            Some(s) if s.timepoint != 0 && !store::is_expired(e, s.timepoint) => {
                panic_with_error!(e, AccessManagerError::OperationAlreadyScheduled);
            }
            Some(s) => s.nonce,
            None => 0,
        };
        let nonce = prev_nonce + 1;
        store::set_schedule_entry(e, &id, when, nonce);

        event::OperationScheduled {
            operation_id: id.clone(),
            caller,
            nonce,
            when,
            target,
            function,
        }
        .publish(e);

        (id, nonce)
    }

    /// Relays a call to `function` on `target` with `args`, on behalf of
    /// `caller`, returning the target's return value.
    ///
    /// `caller` must currently be allowed to call the function (see
    /// [`AccessManager::can_call`]). Because the manager is the owner/admin of
    /// `target`, the target authorizes the relayed call. If the caller holds the
    /// required role behind a non-zero execution delay, the call must have been
    /// scheduled via [`AccessManager::schedule`] and its delay must have elapsed;
    /// the matching scheduled operation is consumed.
    ///
    /// # Errors
    ///
    /// * [`AccessManagerError::TargetClosed`] - The target is closed.
    /// * [`AccessManagerError::Unauthorized`] - The caller lacks the role.
    /// * [`AccessManagerError::OperationNotScheduled`] - The caller has an
    ///   execution delay but no matching scheduled operation.
    /// * [`AccessManagerError::OperationNotReady`] - The scheduled operation's
    ///   delay has not yet elapsed.
    /// * [`AccessManagerError::OperationExpired`] - The scheduled operation has
    ///   expired and must be scheduled again.
    pub fn execute(
        e: &Env,
        target: Address,
        function: Symbol,
        args: Vec<Val>,
        caller: Address,
    ) -> Val {
        caller.require_auth();
        extend_instance(e);

        let outcome = store::can_call(e, &caller, &target, &function);
        if !outcome.immediate {
            if store::is_target_closed(e, &target) {
                panic_with_error!(e, AccessManagerError::TargetClosed);
            } else if outcome.delay > 0 {
                // Delayed member: a matching operation must have been scheduled
                // and become ready. Consuming it enforces the delay.
                let id = store::hash_operation(e, &caller, &target, &function, &args);
                Self::consume_scheduled(e, &id);
            } else {
                panic_with_error!(e, AccessManagerError::Unauthorized);
            }
        }

        let result = e.invoke_contract::<Val>(&target, &function, args);

        event::OperationExecuted {
            target,
            function,
            caller,
        }
        .publish(e);

        result
    }

    /// Cancels the scheduled operation identified by `(caller, target, function,
    /// args)`. `canceller` must be the operation's scheduler (`caller`), an
    /// effective `ADMIN_ROLE` member, or an effective member of the guardian
    /// role of the function's required role. Returns the canceled nonce.
    ///
    /// # Errors
    ///
    /// * [`AccessManagerError::OperationNotScheduled`] - No pending operation
    ///   exists for the given parameters.
    /// * [`AccessManagerError::UnauthorizedCancel`] - `canceller` is not allowed
    ///   to cancel the operation.
    pub fn cancel(
        e: &Env,
        target: Address,
        function: Symbol,
        args: Vec<Val>,
        caller: Address,
        canceller: Address,
    ) -> u32 {
        canceller.require_auth();
        extend_instance(e);

        let id = store::hash_operation(e, &caller, &target, &function, &args);
        let nonce = match store::get_schedule_entry(e, &id) {
            Some(s) if s.timepoint != 0 => s.nonce,
            _ => panic_with_error!(e, AccessManagerError::OperationNotScheduled),
        };

        if canceller != caller {
            let is_admin = store::role_status(e, &canceller, &store::admin_role(e)).is_member;
            let role = store::get_target_function_role(e, &target, &function);
            let guardian = store::get_role_guardian(e, &role);
            let is_guardian = store::role_status(e, &canceller, &guardian).is_member;
            if !is_admin && !is_guardian {
                panic_with_error!(e, AccessManagerError::UnauthorizedCancel);
            }
        }

        // Clear the timepoint but retain the nonce for monotonicity.
        store::set_schedule_entry(e, &id, 0, nonce);
        event::OperationCanceled {
            operation_id: id,
            nonce,
        }
        .publish(e);

        nonce
    }

    // ################## INTERNAL ##################

    /// Consumes the ready scheduled operation `id`, clearing its timepoint.
    /// Panics if the operation is missing, not yet ready, or expired.
    fn consume_scheduled(e: &Env, id: &BytesN<32>) -> u32 {
        match store::get_schedule_entry(e, id) {
            Some(s) if s.timepoint != 0 => {
                if e.ledger().timestamp() < s.timepoint {
                    panic_with_error!(e, AccessManagerError::OperationNotReady);
                }
                if store::is_expired(e, s.timepoint) {
                    panic_with_error!(e, AccessManagerError::OperationExpired);
                }
                store::set_schedule_entry(e, id, 0, s.nonce);
                s.nonce
            }
            _ => panic_with_error!(e, AccessManagerError::OperationNotScheduled),
        }
    }

    /// Panics unless `caller` is an effective member of `ADMIN_ROLE` with no
    /// execution delay.
    fn ensure_admin(e: &Env, caller: &Address) {
        Self::ensure_immediate_member(e, caller, &store::admin_role(e));
    }

    /// Panics unless `caller` is an effective member of `role`'s admin role
    /// with no execution delay.
    fn ensure_can_administer_role(e: &Env, role: &Symbol, caller: &Address) {
        Self::ensure_immediate_member(e, caller, &store::get_role_admin(e, role));
    }

    /// The manager's own functions cannot be scheduled (routing them through
    /// `execute` would re-enter the manager, which Soroban forbids), so a
    /// member with an execution delay is refused rather than let through
    /// without one.
    fn ensure_immediate_member(e: &Env, caller: &Address, role: &Symbol) {
        let status = store::role_status(e, caller, role);
        if !status.is_member {
            panic_with_error!(e, AccessManagerError::Unauthorized);
        }
        if status.execution_delay > 0 {
            panic_with_error!(e, AccessManagerError::ExecutionDelayRequired);
        }
    }

    /// Panics if `role` is the built-in `PUBLIC_ROLE`, which cannot be granted
    /// or revoked.
    fn ensure_not_public(e: &Env, role: &Symbol) {
        if *role == store::public_role(e) {
            panic_with_error!(e, AccessManagerError::RoleIsBuiltin);
        }
    }
}

#[cfg(test)]
mod test;
