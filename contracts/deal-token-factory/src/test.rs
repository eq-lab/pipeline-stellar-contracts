#![cfg(test)]
extern crate std;

use access_manager::{AccessManager, AccessManagerClient};
use loan_registry::{ImmutableLoanData, LoanRegistry, LoanRegistryClient, RepaymentData};
use soroban_sdk::{
    contracttype,
    testutils::{Address as _, AuthorizedFunction, AuthorizedInvocation, IssuerFlags},
    token::TokenClient,
    vec, BytesN, IntoVal, MuxedAddress, String, TryFromVal,
};

use super::*;

const UNIT: u128 = 10_000_000;

struct Setup<'a> {
    env: Env,
    admin: Address,
    am: AccessManagerClient<'a>,
    registry: LoanRegistryClient<'a>,
    capital_wallet: Address,
    debt_issuer: Address,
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

    let debt_issuer = issuer(e);
    let factory_addr = env.register(
        DealTokenFactory,
        (am_addr.clone(), registry_addr.clone(), debt_issuer.clone()),
    );
    // As `setup-access` wires it: `register_deal` is a TRUSTEE function, and
    // the issuer, whose signature hands each SAC's admin over, is a trustee.
    let trustee = Symbol::new(e, "TRUSTEE");
    am.set_target_function_role(
        &factory_addr,
        &vec![e, Symbol::new(e, "register_deal")],
        &trustee,
        &admin,
    );
    am.grant_role(&trustee, &debt_issuer, &0, &admin);

    Setup {
        registry: LoanRegistryClient::new(e, &registry_addr),
        factory: DealTokenFactoryClient::new(e, &factory_addr),
        env,
        admin,
        am,
        capital_wallet,
        debt_issuer,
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

/// Deploys the loan's DEBT SAC, still admin'd by its issuer.
fn deploy_debt_sac(s: &Setup, loan_id: u32) -> Address {
    let e = &s.env;
    e.deployer()
        .with_stellar_asset(asset_xdr(e, b"DEBT", &s.debt_issuer, loan_id))
        .deploy()
}

/// Deploys the DEBT SAC and has the issuer hand its admin to the factory
/// ahead of `register_deal`, in its own transaction.
fn deploy_deal_asset(s: &Setup, loan_id: u32) {
    StellarAssetClient::new(&s.env, &deploy_debt_sac(s, loan_id)).set_admin(&s.factory.address);
}

/// `register_deal` through the access-manager, called by `caller`.
fn register_as(s: &Setup, loan_id: u32, caller: &Address) -> Deal {
    let e = &s.env;
    let ret = s.am.execute(
        &s.factory.address,
        &Symbol::new(e, "register_deal"),
        &vec![e, loan_id.into_val(e)],
        caller,
    );
    Deal::try_from_val(e, &ret).unwrap()
}

/// `register_deal` called by the issuer, as `new-deal` does.
fn register(s: &Setup, loan_id: u32) -> Deal {
    register_as(s, loan_id, &s.debt_issuer)
}

/// A drawn loan with its deal registered.
fn registered_loan(s: &Setup) -> (u32, Deal) {
    let loan_id = draw_loan(s);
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
    assert_eq!(s.factory.debt_issuer(), s.debt_issuer);
}

#[test]
fn register_deal_stores_the_padded_debt() {
    let s = setup();
    let (loan_id, deal) = registered_loan(&s);

    assert_eq!(s.factory.deal(&loan_id), deal);
    assert_eq!(deal.debt, s.factory.debt_address(&loan_id));
    let e = &s.env;
    assert_eq!(
        TokenClient::new(e, &deal.debt).symbol(),
        String::from_str(e, "DEBT0000")
    );
}

#[test]
fn codes_are_padded_to_four_digits_and_grow_past_them() {
    let s = setup();
    let e = &s.env;
    for (loan_id, debt) in [
        (42, "DEBT0042"),
        (9_999, "DEBT9999"),
        (10_000, "DEBT10000"),
        (MAX_LOAN_ID, "DEBT9999999"),
    ] {
        deploy_debt_sac(&s, loan_id);
        assert_eq!(
            TokenClient::new(e, &s.factory.debt_address(&loan_id)).symbol(),
            String::from_str(e, debt)
        );
    }
}

#[test]
fn register_deal_deploys_the_sac_and_takes_its_admin() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s);
    let debt = s.factory.debt_address(&loan_id);
    assert!(!debt.exists());

    let deal = register(&s, loan_id);
    // One issuer signature, on the access-manager call, covers the handover.
    let args: soroban_sdk::Vec<soroban_sdk::Val> = vec![e, loan_id.into_val(e)];
    assert_eq!(
        e.auths(),
        std::vec![(
            s.debt_issuer.clone(),
            AuthorizedInvocation {
                function: AuthorizedFunction::Contract((
                    s.am.address.clone(),
                    Symbol::new(e, "execute"),
                    (
                        s.factory.address.clone(),
                        Symbol::new(e, "register_deal"),
                        args,
                        s.debt_issuer.clone(),
                    )
                        .into_val(e),
                )),
                sub_invocations: std::vec![AuthorizedInvocation {
                    function: AuthorizedFunction::Contract((
                        debt.clone(),
                        Symbol::new(e, "set_admin"),
                        (s.factory.address.clone(),).into_val(e),
                    )),
                    sub_invocations: std::vec![],
                }],
            },
        )]
    );
    assert_eq!(deal.debt, debt);
    assert_eq!(StellarAssetClient::new(e, &debt).admin(), s.factory.address);
}

