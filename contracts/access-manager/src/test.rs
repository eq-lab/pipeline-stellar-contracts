#![cfg(test)]
extern crate std;

use soroban_sdk::{
    contract, contractimpl, symbol_short,
    testutils::{Address as _, Ledger as _},
    vec, Address, Env, IntoVal, MuxedAddress, String, Symbol, Val, Vec,
};
use stellar_tokens::fungible::{Base, FungibleToken};

use super::*;

// A minimal token whose privileged `mint` trusts its owner (the access
// manager). This is the "manager is the owner" model: the target performs no
// role logic of its own, it just requires its owner's authorization.
#[contract]
pub struct MockAsset;

#[contractimpl]
impl MockAsset {
    pub fn __constructor(e: &Env, owner: Address) {
        Base::set_metadata(
            e,
            18,
            String::from_str(e, "Mock"),
            String::from_str(e, "MOCK"),
        );
        e.storage().instance().set(&symbol_short!("OWNER"), &owner);
    }

    pub fn mint(e: &Env, to: Address, amount: i128) {
        let owner: Address = e.storage().instance().get(&symbol_short!("OWNER")).unwrap();
        owner.require_auth();
        Base::mint(e, &to, amount);
    }
}

#[contractimpl(contracttrait)]
impl FungibleToken for MockAsset {
    type ContractType = Base;
}

struct Setup<'a> {
    e: Env,
    admin: Address,
    am: AccessManagerClient<'a>,
    asset: MockAssetClient<'a>,
}

fn setup<'a>() -> Setup<'a> {
    let e = Env::default();
    e.mock_all_auths();

    let admin = Address::generate(&e);
    let am_addr = e.register(AccessManager, (admin.clone(),));
    let am = AccessManagerClient::new(&e, &am_addr);

    let asset_addr = e.register(MockAsset, (am_addr.clone(),));
    let asset = MockAssetClient::new(&e, &asset_addr);

    Setup {
        e,
        admin,
        am,
        asset,
    }
}

fn minter(_e: &Env) -> Symbol {
    symbol_short!("minter")
}

fn mint_fn(e: &Env) -> Symbol {
    Symbol::new(e, "mint")
}

fn mint_args(e: &Env, to: &Address, amount: i128) -> Vec<Val> {
    vec![e, to.into_val(e), amount.into_val(e)]
}

// Maps `mint` on the asset to the `minter` role.
fn configure_minter_function(s: &Setup) {
    s.am.set_target_function_role(
        &s.asset.address,
        &vec![&s.e, mint_fn(&s.e)],
        &minter(&s.e),
        &s.admin,
    );
}

#[test]
fn constructor_grants_admin_role() {
    let s = setup();
    let status = s.am.has_role(&s.am.admin_role(), &s.admin);
    assert!(status.is_member);
    assert_eq!(status.execution_delay, 0);
}

#[test]
fn member_with_role_can_execute() {
    let s = setup();
    configure_minter_function(&s);

    let operator = Address::generate(&s.e);
    s.am.grant_role(&minter(&s.e), &operator, &0, &s.admin);

    let user = Address::generate(&s.e);
    s.am.execute(
        &s.asset.address,
        &mint_fn(&s.e),
        &mint_args(&s.e, &user, 500),
        &operator,
    );

    assert_eq!(s.asset.balance(&user), 500);
}

#[test]
fn non_member_cannot_execute() {
    let s = setup();
    configure_minter_function(&s);

    let stranger = Address::generate(&s.e);
    let user = Address::generate(&s.e);
    assert!(s
        .am
        .try_execute(
            &s.asset.address,
            &mint_fn(&s.e),
            &mint_args(&s.e, &user, 1),
            &stranger
        )
        .is_err());
}

