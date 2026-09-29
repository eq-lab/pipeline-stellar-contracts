#![cfg(test)]

use super::*;
use soroban_sdk::{
    symbol_short,
    testutils::{Address as _, Ledger as _},
    token::{StellarAssetClient, TokenClient},
    vec, Address, Env, IntoVal, Symbol, Val, Vec,
};

const EXECUTION_DELAY: u64 = 50;
const GRANT_DELAY: u32 = 100;

struct Setup<'a> {
    env: Env,
    admin: Address,
    access_manager: AccessManagerClient<'a>,
    asset: StellarAssetClient<'a>,
}

fn setup<'a>() -> Setup<'a> {
    let env = Env::default();

    let admin = Address::generate(&env);
    let token_admin = Address::generate(&env);

    let access_manager_addr = env.register(AccessManager, (admin.clone(),));
    let access_manager = AccessManagerClient::new(&env, &access_manager_addr);

    let asset_addr = env
        .register_stellar_asset_contract_v2(token_admin)
        .address();
    let asset = StellarAssetClient::new(&env, &asset_addr);
    asset.mock_all_auths().set_admin(&access_manager_addr);

    Setup {
        env: env.clone(),
        admin,
        access_manager,
        asset,
    }
}

fn minter(_env: &Env) -> Symbol {
    symbol_short!("minter")
}

fn mint_fn(env: &Env) -> Symbol {
    Symbol::new(env, "mint")
}

fn mint_args(env: &Env, to: &Address, amount: i128) -> Vec<Val> {
    vec![env, to.into_val(env), amount.into_val(env)]
}

fn configure_minter(s: &Setup) {
    s.access_manager.mock_all_auths().set_target_function_role(
        &s.asset.address,
        &vec![&s.env, mint_fn(&s.env)],
        &minter(&s.env),
        &s.admin,
    );
}

fn balance(s: &Setup, account: &Address) -> i128 {
    TokenClient::new(&s.env, &s.asset.address).balance(account)
}

#[test]
fn constructor_grants_admin_role() {
    let s = setup();

    let status = s
        .access_manager
        .has_role(&s.access_manager.admin_role(), &s.admin);
    assert!(status.is_member);
    assert_eq!(status.execution_delay, 0);
}

#[test]
fn member_with_role_can_execute() {
    let s = setup();
    configure_minter(&s);

    let operator = Address::generate(&s.env);
    s.access_manager
        .mock_all_auths()
        .grant_role(&minter(&s.env), &operator, &0, &s.admin);

    let user = Address::generate(&s.env);
    s.access_manager.mock_all_auths().execute(
        &s.asset.address,
        &mint_fn(&s.env),
        &mint_args(&s.env, &user, 500),
        &operator,
    );

    assert_eq!(balance(&s, &user), 500);
}

#[test]
fn non_member_cannot_execute() {
    let s = setup();
    configure_minter(&s);

    let stranger = Address::generate(&s.env);
    let user = Address::generate(&s.env);
    assert_eq!(
        s.access_manager
            .mock_all_auths()
            .try_execute(
                &s.asset.address,
                &mint_fn(&s.env),
                &mint_args(&s.env, &user, 1),
                &stranger,
            )
            .err(),
        Some(Ok(AccessManagerError::Unauthorized.into()))
    );
}

#[test]
fn admin_can_execute_unconfigured_function() {
    let s = setup();
    let user = Address::generate(&s.env);

    s.access_manager.mock_all_auths().execute(
        &s.asset.address,
        &mint_fn(&s.env),
        &mint_args(&s.env, &user, 7),
        &s.admin,
    );
    assert_eq!(balance(&s, &user), 7);

    let stranger = Address::generate(&s.env);
    assert_eq!(
        s.access_manager
            .mock_all_auths()
            .try_execute(
                &s.asset.address,
                &mint_fn(&s.env),
                &mint_args(&s.env, &user, 1),
                &stranger,
            )
            .err(),
        Some(Ok(AccessManagerError::Unauthorized.into()))
    );
}