/// Deployment is permissionless: a SAC someone deployed first is adopted.
#[test]
fn register_deal_adopts_a_deployed_sac() {
    let s = setup();
    let loan_id = draw_loan(&s);
    let sac = deploy_debt_sac(&s, loan_id);

    assert_eq!(register(&s, loan_id).debt, sac);
    assert_eq!(
        StellarAssetClient::new(&s.env, &sac).admin(),
        s.factory.address
    );
}

/// Another trustee needs the issuer's own signature on a fresh SAC's
/// handover, and none for a SAC the issuer already handed over.
#[test]
fn register_deal_by_another_trustee() {
    let s = setup();
    let e = &s.env;
    let trustee = Address::generate(e);
    s.am.grant_role(&Symbol::new(e, "TRUSTEE"), &trustee, &0, &s.admin);

    let loan_id = draw_loan(&s);
    assert!(s
        .am
        .try_execute(
            &s.factory.address,
            &Symbol::new(e, "register_deal"),
            &vec![e, loan_id.into_val(e)],
            &trustee,
        )
        .is_err());
    assert!(!s.factory.debt_address(&loan_id).exists());
    deploy_deal_asset(&s, loan_id);
    register_as(&s, loan_id, &trustee);

    // The issuer signs the nested `set_admin` separately.
    e.mock_all_auths_allowing_non_root_auth();
    let loan_id = draw_loan(&s);
    register_as(&s, loan_id, &trustee);
    assert_eq!(
        StellarAssetClient::new(e, &s.factory.debt_address(&loan_id)).admin(),
        s.factory.address
    );
}

#[test]
fn register_deal_rejections() {
    let s = setup();
    let e = &s.env;

    // The loan must exist.
    assert_eq!(
        s.factory.try_register_deal(&0).err(),
        Some(Ok(
            loan_registry::LoanRegistryError::NonExistentLoanId.into()
        ))
    );

    // The issuer handed the SAC's admin elsewhere.
    let loan_id = draw_loan(&s);
    StellarAssetClient::new(e, &deploy_debt_sac(&s, loan_id)).set_admin(&Address::generate(e));
    assert_eq!(
        s.factory.try_register_deal(&loan_id),
        Err(Ok(DealTokenFactoryError::AdminNotFactory.into()))
    );

    let loan_id = draw_loan(&s);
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

/// The pre-upgrade deal record: `Deal(loan_id)` -> `{debt, cargo}`.
#[contracttype]
struct CargoEraDeal {
    debt: Address,
    cargo: Address,
}

/// On a deployment upgraded from the CARGO version the old pair is ignored
/// and the loan registers again.
#[test]
fn register_deal_ignores_a_cargo_era_deal() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s);
    let old = CargoEraDeal {
        debt: s.factory.debt_address(&loan_id),
        cargo: Address::generate(e),
    };
    e.as_contract(&s.factory.address, || {
        e.storage()
            .persistent()
            .set(&(Symbol::new(e, "Deal"), loan_id), &old);
    });

    assert_eq!(
        s.factory.try_deal(&loan_id),
        Err(Ok(DealTokenFactoryError::NotRegistered.into()))
    );
    let deal = register(&s, loan_id);
    assert_eq!(s.factory.deal(&loan_id), deal);
}

#[test]
fn register_deal_is_owner_only() {
    let s = setup();
    let loan_id = draw_loan(&s);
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
fn sync_needs_a_registered_deal() {
    let s = setup();
    let loan_id = draw_loan(&s);
    assert_eq!(
        s.factory.try_sync_debt(&loan_id),
        Err(Ok(DealTokenFactoryError::NotRegistered.into()))
    );
}

#[test]
fn set_debt_issuer_changes_future_deal_addresses() {
    let s = setup();
    let before = s.factory.debt_address(&7);
    let debt_issuer = issuer(&s.env);
    exec(
        &s,
        "set_debt_issuer",
        vec![&s.env, debt_issuer.into_val(&s.env)],
    );
    assert_ne!(s.factory.debt_address(&7), before);
    assert_eq!(s.factory.debt_issuer(), debt_issuer);
}
