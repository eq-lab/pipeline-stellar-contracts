#![cfg(test)]

use access_manager::{AccessManager, AccessManagerClient};
use soroban_sdk::{
    address_payload::AddressPayload, symbol_short, testutils::Address as _, token::TokenClient,
    vec, BytesN, IntoVal, String, Symbol, TryFromVal,
};

use super::*;

const ISSUER_ROLE: Symbol = symbol_short!("issuer");

struct Setup<'a> {
    env: Env,
    admin: Address,
    access_manager: AccessManagerClient<'a>,
    factory: DealTokenFactoryClient<'a>,
    issuer: Address,
}

/// Builds a classic-account (`G...`) `Address` from an arbitrary 32-byte
/// "public key". `Address::generate` only ever produces contract addresses,
/// so tests that need an asset issuer construct one directly instead.
fn account_address(env: &Env, seed: u8) -> Address {
    let key = BytesN::from_array(env, &[seed; 32]);
    Address::from_payload(env, AddressPayload::AccountIdPublicKeyEd25519(key))
}

fn setup<'a>() -> Setup<'a> {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let issuer = account_address(&env, 7);

    let access_manager_addr = env.register(AccessManager, (admin.clone(),));
    let access_manager = AccessManagerClient::new(&env, &access_manager_addr);

    let factory_addr = env.register(DealTokenFactory, (access_manager_addr.clone(),));
    let factory = DealTokenFactoryClient::new(&env, &factory_addr);

    access_manager.set_target_function_role(
        &factory.address,
        &vec![&env, Symbol::new(&env, "register_deal")],
        &ISSUER_ROLE,
        &admin,
    );
    access_manager.grant_role(&ISSUER_ROLE, &issuer, &0, &admin);

    Setup {
        env,
        admin,
        access_manager,
        factory,
        issuer,
    }
}

/// Calls `register_deal` the way it's meant to be called: relayed through
/// the access manager, with `caller` doubling as `issuer`.
fn register_deal(s: &Setup, caller: &Address) -> (Address, Address) {
    let ret = s.access_manager.execute(
        &s.factory.address,
        &Symbol::new(&s.env, "register_deal"),
        &vec![&s.env, caller.into_val(&s.env)],
        caller,
    );
    <(Address, Address)>::try_from_val(&s.env, &ret).unwrap()
}

#[test]
fn init_sets_access_manager_ownership() {
    let s = setup();
    assert_eq!(
        s.factory.get_owner(),
        Some(s.access_manager.address.clone())
    );
}

#[test]
fn registers_deal_owned_by_access_manager() {
    let s = setup();

    let (debt, cargo) = register_deal(&s, &s.issuer);

    let debt_client = TokenClient::new(&s.env, &debt);
    let cargo_client = TokenClient::new(&s.env, &cargo);
    assert_eq!(debt_client.symbol(), String::from_str(&s.env, "DEBT0"));
    assert_eq!(cargo_client.symbol(), String::from_str(&s.env, "CARGO0"));

    assert_eq!(
        StellarAssetClient::new(&s.env, &debt).admin(),
        s.access_manager.address
    );
    assert_eq!(
        StellarAssetClient::new(&s.env, &cargo).admin(),
        s.access_manager.address
    );

    assert_eq!(s.factory.next_counter(), 1);
}

#[test]
fn counter_increments_across_different_issuers() {
    let s = setup();
    let other_issuer = account_address(&s.env, 42);
    s.access_manager
        .grant_role(&ISSUER_ROLE, &other_issuer, &0, &s.admin);

    let (first_debt, _) = register_deal(&s, &s.issuer);
    let (second_debt, _) = register_deal(&s, &other_issuer);

    assert_eq!(
        TokenClient::new(&s.env, &first_debt).symbol(),
        String::from_str(&s.env, "DEBT0")
    );
    assert_eq!(
        TokenClient::new(&s.env, &second_debt).symbol(),
        String::from_str(&s.env, "DEBT1")
    );
    assert_eq!(s.factory.next_counter(), 2);
}

#[test]
fn same_counter_deploys_deterministic_addresses() {
    let s = setup();

    let counter = s.factory.next_counter();
    let expected_debt = s.factory.deployed_debt_address(&s.issuer, &counter);
    let expected_cargo = s.factory.deployed_cargo_address(&s.issuer, &counter);

    let (debt, cargo) = register_deal(&s, &s.issuer);

    assert_eq!(debt, expected_debt);
    assert_eq!(cargo, expected_cargo);
}

#[test]
fn adopts_a_front_run_deployment_instead_of_panicking() {
    let s = setup();
    let counter = s.factory.next_counter();

    // Simulate someone else pre-empting us: deployment is permissionless, so
    // anyone can compute and deploy our next `DEBT<counter>` address first.
    let front_run_debt =
        DealTokenFactory::asset_deployer(&s.env, b"DEBT", &s.issuer, counter).deploy();

    let (debt, cargo) = register_deal(&s, &s.issuer);

    assert_eq!(debt, front_run_debt);
    assert_eq!(
        StellarAssetClient::new(&s.env, &debt).admin(),
        s.access_manager.address
    );
    assert_eq!(
        StellarAssetClient::new(&s.env, &cargo).admin(),
        s.access_manager.address
    );
    assert_eq!(s.factory.next_counter(), counter + 1);
}

#[test]
#[should_panic(expected = "Error(Contract, #1)")]
fn rejects_caller_without_issuer_role() {
    let s = setup();
    let stranger = account_address(&s.env, 99);

    register_deal(&s, &stranger);
}

#[test]
#[should_panic(expected = "Error(Contract, #1)")]
fn rejects_contract_issuer() {
    let s = setup();
    let contract_issuer = Address::generate(&s.env);
    s.access_manager
        .grant_role(&ISSUER_ROLE, &contract_issuer, &0, &s.admin);

    register_deal(&s, &contract_issuer);
}

#[test]
#[should_panic(expected = "Error(Contract, #2)")]
fn rejects_counter_too_large_for_asset_code() {
    let s = setup();
    s.env.as_contract(&s.factory.address, || {
        store::set_next_counter(&s.env, 10_000_000);
    });

    register_deal(&s, &s.issuer);
}