#[test]
fn public_role_lets_anyone_execute() {
    let s = setup();
    s.access_manager.mock_all_auths().set_target_function_role(
        &s.asset.address,
        &vec![&s.env, mint_fn(&s.env)],
        &s.access_manager.public_role(),
        &s.admin,
    );

    let stranger = Address::generate(&s.env);
    let user = Address::generate(&s.env);
    s.access_manager.mock_all_auths().execute(
        &s.asset.address,
        &mint_fn(&s.env),
        &mint_args(&s.env, &user, 9),
        &stranger,
    );
    assert_eq!(balance(&s, &user), 9);
}

#[test]
fn closed_target_blocks_execution() {
    let s = setup();
    configure_minter(&s);
    let operator = Address::generate(&s.env);
    s.access_manager
        .mock_all_auths()
        .grant_role(&minter(&s.env), &operator, &0, &s.admin);

    s.access_manager
        .mock_all_auths()
        .set_target_closed(&s.asset.address, &true, &s.admin);

    let user = Address::generate(&s.env);
    assert_eq!(
        s.access_manager
            .mock_all_auths()
            .try_execute(
                &s.asset.address,
                &mint_fn(&s.env),
                &mint_args(&s.env, &user, 1),
                &operator,
            )
            .err(),
        Some(Ok(AccessManagerError::TargetClosed.into()))
    );

    let cc = s
        .access_manager
        .can_call(&operator, &s.asset.address, &mint_fn(&s.env));
    assert!(!cc.immediate);

    s.access_manager
        .mock_all_auths()
        .set_target_closed(&s.asset.address, &false, &s.admin);
    s.access_manager.mock_all_auths().execute(
        &s.asset.address,
        &mint_fn(&s.env),
        &mint_args(&s.env, &user, 3),
        &operator,
    );
    assert_eq!(balance(&s, &user), 3);
}

#[test]
fn grant_delay_defers_membership() {
    let s = setup();
    configure_minter(&s);
    s.access_manager
        .mock_all_auths()
        .set_grant_delay(&minter(&s.env), &GRANT_DELAY, &s.admin);

    let operator = Address::generate(&s.env);
    s.access_manager
        .mock_all_auths()
        .grant_role(&minter(&s.env), &operator, &0, &s.admin);

    assert!(
        !s.access_manager
            .has_role(&minter(&s.env), &operator)
            .is_member
    );
    let user = Address::generate(&s.env);
    assert_eq!(
        s.access_manager
            .mock_all_auths()
            .try_execute(
                &s.asset.address,
                &mint_fn(&s.env),
                &mint_args(&s.env, &user, 1),
                &operator,
            )
            .err(),
        Some(Ok(AccessManagerError::Unauthorized.into()))
    );

    s.env.ledger().set_timestamp(GRANT_DELAY.into());
    assert!(
        s.access_manager
            .has_role(&minter(&s.env), &operator)
            .is_member
    );
    s.access_manager.mock_all_auths().execute(
        &s.asset.address,
        &mint_fn(&s.env),
        &mint_args(&s.env, &user, 5),
        &operator,
    );
    assert_eq!(balance(&s, &user), 5);
}

#[test]
fn delayed_execute_without_schedule_is_rejected() {
    let s = setup();
    configure_minter(&s);

    let operator = Address::generate(&s.env);
    s.access_manager.mock_all_auths().grant_role(
        &minter(&s.env),
        &operator,
        &EXECUTION_DELAY,
        &s.admin,
    );

    let status = s.access_manager.has_role(&minter(&s.env), &operator);
    assert!(status.is_member);
    assert_eq!(status.execution_delay, EXECUTION_DELAY);

    let cc = s
        .access_manager
        .can_call(&operator, &s.asset.address, &mint_fn(&s.env));
    assert!(!cc.immediate);
    assert_eq!(cc.delay, EXECUTION_DELAY);

    let user = Address::generate(&s.env);
    assert_eq!(
        s.access_manager
            .mock_all_auths()
            .try_execute(
                &s.asset.address,
                &mint_fn(&s.env),
                &mint_args(&s.env, &user, 1),
                &operator,
            )
            .err(),
        Some(Ok(AccessManagerError::OperationNotScheduled.into()))
    );
}

