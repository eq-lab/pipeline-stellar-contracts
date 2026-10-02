#![cfg(test)]
extern crate std;

use access_manager::{AccessManager, AccessManagerClient};
use loan_registry::{ImmutableLoanData, LoanRegistry, LoanRegistryClient, RepaymentData};
use soroban_sdk::{
    contract, contractimpl, symbol_short,
    testutils::{Address as _, IssuerFlags},
    token::TokenClient,
    vec, BytesN, IntoVal, MuxedAddress, String, TryFromVal,
};

use super::*;

const UNIT: u128 = 10_000_000;

/// Stands in for the collateral registry: `cargo_quantity` as set.
#[contract]
struct MockCollateral;

#[contractimpl]
impl MockCollateral {
    pub fn set_quantity(e: &Env, loan_id: u32, qty: i128) {
        e.storage()
            .persistent()
            .set(&(symbol_short!("q"), loan_id), &qty);
    }
    pub fn cargo_quantity(e: &Env, loan_id: u32) -> i128 {
        e.storage()
            .persistent()
            .get(&(symbol_short!("q"), loan_id))
            .unwrap_or(0)
    }
}

struct Setup<'a> {
    env: Env,
    admin: Address,
    am: AccessManagerClient<'a>,
    registry: LoanRegistryClient<'a>,
    collateral: MockCollateralClient<'a>,
    capital_wallet: Address,
    debt_issuer: Address,
    cargo_issuer: Address,
    factory: DealTokenFactoryClient<'a>,
}

/// A classic issuer account with AUTH_REQUIRED, AUTH_REVOCABLE and
/// AUTH_CLAWBACK_ENABLED, as `issuer-init` sets them.
fn issuer(e: &Env) -> Address {
    let sac = e.register_stellar_asset_contract_v2(Address::generate(e));
    let issuer = sac.issuer();
    issuer.set_flag(IssuerFlags::RequiredFlag);
    issuer.set_flag(IssuerFlags::RevocableFlag);
    issuer.set_flag(IssuerFlags::ClawbackEnabledFlag);
    issuer.address()
}

fn setup<'a>() -> Setup<'a> {
    let env = Env::default();
    env.mock_all_auths();
    let e = &env;

    let admin = Address::generate(e);
    let am_addr = env.register(AccessManager, (admin.clone(),));
    let am = AccessManagerClient::new(e, &am_addr);

    let registry_addr = env.register(
        LoanRegistry,
        (
            am_addr.clone(),
            String::from_str(e, "Pipeline Loan Registry"),
            String::from_str(e, "PLLR"),
            Address::generate(e),
            Address::generate(e),
        ),
    );
    let capital_wallet = Address::generate(e);
    for (func, arg) in [
        ("set_minter", Address::generate(e).into_val(e)),
        ("set_capital_wallet", capital_wallet.clone().into_val(e)),
    ] {
        am.execute(&registry_addr, &Symbol::new(e, func), &vec![e, arg], &admin);
    }

    let collateral = MockCollateralClient::new(e, &env.register(MockCollateral, ()));
    let debt_issuer = issuer(e);
    let cargo_issuer = issuer(e);
    let factory_addr = env.register(
        DealTokenFactory,
        (
            am_addr.clone(),
            registry_addr.clone(),
            collateral.address.clone(),
            debt_issuer.clone(),
            cargo_issuer.clone(),
        ),
    );

    Setup {
        registry: LoanRegistryClient::new(e, &registry_addr),
        factory: DealTokenFactoryClient::new(e, &factory_addr),
        env,
        admin,
        am,
        collateral,
        capital_wallet,
        debt_issuer,
        cargo_issuer,
    }
}

fn exec(s: &Setup, func: &str, args: soroban_sdk::Vec<soroban_sdk::Val>) -> soroban_sdk::Val {
    s.am.execute(
        &s.factory.address,
        &Symbol::new(&s.env, func),
        &args,
        &s.admin,
    )
}

fn draw_loan(s: &Setup) -> u32 {
    let e = &s.env;
    let economics = ImmutableLoanData {
        borrower_ref: BytesN::from_array(e, &[9; 32]),
        original_facility_size: 1_000 * UNIT,
        original_senior_tranche: 1_000 * UNIT,
        original_equity_tranche: 0,
        original_offtaker_price: 2_000 * UNIT,
        senior_interest_rate: 100_000,
        origination_date: 0,
        original_maturity_date: 31_557_600,
    };
    let ret = s.am.execute(
        &s.registry.address,
        &Symbol::new(e, "draw_loan"),
        &vec![
            e,
            String::from_str(e, "uri").into_val(e),
            economics.into_val(e),
        ],
        &s.admin,
    );
    u32::try_from_val(e, &ret).unwrap()
}