#[test]
fn admin_can_execute_unconfigured_function() {
    // With no target-function role set, the default required role is ADMIN_ROLE,
    // so the admin can relay the call but a stranger cannot.
    let s = setup();
    let user = Address::generate(&s.e);

    s.am.execute(
        &s.asset.address,
        &mint_fn(&s.e),
        &mint_args(&s.e, &user, 7),
        &s.admin,
    );
    assert_eq!(s.asset.balance(&user), 7);

    let stranger = Address::generate(&s.e);
    assert!(s
        .am
        .try_execute(
            &s.asset.address,
            &mint_fn(&s.e),
            &mint_args(&s.e, &user, 1),
            &stranger
        )
        .is_err());
}

#[test]
fn public_role_lets_anyone_execute() {
    let s = setup();
    s.am.set_target_function_role(
        &s.asset.address,
        &vec![&s.e, mint_fn(&s.e)],
        &s.am.public_role(),
        &s.admin,
    );

    let stranger = Address::generate(&s.e);
    let user = Address::generate(&s.e);
    s.am.execute(
        &s.asset.address,
        &mint_fn(&s.e),
        &mint_args(&s.e, &user, 9),
        &stranger,
    );
    assert_eq!(s.asset.balance(&user), 9);
}

#[test]
fn closed_target_blocks_execution() {
    let s = setup();
    configure_minter_function(&s);
    let operator = Address::generate(&s.e);
    s.am.grant_role(&minter(&s.e), &operator, &0, &s.admin);

    s.am.set_target_closed(&s.asset.address, &true, &s.admin);

    let user = Address::generate(&s.e);
    assert!(s
        .am
        .try_execute(
            &s.asset.address,
            &mint_fn(&s.e),
            &mint_args(&s.e, &user, 1),
            &operator
        )
        .is_err());

    let cc = s.am.can_call(&operator, &s.asset.address, &mint_fn(&s.e));
    assert!(!cc.immediate);

    // Reopening restores access.
    s.am.set_target_closed(&s.asset.address, &false, &s.admin);
    s.am.execute(
        &s.asset.address,
        &mint_fn(&s.e),
        &mint_args(&s.e, &user, 3),
        &operator,
    );
    assert_eq!(s.asset.balance(&user), 3);
}

#[test]
fn grant_delay_defers_membership() {
    let s = setup();
    configure_minter_function(&s);
    s.am.set_grant_delay(&minter(&s.e), &100, &s.admin);

    let operator = Address::generate(&s.e);
    s.am.grant_role(&minter(&s.e), &operator, &0, &s.admin);

    // Not effective yet.
    assert!(!s.am.has_role(&minter(&s.e), &operator).is_member);
    let user = Address::generate(&s.e);
    assert!(s
        .am
        .try_execute(
            &s.asset.address,
            &mint_fn(&s.e),
            &mint_args(&s.e, &user, 1),
            &operator
        )
        .is_err());

    // Becomes effective once the grant delay elapses.
    s.e.ledger().with_mut(|l| l.timestamp += 100);
    assert!(s.am.has_role(&minter(&s.e), &operator).is_member);
    s.am.execute(
        &s.asset.address,
        &mint_fn(&s.e),
        &mint_args(&s.e, &user, 5),
        &operator,
    );
    assert_eq!(s.asset.balance(&user), 5);
}

#[test]
fn execution_delay_requires_scheduling_and_is_rejected() {
    let s = setup();
    configure_minter_function(&s);

    let operator = Address::generate(&s.e);
    s.am.grant_role(&minter(&s.e), &operator, &50, &s.admin);

    let status = s.am.has_role(&minter(&s.e), &operator);
    assert!(status.is_member);
    assert_eq!(status.execution_delay, 50);

    let cc = s.am.can_call(&operator, &s.asset.address, &mint_fn(&s.e));
    assert!(!cc.immediate);
    assert_eq!(cc.delay, 50);

    let user = Address::generate(&s.e);
    assert!(s
        .am
        .try_execute(
            &s.asset.address,
            &mint_fn(&s.e),
            &mint_args(&s.e, &user, 1),
            &operator
        )
        .is_err());
}