#[test]
fn schedule_then_execute_after_delay() {
    let s = setup();
    configure_minter(&s);

    let operator = Address::generate(&s.env);
    s.access_manager.mock_all_auths().grant_role(
        &minter(&s.env),
        &operator,
        &EXECUTION_DELAY,
        &s.admin,
    );

    let user = Address::generate(&s.env);
    let args = mint_args(&s.env, &user, 7);

    let (id, nonce) = s.access_manager.mock_all_auths().schedule(
        &s.asset.address,
        &mint_fn(&s.env),
        &args,
        &0,
        &operator,
    );
    assert_eq!(nonce, 1);
    assert_eq!(
        s.access_manager
            .hash_operation(&operator, &s.asset.address, &mint_fn(&s.env), &args),
        id
    );
    assert_eq!(s.access_manager.get_schedule(&id), EXECUTION_DELAY);
    assert_eq!(s.access_manager.get_nonce(&id), 1);

    s.env.ledger().set_timestamp(EXECUTION_DELAY - 1);
    assert_eq!(
        s.access_manager
            .mock_all_auths()
            .try_execute(&s.asset.address, &mint_fn(&s.env), &args, &operator,)
            .err(),
        Some(Ok(AccessManagerError::OperationNotReady.into()))
    );

    s.env.ledger().set_timestamp(EXECUTION_DELAY);
    s.access_manager
        .mock_all_auths()
        .execute(&s.asset.address, &mint_fn(&s.env), &args, &operator);
    assert_eq!(balance(&s, &user), 7);

    assert_eq!(s.access_manager.get_schedule(&id), 0);
    assert_eq!(s.access_manager.get_nonce(&id), 1);
    assert_eq!(
        s.access_manager
            .mock_all_auths()
            .try_execute(&s.asset.address, &mint_fn(&s.env), &args, &operator,)
            .err(),
        Some(Ok(AccessManagerError::OperationNotScheduled.into()))
    );
}

#[test]
fn schedule_too_soon_is_rejected() {
    let s = setup();
    configure_minter(&s);

    let operator = Address::generate(&s.env);
    s.access_manager.mock_all_auths().grant_role(
        &minter(&s.env),
        &operator,
        &EXECUTION_DELAY,
        &s.admin,
    );

    let user = Address::generate(&s.env);
    let args = mint_args(&s.env, &user, 1);
    let too_soon = s.env.ledger().timestamp() + EXECUTION_DELAY - 1;
    assert_eq!(
        s.access_manager.mock_all_auths().try_schedule(
            &s.asset.address,
            &mint_fn(&s.env),
            &args,
            &too_soon,
            &operator,
        ),
        Err(Ok(AccessManagerError::InvalidScheduleTime.into()))
    );
}

#[test]
fn duplicate_schedule_is_rejected() {
    let s = setup();
    configure_minter(&s);

    let operator = Address::generate(&s.env);
    s.access_manager.mock_all_auths().grant_role(
        &minter(&s.env),
        &operator,
        &EXECUTION_DELAY,
        &s.admin,
    );

    let user = Address::generate(&s.env);
    let args = mint_args(&s.env, &user, 1);
    s.access_manager.mock_all_auths().schedule(
        &s.asset.address,
        &mint_fn(&s.env),
        &args,
        &0,
        &operator,
    );
    assert_eq!(
        s.access_manager.mock_all_auths().try_schedule(
            &s.asset.address,
            &mint_fn(&s.env),
            &args,
            &0,
            &operator,
        ),
        Err(Ok(AccessManagerError::OperationAlreadyScheduled.into()))
    );
}

#[test]
fn non_delayed_member_cannot_schedule() {
    let s = setup();
    configure_minter(&s);

    let operator = Address::generate(&s.env);
    s.access_manager
        .mock_all_auths()
        .grant_role(&minter(&s.env), &operator, &0, &s.admin);
    let user = Address::generate(&s.env);
    let args = mint_args(&s.env, &user, 1);
    assert_eq!(
        s.access_manager.mock_all_auths().try_schedule(
            &s.asset.address,
            &mint_fn(&s.env),
            &args,
            &0,
            &operator,
        ),
        Err(Ok(AccessManagerError::Unauthorized.into()))
    );

    let stranger = Address::generate(&s.env);
    assert_eq!(
        s.access_manager.mock_all_auths().try_schedule(
            &s.asset.address,
            &mint_fn(&s.env),
            &args,
            &0,
            &stranger,
        ),
        Err(Ok(AccessManagerError::Unauthorized.into()))
    );
}