/// What `new-deal` does off-chain: deploys both SACs and has each issuer
/// hand its admin to the factory.
fn deploy_deal_assets(s: &Setup, loan_id: u32) {
    let e = &s.env;
    for (prefix, issuer) in [
        (&b"DEBT"[..], &s.debt_issuer),
        (&b"CARGO"[..], &s.cargo_issuer),
    ] {
        let sac = e
            .deployer()
            .with_stellar_asset(asset_xdr(e, prefix, issuer, loan_id))
            .deploy();
        StellarAssetClient::new(e, &sac).set_admin(&s.factory.address);
    }
}

fn register(s: &Setup, loan_id: u32) -> Deal {
    let e = &s.env;
    Deal::try_from_val(e, &exec(s, "register_deal", vec![e, loan_id.into_val(e)])).unwrap()
}

/// A drawn loan with its deal registered.
fn registered_loan(s: &Setup) -> (u32, Deal) {
    let loan_id = draw_loan(s);
    deploy_deal_assets(s, loan_id);
    (loan_id, register(s, loan_id))
}

fn debt_balance(s: &Setup, deal: &Deal) -> i128 {
    TokenClient::new(&s.env, &deal.debt).balance(&s.capital_wallet)
}

#[test]
fn constructor_sets_config() {
    let s = setup();
    assert_eq!(s.factory.get_owner(), Some(s.am.address.clone()));
    assert_eq!(s.factory.loan_registry(), s.registry.address);
    assert_eq!(s.factory.collateral_registry(), s.collateral.address);
    assert_eq!(s.factory.debt_issuer(), s.debt_issuer);
    assert_eq!(s.factory.cargo_issuer(), s.cargo_issuer);
}

#[test]
fn register_deal_stores_the_padded_pair() {
    let s = setup();
    let (loan_id, deal) = registered_loan(&s);

    assert_eq!(s.factory.deal(&loan_id), deal);
    assert_eq!(deal.debt, s.factory.debt_address(&loan_id));
    assert_eq!(deal.cargo, s.factory.cargo_address(&loan_id));
    let e = &s.env;
    assert_eq!(
        TokenClient::new(e, &deal.debt).symbol(),
        String::from_str(e, "DEBT0000")
    );
    assert_eq!(
        TokenClient::new(e, &deal.cargo).symbol(),
        String::from_str(e, "CARGO0000")
    );
    assert!(StellarAssetClient::new(e, &deal.cargo).authorized(&s.factory.address));
}

#[test]
fn codes_are_padded_to_four_digits_and_grow_past_them() {
    let s = setup();
    let e = &s.env;
    for (loan_id, debt, cargo) in [
        (42, "DEBT0042", "CARGO0042"),
        (9_999, "DEBT9999", "CARGO9999"),
        (10_000, "DEBT10000", "CARGO10000"),
        (MAX_LOAN_ID, "DEBT9999999", "CARGO9999999"),
    ] {
        deploy_deal_assets(&s, loan_id);
        assert_eq!(
            TokenClient::new(e, &s.factory.debt_address(&loan_id)).symbol(),
            String::from_str(e, debt)
        );
        assert_eq!(
            TokenClient::new(e, &s.factory.cargo_address(&loan_id)).symbol(),
            String::from_str(e, cargo)
        );
    }
}

