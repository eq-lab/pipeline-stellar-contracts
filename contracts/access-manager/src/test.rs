#![cfg(test)]
extern crate std;

use soroban_sdk::{
    contract, contractimpl, symbol_short,
    testutils::{Address as _, Ledger as _},
    vec, Address, BytesN, Env, IntoVal, MuxedAddress, String, Symbol, Vec,
};
use stellar_access::access_control::{self as ac, AccessControl};
use stellar_governance::timelock::{Operation, OperationState};
use stellar_macros::only_role;
use stellar_tokens::fungible::{burnable::FungibleBurnable, Base, FungibleToken};

use super::*;

#[contract]
pub struct MockAsset;

#[contractimpl]
impl MockAsset {
    pub fn __constructor(e: &Env, admin: Address) {
        Base::set_metadata(
            e,
            18,
            String::from_str(e, "Mock"),
            String::from_str(e, "MOCK"),
        );
        ac::set_admin(e, &admin);
    }

    #[only_role(caller, "minter")]
    pub fn mint(e: &Env, to: Address, amount: i128, caller: Address) {
        Base::mint(e, &to, amount);
    }
}

#[contractimpl(contracttrait)]
impl FungibleToken for MockAsset {
    type ContractType = Base;
}

#[contractimpl(contracttrait)]
impl FungibleBurnable for MockAsset {}

#[contractimpl(contracttrait)]
impl AccessControl for MockAsset {}

const MIN_DELAY: u32 = 100;

struct Setup<'a> {
    e: Env,
    proposer: Address,
    executor: Address,
    asset: MockAssetClient<'a>,
    access_manager: AccessManagerClient<'a>,
}

fn setup<'a>() -> Setup<'a> {
    let e = Env::default();
    e.mock_all_auths();

    let admin = Address::generate(&e);
    let proposer = Address::generate(&e);
    let executor = Address::generate(&e);

    let access_manager_addr = e.register(AccessManager, (admin.clone(), MIN_DELAY));
    let access_manager = AccessManagerClient::new(&e, &access_manager_addr);
    access_manager.grant_role(&proposer, &symbol_short!("proposer"), &admin);
    access_manager.grant_role(&executor, &symbol_short!("executor"), &admin);

    let asset_addr = e.register(MockAsset, (access_manager_addr.clone(),));
    let asset = MockAssetClient::new(&e, &asset_addr);

    Setup {
        e,
        proposer,
        executor,
        asset,
        access_manager,
    }
}

fn grant_minter_op(e: &Env, asset: &Address, account: &Address, caller: &Address) -> Operation {
    Operation {
        target: asset.clone(),
        function: Symbol::new(e, "grant_role"),
        args: vec![
            e,
            account.into_val(e),
            symbol_short!("minter").into_val(e),
            caller.into_val(e),
        ],
        predecessor: BytesN::<32>::from_array(e, &[0u8; 32]),
        salt: BytesN::<32>::from_array(e, &[1u8; 32]),
    }
}

#[test]
fn schedule_then_execute_after_delay_grants_role() {
    let s = setup();
    let new_minter = Address::generate(&s.e);

    let op = grant_minter_op(
        &s.e,
        &s.asset.address,
        &new_minter,
        &s.access_manager.address,
    );

    let op_id = s.access_manager.schedule(&op, &MIN_DELAY, &s.proposer);
    assert_eq!(
        s.access_manager.operation_state(&op_id),
        OperationState::Waiting
    );

    assert!(s.access_manager.try_execute(&op, &s.executor).is_err());

    s.e.ledger()
        .with_mut(|l| l.sequence_number += MIN_DELAY + 1);
    assert_eq!(
        s.access_manager.operation_state(&op_id),
        OperationState::Ready
    );

    s.access_manager.execute(&op, &s.executor);
    assert_eq!(
        s.access_manager.operation_state(&op_id),
        OperationState::Done
    );

    assert!(s
        .asset
        .has_role(&new_minter, &symbol_short!("minter"))
        .is_some());

    s.asset.mint(&Address::generate(&s.e), &500, &new_minter);
    assert_eq!(s.asset.total_supply(), 500);
}

#[test]
fn cancel_removes_pending_operation() {
    let s = setup();
    let new_minter = Address::generate(&s.e);
    let canceller = Address::generate(&s.e);
    s.access_manager.grant_role(
        &canceller,
        &symbol_short!("canceller"),
        &s.access_manager.get_admin().unwrap(),
    );

    let op = grant_minter_op(
        &s.e,
        &s.asset.address,
        &new_minter,
        &s.access_manager.address,
    );
    let op_id = s.access_manager.schedule(&op, &MIN_DELAY, &s.proposer);

    s.access_manager.cancel(&op_id, &canceller);
    assert_eq!(
        s.access_manager.operation_state(&op_id),
        OperationState::Unset
    );

    s.e.ledger()
        .with_mut(|l| l.sequence_number += MIN_DELAY + 1);
    assert!(s.access_manager.try_execute(&op, &s.executor).is_err());
}

#[test]
fn non_proposer_cannot_schedule() {
    let s = setup();
    let intruder = Address::generate(&s.e);
    let op = grant_minter_op(&s.e, &s.asset.address, &intruder, &s.access_manager.address);

    assert!(s
        .access_manager
        .try_schedule(&op, &MIN_DELAY, &intruder)
        .is_err());
}

#[test]
fn zero_delay_executes_without_prior_schedule() {
    let e = Env::default();
    e.mock_all_auths();
    // Move past the timelock's reserved ledger sentinels
    // so a zero-delay operation lands in the `Ready` state when scheduled.
    e.ledger().with_mut(|l| l.sequence_number = 10);

    let admin = Address::generate(&e);
    let executor = Address::generate(&e);

    let access_manager_addr = e.register(AccessManager, (admin.clone(), 0u32));
    let access_manager = AccessManagerClient::new(&e, &access_manager_addr);
    access_manager.grant_role(&executor, &symbol_short!("executor"), &admin);

    let asset_addr = e.register(MockAsset, (access_manager_addr.clone(),));
    let asset = MockAssetClient::new(&e, &asset_addr);

    let new_minter = Address::generate(&e);
    let op = grant_minter_op(&e, &asset.address, &new_minter, &access_manager_addr);

    access_manager.execute(&op, &executor);
    assert!(asset
        .has_role(&new_minter, &symbol_short!("minter"))
        .is_some());

    assert!(access_manager.try_execute(&op, &executor).is_err());
}

#[test]
fn execute_without_schedule_fails_when_delay_is_nonzero() {
    let s = setup();
    let new_minter = Address::generate(&s.e);
    let op = grant_minter_op(
        &s.e,
        &s.asset.address,
        &new_minter,
        &s.access_manager.address,
    );

    assert!(s.access_manager.try_execute(&op, &s.executor).is_err());
}