#[test]
fn expired_schedule_cannot_execute() {
    let s = setup();
    configure_minter(&s);

    let operator = Address::generate(&s.env);
    s.access_manager.mock_all_auths().grant_role(
        &minter(&s.env),
        &operator,
        &EXECUTION_DELAY,
        &s.admin,
    );

    let user = Address::generate(&s.env);
    let args = mint_args(&s.env, &user, 1);
    let (id, _) = s.access_manager.mock_all_auths().schedule(
        &s.asset.address,
        &mint_fn(&s.env),
        &args,
        &0,
        &operator,
    );

    s.env
        .ledger()
        .set_timestamp(EXECUTION_DELAY + storage::EXPIRATION);
    assert_eq!(s.access_manager.get_schedule(&id), 0);
    assert_eq!(
        s.access_manager
            .mock_all_auths()
            .try_execute(&s.asset.address, &mint_fn(&s.env), &args, &operator,)
            .err(),
        Some(Ok(AccessManagerError::OperationExpired.into()))
    );
}

#[test]
fn scheduler_can_cancel_own_operation() {
    let s = setup();
    configure_minter(&s);

    let operator = Address::generate(&s.env);
    s.access_manager.mock_all_auths().grant_role(
        &minter(&s.env),
        &operator,
        &EXECUTION_DELAY,
        &s.admin,
    );

    let user = Address::generate(&s.env);
    let args = mint_args(&s.env, &user, 1);
    let (id, _) = s.access_manager.mock_all_auths().schedule(
        &s.asset.address,
        &mint_fn(&s.env),
        &args,
        &0,
        &operator,
    );

    s.access_manager.mock_all_auths().cancel(
        &s.asset.address,
        &mint_fn(&s.env),
        &args,
        &operator,
        &operator,
    );
    assert_eq!(s.access_manager.get_schedule(&id), 0);

    s.env.ledger().set_timestamp(EXECUTION_DELAY);
    assert_eq!(
        s.access_manager
            .mock_all_auths()
            .try_execute(&s.asset.address, &mint_fn(&s.env), &args, &operator,)
            .err(),
        Some(Ok(AccessManagerError::OperationNotScheduled.into()))
    );
}

#[test]
fn guardian_can_cancel_and_stranger_cannot() {
    let s = setup();
    configure_minter(&s);

    let guardian_role = symbol_short!("guardian");
    s.access_manager
        .mock_all_auths()
        .set_role_guardian(&minter(&s.env), &guardian_role, &s.admin);
    let guardian = Address::generate(&s.env);
    s.access_manager
        .mock_all_auths()
        .grant_role(&guardian_role, &guardian, &0, &s.admin);

    let operator = Address::generate(&s.env);
    s.access_manager.mock_all_auths().grant_role(
        &minter(&s.env),
        &operator,
        &EXECUTION_DELAY,
        &s.admin,
    );

    let user = Address::generate(&s.env);
    let args = mint_args(&s.env, &user, 1);
    let (id, _) = s.access_manager.mock_all_auths().schedule(
        &s.asset.address,
        &mint_fn(&s.env),
        &args,
        &0,
        &operator,
    );

    let stranger = Address::generate(&s.env);
    assert_eq!(
        s.access_manager.mock_all_auths().try_cancel(
            &s.asset.address,
            &mint_fn(&s.env),
            &args,
            &operator,
            &stranger,
        ),
        Err(Ok(AccessManagerError::UnauthorizedCancel.into()))
    );

    s.access_manager.mock_all_auths().cancel(
        &s.asset.address,
        &mint_fn(&s.env),
        &args,
        &operator,
        &guardian,
    );
    assert_eq!(s.access_manager.get_schedule(&id), 0);
}

#[test]
fn cancel_unscheduled_is_rejected() {
    let s = setup();
    configure_minter(&s);

    let operator = Address::generate(&s.env);
    s.access_manager.mock_all_auths().grant_role(
        &minter(&s.env),
        &operator,
        &EXECUTION_DELAY,
        &s.admin,
    );
    let user = Address::generate(&s.env);
    let args = mint_args(&s.env, &user, 1);
    assert_eq!(
        s.access_manager.mock_all_auths().try_cancel(
            &s.asset.address,
            &mint_fn(&s.env),
            &args,
            &operator,
            &operator,
        ),
        Err(Ok(AccessManagerError::OperationNotScheduled.into()))
    );
}

