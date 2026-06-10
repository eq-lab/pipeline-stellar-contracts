#![no_std]
use soroban_sdk::{contract, contractimpl, panic_with_error, Address, Env, String, Symbol, Val, Vec};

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
        let since = e.ledger().timestamp();
        let role = store::admin_role(e);
        store::set_membership(e, &admin, &role, &Membership { since, execution_delay: 0 });

        event::RoleGranted { role, account: admin, execution_delay: 0, since, new_member: true }
            .publish(e);
    }

    // ################## BUILT-IN ROLES ##################

    /// The super-role. See the module docs.
    pub fn admin_role(e: &Env) -> Symbol {
        store::admin_role(e)
    }

    /// The open role implicitly held by every account. See the module docs.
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

    pub fn get_role_label(e: &Env, role: Symbol) -> Option<String> {
        store::get_role_label(e, &role)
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
        execution_delay: u32,
        caller: Address,
    ) {
        caller.require_auth();
        Self::ensure_not_public(e, &role);
        Self::ensure_can_administer_role(e, &role, &caller);

        let existing = store::get_membership(e, &account, &role);
        let new_member = existing.is_none();
        let since = match existing {
            Some(m) => m.since,
            None => e.ledger().timestamp() + u64::from(store::get_role_grant_delay(e, &role)),
        };

        store::set_membership(e, &account, &role, &Membership { since, execution_delay });

        event::RoleGranted { role, account, execution_delay, since, new_member }.publish(e);
    }

    /// Revokes `role` from `account`. `caller` must be an effective member of
    /// `role`'s admin role. `PUBLIC_ROLE` cannot be revoked.
    pub fn revoke_role(e: &Env, role: Symbol, account: Address, caller: Address) {
        caller.require_auth();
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
        Self::ensure_admin(e, &caller);
        store::set_role_admin(e, &role, &admin_role);
        event::RoleAdminChanged { role, admin_role }.publish(e);
    }

    /// Sets the guardian role of `role`. `caller` must be an effective
    /// `ADMIN_ROLE` member.
    pub fn set_role_guardian(e: &Env, role: Symbol, guardian: Symbol, caller: Address) {
        caller.require_auth();
        Self::ensure_admin(e, &caller);
        store::set_role_guardian(e, &role, &guardian);
        event::RoleGuardianChanged { role, guardian }.publish(e);
    }

    /// Sets the grant delay (seconds) of `role`. `caller` must be an effective
    /// `ADMIN_ROLE` member.
    pub fn set_grant_delay(e: &Env, role: Symbol, delay: u32, caller: Address) {
        caller.require_auth();
        Self::ensure_admin(e, &caller);
        store::set_role_grant_delay(e, &role, delay);
        event::RoleGrantDelayChanged { role, delay }.publish(e);
    }

    /// Attaches a human-readable `label` to `role`. `caller` must be an
    /// effective `ADMIN_ROLE` member.
    pub fn label_role(e: &Env, role: Symbol, label: String, caller: Address) {
        caller.require_auth();
        Self::ensure_admin(e, &caller);
        store::set_role_label(e, &role, &label);
        event::RoleLabeled { role, label }.publish(e);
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
        Self::ensure_admin(e, &caller);
        store::set_target_closed(e, &target, closed);
        event::TargetClosed { target, closed }.publish(e);
    }

    /// Sets the admin delay (seconds) of `target`. Stored for parity with the
    /// EVM contract; reserved for a future scheduling implementation. `caller`
    /// must be an effective `ADMIN_ROLE` member.
    pub fn set_target_admin_delay(e: &Env, target: Address, delay: u32, caller: Address) {
        caller.require_auth();
        Self::ensure_admin(e, &caller);
        store::set_target_admin_delay(e, &target, delay);
        event::TargetAdminDelayUpdated { target, delay }.publish(e);
    }

    // ################## EXECUTION ##################

    /// Relays a call to `function` on `target` with `args`, on behalf of
    /// `caller`, returning the target's return value.
    ///
    /// `caller` must currently be allowed to call the function (see
    /// [`AccessManager::can_call`]). Because the manager is the owner/admin of
    /// `target`, the target authorizes the relayed call.
    ///
    /// # Errors
    ///
    /// * [`AccessManagerError::TargetClosed`] - The target is closed.
    /// * [`AccessManagerError::ExecutionDelayRequired`] - The caller holds the
    ///   required role only behind a non-zero execution delay (unsupported).
    /// * [`AccessManagerError::Unauthorized`] - The caller lacks the role.
    pub fn execute(
        e: &Env,
        target: Address,
        function: Symbol,
        args: Vec<Val>,
        caller: Address,
    ) -> Val {
        caller.require_auth();

        let outcome = store::can_call(e, &caller, &target, &function);
        if !outcome.immediate {
            if store::is_target_closed(e, &target) {
                panic_with_error!(e, AccessManagerError::TargetClosed);
            } else if outcome.delay > 0 {
                panic_with_error!(e, AccessManagerError::ExecutionDelayRequired);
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

    // ################## INTERNAL ##################

    /// Panics unless `caller` is an effective member of `ADMIN_ROLE`.
    fn ensure_admin(e: &Env, caller: &Address) {
        if !store::role_status(e, caller, &store::admin_role(e)).is_member {
            panic_with_error!(e, AccessManagerError::Unauthorized);
        }
    }

    /// Panics unless `caller` is an effective member of `role`'s admin role.
    fn ensure_can_administer_role(e: &Env, role: &Symbol, caller: &Address) {
        let admin = store::get_role_admin(e, role);
        if !store::role_status(e, caller, &admin).is_member {
            panic_with_error!(e, AccessManagerError::Unauthorized);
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