#[test]
fn register_deal_rejections() {
    let s = setup();
    let e = &s.env;
    let try_register = |loan_id: u32| {
        s.am.try_execute(
            &s.factory.address,
            &Symbol::new(e, "register_deal"),
            &vec![e, loan_id.into_val(e)],
            &s.admin,
        )
    };

    // The loan must exist, even with its SACs in place.
    deploy_deal_assets(&s, 0);
    assert_eq!(
        s.factory.try_register_deal(&0).err(),
        Some(Ok(
            loan_registry::LoanRegistryError::NonExistentLoanId.into()
        ))
    );

    // SACs not deployed / admin not handed over yet (loan 0 has its SACs).
    draw_loan(&s);
    let loan_id = draw_loan(&s);
    assert!(try_register(loan_id).is_err());
    let sac = e
        .deployer()
        .with_stellar_asset(asset_xdr(e, b"DEBT", &s.debt_issuer, loan_id))
        .deploy();
    StellarAssetClient::new(e, &sac).set_admin(&s.factory.address);
    let cargo = e
        .deployer()
        .with_stellar_asset(asset_xdr(e, b"CARGO", &s.cargo_issuer, loan_id))
        .deploy();
    assert_eq!(
        s.factory.try_register_deal(&loan_id),
        Err(Ok(DealTokenFactoryError::AdminNotFactory.into()))
    );
    StellarAssetClient::new(e, &cargo).set_admin(&s.factory.address);
    register(&s, loan_id);

    assert_eq!(
        s.factory.try_register_deal(&loan_id),
        Err(Ok(DealTokenFactoryError::AlreadyRegistered.into()))
    );
    assert_eq!(
        s.factory.try_debt_address(&(MAX_LOAN_ID + 1)),
        Err(Ok(DealTokenFactoryError::LoanIdTooLarge.into()))
    );
}

#[test]
fn register_deal_is_owner_only() {
    let s = setup();
    let loan_id = draw_loan(&s);
    deploy_deal_assets(&s, loan_id);
    s.env.mock_auths(&[]);
    assert!(s.factory.try_register_deal(&loan_id).is_err());
}

#[test]
fn sync_debt_mirrors_outstanding_and_keeps_the_holder_frozen() {
    let s = setup();
    let (loan_id, deal) = registered_loan(&s);
    let sac = StellarAssetClient::new(&s.env, &deal.debt);

    s.registry.disburse(&loan_id, &(500 * UNIT));
    s.factory.sync_debt(&loan_id);
    assert_eq!(debt_balance(&s, &deal), 500 * UNIT as i128);
    assert!(!sac.authorized(&s.capital_wallet));

    s.registry.record_payment(
        &loan_id,
        &RepaymentData {
            offtaker_received: 200 * UNIT,
            senior_principal_repaid: 200 * UNIT,
            senior_interest: 0,
            equity_distributed: 0,
            mgmt_fee: 0,
            perf_fee: 0,
            oet_alloc: 0,
        },
    );
    s.factory.sync_debt(&loan_id);
    assert_eq!(debt_balance(&s, &deal), 300 * UNIT as i128);
    assert!(!sac.authorized(&s.capital_wallet));

    // Nothing to do: no mint, no clawback.
    s.factory.sync_debt(&loan_id);
    assert_eq!(debt_balance(&s, &deal), 300 * UNIT as i128);
}

#[test]
fn debt_cannot_move_out_of_the_capital_wallet() {
    let s = setup();
    let (loan_id, deal) = registered_loan(&s);
    s.registry.disburse(&loan_id, &(500 * UNIT));
    s.factory.sync_debt(&loan_id);

    let other = Address::generate(&s.env);
    assert!(TokenClient::new(&s.env, &deal.debt)
        .try_transfer(&s.capital_wallet, MuxedAddress::from(other), &1)
        .is_err());
}

#[test]
fn sync_cargo_mirrors_pledged_quantity() {
    let s = setup();
    let (loan_id, deal) = registered_loan(&s);
    let cargo = TokenClient::new(&s.env, &deal.cargo);

    s.collateral.set_quantity(&loan_id, &1_000);
    s.factory.sync_cargo(&loan_id);
    assert_eq!(cargo.balance(&s.factory.address), 1_000);

    s.collateral.set_quantity(&loan_id, &400);
    s.factory.sync_cargo(&loan_id);
    assert_eq!(cargo.balance(&s.factory.address), 400);
}

#[test]
fn sync_needs_a_registered_deal() {
    let s = setup();
    let loan_id = draw_loan(&s);
    let err = Err(Ok(DealTokenFactoryError::NotRegistered.into()));
    assert_eq!(s.factory.try_sync_debt(&loan_id), err);
    assert_eq!(s.factory.try_sync_cargo(&loan_id), err);
}

#[test]
fn set_issuers_changes_future_deal_addresses() {
    let s = setup();
    let before = s.factory.debt_address(&7);
    let (debt_issuer, cargo_issuer) = (issuer(&s.env), issuer(&s.env));
    exec(
        &s,
        "set_issuers",
        vec![
            &s.env,
            debt_issuer.into_val(&s.env),
            cargo_issuer.into_val(&s.env),
        ],
    );
    assert_ne!(s.factory.debt_address(&7), before);
    assert_eq!(s.factory.debt_issuer(), debt_issuer);
}