#[test]
fn reschedule_after_consume_increments_nonce() {
    let s = setup();
    configure_minter(&s);

    let operator = Address::generate(&s.env);
    s.access_manager.mock_all_auths().grant_role(
        &minter(&s.env),
        &operator,
        &EXECUTION_DELAY,
        &s.admin,
    );

    let user = Address::generate(&s.env);
    let args = mint_args(&s.env, &user, 3);

    let (id, n1) = s.access_manager.mock_all_auths().schedule(
        &s.asset.address,
        &mint_fn(&s.env),
        &args,
        &0,
        &operator,
    );
    s.env.ledger().set_timestamp(EXECUTION_DELAY);
    s.access_manager
        .mock_all_auths()
        .execute(&s.asset.address, &mint_fn(&s.env), &args, &operator);

    let (id2, n2) = s.access_manager.mock_all_auths().schedule(
        &s.asset.address,
        &mint_fn(&s.env),
        &args,
        &0,
        &operator,
    );
    assert_eq!(id, id2);
    assert_eq!(n1, 1);
    assert_eq!(n2, 2);
}

#[test]
fn revoke_removes_access() {
    let s = setup();
    configure_minter(&s);
    let operator = Address::generate(&s.env);
    s.access_manager
        .mock_all_auths()
        .grant_role(&minter(&s.env), &operator, &0, &s.admin);
    s.access_manager
        .mock_all_auths()
        .revoke_role(&minter(&s.env), &operator, &s.admin);

    assert!(
        !s.access_manager
            .has_role(&minter(&s.env), &operator)
            .is_member
    );
    let user = Address::generate(&s.env);
    assert_eq!(
        s.access_manager
            .mock_all_auths()
            .try_execute(
                &s.asset.address,
                &mint_fn(&s.env),
                &mint_args(&s.env, &user, 1),
                &operator,
            )
            .err(),
        Some(Ok(AccessManagerError::Unauthorized.into()))
    );
}

#[test]
fn renounce_drops_own_role_but_not_others() {
    let s = setup();
    let operator = Address::generate(&s.env);
    s.access_manager
        .mock_all_auths()
        .grant_role(&minter(&s.env), &operator, &0, &s.admin);

    assert_eq!(
        s.access_manager
            .mock_all_auths()
            .try_renounce_role(&minter(&s.env), &operator, &s.admin),
        Err(Ok(AccessManagerError::BadRenounceConfirmation.into()))
    );

    s.access_manager
        .mock_all_auths()
        .renounce_role(&minter(&s.env), &operator, &operator);
    assert!(
        !s.access_manager
            .has_role(&minter(&s.env), &operator)
            .is_member
    );
}

#[test]
fn custom_role_admin_can_grant_and_global_admin_cannot() {
    let s = setup();
    configure_minter(&s);

    let role_mgr = symbol_short!("rolemgr");
    s.access_manager
        .mock_all_auths()
        .set_role_admin(&minter(&s.env), &role_mgr, &s.admin);
    assert_eq!(s.access_manager.get_role_admin(&minter(&s.env)), role_mgr);

    let operator = Address::generate(&s.env);
    assert_eq!(
        s.access_manager
            .mock_all_auths()
            .try_grant_role(&minter(&s.env), &operator, &0, &s.admin),
        Err(Ok(AccessManagerError::Unauthorized.into()))
    );

    let gov = Address::generate(&s.env);
    s.access_manager
        .mock_all_auths()
        .grant_role(&role_mgr, &gov, &0, &s.admin);
    s.access_manager
        .mock_all_auths()
        .grant_role(&minter(&s.env), &operator, &0, &gov);

    let user = Address::generate(&s.env);
    s.access_manager.mock_all_auths().execute(
        &s.asset.address,
        &mint_fn(&s.env),
        &mint_args(&s.env, &user, 4),
        &operator,
    );
    assert_eq!(balance(&s, &user), 4);
}