#[test]
fn revoke_removes_access() {
    let s = setup();
    configure_minter_function(&s);
    let operator = Address::generate(&s.e);
    s.am.grant_role(&minter(&s.e), &operator, &0, &s.admin);
    s.am.revoke_role(&minter(&s.e), &operator, &s.admin);

    assert!(!s.am.has_role(&minter(&s.e), &operator).is_member);
    let user = Address::generate(&s.e);
    assert!(s
        .am
        .try_execute(
            &s.asset.address,
            &mint_fn(&s.e),
            &mint_args(&s.e, &user, 1),
            &operator
        )
        .is_err());
}

#[test]
fn renounce_drops_own_role_but_not_others() {
    let s = setup();
    let operator = Address::generate(&s.e);
    s.am.grant_role(&minter(&s.e), &operator, &0, &s.admin);

    // Cannot renounce on behalf of someone else.
    assert!(s
        .am
        .try_renounce_role(&minter(&s.e), &operator, &s.admin)
        .is_err());

    s.am.renounce_role(&minter(&s.e), &operator, &operator);
    assert!(!s.am.has_role(&minter(&s.e), &operator).is_member);
}

#[test]
fn custom_role_admin_can_grant_and_global_admin_cannot() {
    let s = setup();
    configure_minter_function(&s);

    let role_mgr = symbol_short!("rolemgr");
    s.am.set_role_admin(&minter(&s.e), &role_mgr, &s.admin);
    assert_eq!(s.am.get_role_admin(&minter(&s.e)), role_mgr);

    // Global admin is no longer the admin of `minter`.
    let operator = Address::generate(&s.e);
    assert!(s
        .am
        .try_grant_role(&minter(&s.e), &operator, &0, &s.admin)
        .is_err());

    // A member of the custom admin role can.
    let gov = Address::generate(&s.e);
    s.am.grant_role(&role_mgr, &gov, &0, &s.admin);
    s.am.grant_role(&minter(&s.e), &operator, &0, &gov);

    let user = Address::generate(&s.e);
    s.am.execute(
        &s.asset.address,
        &mint_fn(&s.e),
        &mint_args(&s.e, &user, 4),
        &operator,
    );
    assert_eq!(s.asset.balance(&user), 4);
}

#[test]
fn public_role_cannot_be_granted() {
    let s = setup();
    let account = Address::generate(&s.e);
    assert!(s
        .am
        .try_grant_role(&s.am.public_role(), &account, &0, &s.admin)
        .is_err());
}

#[test]
fn non_admin_cannot_configure_targets_or_roles() {
    let s = setup();
    let stranger = Address::generate(&s.e);

    assert!(s
        .am
        .try_set_target_function_role(
            &s.asset.address,
            &vec![&s.e, mint_fn(&s.e)],
            &minter(&s.e),
            &stranger,
        )
        .is_err());
    assert!(s
        .am
        .try_set_role_admin(&minter(&s.e), &minter(&s.e), &stranger)
        .is_err());
    assert!(s
        .am
        .try_set_grant_delay(&minter(&s.e), &10, &stranger)
        .is_err());
    assert!(s
        .am
        .try_set_target_closed(&s.asset.address, &true, &stranger)
        .is_err());
}

#[test]
fn getters() {
    let s = setup();

    // Defaults.
    assert_eq!(s.am.get_role_admin(&minter(&s.e)), s.am.admin_role());
    assert_eq!(s.am.get_role_guardian(&minter(&s.e)), s.am.admin_role());
    assert_eq!(s.am.get_role_grant_delay(&minter(&s.e)), 0);
    assert!(!s.am.is_target_closed(&s.asset.address));
    assert_eq!(s.am.get_target_admin_delay(&s.asset.address), 0);

    // Setters reflected by getters.
    let guardian = symbol_short!("guard");
    s.am.set_role_guardian(&minter(&s.e), &guardian, &s.admin);
    assert_eq!(s.am.get_role_guardian(&minter(&s.e)), guardian);

    s.am.set_target_admin_delay(&s.asset.address, &42, &s.admin);
    assert_eq!(s.am.get_target_admin_delay(&s.asset.address), 42);
}