#[test]
fn delayed_admins_cannot_use_manager_functions() {
    let s = setup();
    configure_minter(&s);
    let admin_role = s.access_manager.admin_role();

    // A time-locked admin cannot schedule the manager's own functions, so it
    // must not be able to call them directly either.
    let slow_admin = Address::generate(&s.env);
    s.access_manager.mock_all_auths().grant_role(
        &admin_role,
        &slow_admin,
        &EXECUTION_DELAY,
        &s.admin,
    );
    let attacker = Address::generate(&s.env);
    assert_eq!(
        s.access_manager
            .mock_all_auths()
            .try_grant_role(&admin_role, &attacker, &0, &slow_admin),
        Err(Ok(AccessManagerError::ExecutionDelayRequired.into()))
    );
    assert_eq!(
        s.access_manager
            .mock_all_auths()
            .try_set_target_function_role(
                &s.asset.address,
                &vec![&s.env, mint_fn(&s.env)],
                &admin_role,
                &slow_admin,
            ),
        Err(Ok(AccessManagerError::ExecutionDelayRequired.into()))
    );

    // Same for a time-locked member of a custom role admin.
    let role_mgr = symbol_short!("rolemgr");
    s.access_manager
        .mock_all_auths()
        .set_role_admin(&minter(&s.env), &role_mgr, &s.admin);
    let slow_mgr = Address::generate(&s.env);
    s.access_manager
        .mock_all_auths()
        .grant_role(&role_mgr, &slow_mgr, &EXECUTION_DELAY, &s.admin);
    assert_eq!(
        s.access_manager
            .mock_all_auths()
            .try_grant_role(&minter(&s.env), &attacker, &0, &slow_mgr),
        Err(Ok(AccessManagerError::ExecutionDelayRequired.into()))
    );
}

#[test]
fn public_role_cannot_be_granted() {
    let s = setup();
    let account = Address::generate(&s.env);
    assert_eq!(
        s.access_manager.mock_all_auths().try_grant_role(
            &s.access_manager.public_role(),
            &account,
            &0,
            &s.admin,
        ),
        Err(Ok(AccessManagerError::RoleIsBuiltin.into()))
    );
}

#[test]
fn non_admin_cannot_configure_targets_or_roles() {
    let s = setup();
    let stranger = Address::generate(&s.env);

    assert_eq!(
        s.access_manager
            .mock_all_auths()
            .try_set_target_function_role(
                &s.asset.address,
                &vec![&s.env, mint_fn(&s.env)],
                &minter(&s.env),
                &stranger,
            ),
        Err(Ok(AccessManagerError::Unauthorized.into()))
    );
    assert_eq!(
        s.access_manager.mock_all_auths().try_set_role_admin(
            &minter(&s.env),
            &minter(&s.env),
            &stranger
        ),
        Err(Ok(AccessManagerError::Unauthorized.into()))
    );
    assert_eq!(
        s.access_manager
            .mock_all_auths()
            .try_set_grant_delay(&minter(&s.env), &10, &stranger),
        Err(Ok(AccessManagerError::Unauthorized.into()))
    );
    assert_eq!(
        s.access_manager
            .mock_all_auths()
            .try_set_target_closed(&s.asset.address, &true, &stranger),
        Err(Ok(AccessManagerError::Unauthorized.into()))
    );
}

#[test]
fn getters() {
    let s = setup();

    assert_eq!(
        s.access_manager.get_role_admin(&minter(&s.env)),
        s.access_manager.admin_role()
    );
    assert_eq!(
        s.access_manager.get_role_guardian(&minter(&s.env)),
        s.access_manager.admin_role()
    );
    assert_eq!(s.access_manager.get_role_grant_delay(&minter(&s.env)), 0);
    assert!(!s.access_manager.is_target_closed(&s.asset.address));
    assert_eq!(s.access_manager.get_target_admin_delay(&s.asset.address), 0);

    let guardian = symbol_short!("guard");
    s.access_manager
        .mock_all_auths()
        .set_role_guardian(&minter(&s.env), &guardian, &s.admin);
    assert_eq!(
        s.access_manager.get_role_guardian(&minter(&s.env)),
        guardian
    );

    s.access_manager
        .mock_all_auths()
        .set_target_admin_delay(&s.asset.address, &42, &s.admin);
    assert_eq!(
        s.access_manager.get_target_admin_delay(&s.asset.address),
        42
    );
}
