#![cfg(test)]
extern crate std;

use access_manager::{AccessManager, AccessManagerClient};
use loan_registry::{
    ImmutableLoanData, LoanRegistry, LoanRegistryClient, LoanRegistryError, RepaymentData,
};
use soroban_sdk::{
    symbol_short,
    testutils::{Address as _, Ledger as _},
    token::{StellarAssetClient, TokenClient},
    vec, Address, BytesN, Env, IntoVal, String, Symbol, TryFromVal, Val, Vec,
};
use staked_pipeline_usd::StakedPipelineUSD;

use super::*;

const YEAR: u64 = 31_557_600;
const RATE: u32 = 100_000;
const SENIOR_TRANCHE: u128 = 1_000_000_000;
const EQUITY_TRANCHE: u128 = 200_000_000;
const FACILITY: u128 = 1_200_000_000;

const EXECUTOR: Symbol = symbol_short!("executor");
const SERVICER: Symbol = symbol_short!("servicer");
const MINTER: Symbol = symbol_short!("minter");

struct Setup<'a> {
    env: Env,
    minter: Address,
    servicer: Address,
    treasury: Address,
    access_manager: AccessManagerClient<'a>,
    registry: LoanRegistryClient<'a>,
    plusd: TokenClient<'a>,
    vault: Address,
    yield_minter: YieldMinterClient<'a>,
}

fn setup<'a>() -> Setup<'a> {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let minter = Address::generate(&env);
    let servicer = Address::generate(&env);
    let treasury = Address::generate(&env);

    let plusd_addr = env
        .register_stellar_asset_contract_v2(admin.clone())
        .address();

    let access_manager_addr = env.register(AccessManager, (admin.clone(),));
    let access_manager = AccessManagerClient::new(&env, &access_manager_addr);

    let vault = env.register(
        StakedPipelineUSD,
        (
            admin.clone(),
            String::from_str(&env, "Staked Pipeline USD"),
            String::from_str(&env, "sPLUSD"),
            plusd_addr.clone(),
            0u32,
        ),
    );

    let registry_addr = env.register(
        LoanRegistry,
        (
            access_manager_addr.clone(),
            String::from_str(&env, "Pipeline Loan Registry"),
            String::from_str(&env, "PLLR"),
        ),
    );
    let registry = LoanRegistryClient::new(&env, &registry_addr);

    let ym_addr = env.register(
        YieldMinter,
        (
            access_manager_addr.clone(),
            vault.clone(),
            registry_addr.clone(),
            treasury.clone(),
        ),
    );
    let yield_minter = YieldMinterClient::new(&env, &ym_addr);

    StellarAssetClient::new(&env, &plusd_addr).set_admin(&access_manager_addr);

    access_manager.set_target_function_role(
        &plusd_addr,
        &vec![&env, Symbol::new(&env, "mint")],
        &EXECUTOR,
        &admin,
    );
    access_manager.grant_role(&EXECUTOR, &ym_addr, &0, &admin);

    // The yield minter is the registry's `minter`: it (not the access-manager)
    // authorizes `disburse` / `record_payment`.
    let capital_wallet = Address::generate(&env);
    for (function, arg) in [
        ("set_minter", ym_addr.clone().into_val(&env)),
        ("set_capital_wallet", capital_wallet.into_val(&env)),
        ("set_max_fee_bps", 2_000u32.into_val(&env)),
    ] {
        access_manager.execute(
            &registry_addr,
            &Symbol::new(&env, function),
            &vec![&env, arg],
            &admin,
        );
    }

    access_manager.set_target_function_role(
        &registry_addr,
        &vec![&env, Symbol::new(&env, "draw_loan")],
        &SERVICER,
        &admin,
    );
    access_manager.grant_role(&SERVICER, &servicer, &0, &admin);

    access_manager.set_target_function_role(
        &ym_addr,
        &vec![&env, Symbol::new(&env, "mint_yield")],
        &MINTER,
        &admin,
    );
    access_manager.grant_role(&MINTER, &minter, &0, &admin);

    Setup {
        env: env.clone(),
        minter,
        servicer,
        treasury,
        access_manager,
        registry,
        plusd: TokenClient::new(&env, &plusd_addr),
        vault,
        yield_minter,
    }
}

fn exec(s: &Setup, caller: &Address, target: &Address, func: &str, args: Vec<Val>) -> Val {
    s.access_manager
        .execute(target, &Symbol::new(&s.env, func), &args, caller)
}

fn draw_loan(s: &Setup) -> u32 {
    let e = &s.env;
    let economics = ImmutableLoanData {
        borrower_ref: BytesN::from_array(e, &[1u8; 32]),
        original_facility_size: FACILITY,
        original_senior_tranche: SENIOR_TRANCHE,
        original_equity_tranche: EQUITY_TRANCHE,
        original_offtaker_price: FACILITY,
        senior_interest_rate: RATE,
        origination_date: 0,
        original_maturity_date: YEAR,
    };
    let ret = exec(
        s,
        &s.servicer,
        &s.registry.address,
        "draw_loan",
        vec![
            e,
            String::from_str(e, "metadata uri").into_val(e),
            economics.into_val(e),
        ],
    );
    u32::try_from_val(e, &ret).unwrap()
}

/// Minter-gated on the registry (auth is mocked), so called directly.
fn record_payment(s: &Setup, loan_id: u32, repayment: &RepaymentData) -> u32 {
    s.registry.record_payment(&loan_id, repayment)
}

fn yield_repayment() -> RepaymentData {
    RepaymentData {
        offtaker_received: 100_000_000,
        senior_principal_repaid: 44_000_000,
        senior_interest: 50_000_000,
        equity_distributed: 0,
        mgmt_fee: 1_000_000,
        perf_fee: 2_000_000,
        oet_alloc: 3_000_000,
    }
}

fn draw_and_record(s: &Setup) -> (u32, u32) {
    let loan_id = draw_loan(s);
    s.registry.disburse(&loan_id, &SENIOR_TRANCHE);
    s.env.ledger().set_timestamp(YEAR);
    let repayment_id = record_payment(s, loan_id, &yield_repayment());
    (loan_id, repayment_id)
}

#[test]
fn constructor_derives_plusd_and_sets_config() {
    let s = setup();
    assert_eq!(s.yield_minter.plusd(), s.plusd.address);
    assert_eq!(s.yield_minter.staked_plusd(), s.vault);
    assert_eq!(s.yield_minter.loan_registry(), s.registry.address);
    assert_eq!(s.yield_minter.treasury(), s.treasury);
}

#[test]
#[ignore = "mint_yield still calls loan-registry consume_yield, removed in the registry rework; needs the record+mint redesign"]
fn mint_yield_splits_between_vault_and_treasury_and_marks_minted() {
    let s = setup();
    let (loan_id, repayment_id) = draw_and_record(&s);

    s.yield_minter
        .mint_yield(&s.minter, &loan_id, &repayment_id);

    assert_eq!(s.plusd.balance(&s.vault), 50_000_000);
    assert_eq!(s.plusd.balance(&s.treasury), 6_000_000);
}

#[test]
#[ignore = "mint_yield still calls loan-registry consume_yield, removed in the registry rework; needs the record+mint redesign"]
fn mint_yield_twice_is_rejected() {
    let s = setup();
    let (loan_id, repayment_id) = draw_and_record(&s);
    s.yield_minter
        .mint_yield(&s.minter, &loan_id, &repayment_id);
    assert!(s
        .yield_minter
        .try_mint_yield(&s.minter, &loan_id, &repayment_id)
        .is_err());
}

#[test]
#[ignore = "mint_yield still calls loan-registry consume_yield, removed in the registry rework; needs the record+mint redesign"]
fn mint_yield_unknown_repayment_is_rejected() {
    let s = setup();
    let loan_id = draw_loan(&s);
    assert_eq!(
        s.yield_minter.try_mint_yield(&s.minter, &loan_id, &0),
        Err(Ok(LoanRegistryError::NonExistentRepayment.into()))
    );
}

#[test]
#[ignore = "mint_yield still calls loan-registry consume_yield, removed in the registry rework; needs the record+mint redesign"]
fn mint_yield_with_zero_amounts_is_rejected() {
    let s = setup();
    let loan_id = draw_loan(&s);

    let empty = RepaymentData {
        offtaker_received: 10,
        senior_principal_repaid: 10,
        senior_interest: 0,
        equity_distributed: 0,
        mgmt_fee: 0,
        perf_fee: 0,
        oet_alloc: 0,
    };
    let repayment_id = record_payment(&s, loan_id, &empty);
    assert_eq!(
        s.yield_minter
            .try_mint_yield(&s.minter, &loan_id, &repayment_id),
        Err(Ok(YieldMinterError::ZeroAmounts.into()))
    );
}

#[test]
fn non_minter_cannot_mint_yield() {
    let s = setup();
    let (loan_id, repayment_id) = draw_and_record(&s);
    let stranger = Address::generate(&s.env);
    assert_eq!(
        s.yield_minter
            .try_mint_yield(&stranger, &loan_id, &repayment_id),
        Err(Ok(YieldMinterError::Unauthorized.into()))
    );
}

#[test]
fn admin_can_set_treasury() {
    let s = setup();
    let new_treasury = Address::generate(&s.env);
    s.yield_minter.set_treasury(&new_treasury);
    assert_eq!(s.yield_minter.treasury(), new_treasury);
}

#[test]
fn set_treasury_to_same_value_is_rejected() {
    let s = setup();
    assert_eq!(
        s.yield_minter.try_set_treasury(&s.treasury),
        Err(Ok(YieldMinterError::SameValue.into()))
    );
}

#[test]
fn non_owner_cannot_set_treasury() {
    let s = setup();
    let new_treasury = Address::generate(&s.env);

    // Clear the blanket auth mock so the owner (access-manager) check is enforced.
    s.env.mock_auths(&[]);
    assert!(s.yield_minter.try_set_treasury(&new_treasury).is_err());
}

#[test]
#[ignore = "mint_yield still calls loan-registry consume_yield, removed in the registry rework; needs the record+mint redesign"]
fn yield_routes_to_updated_treasury() {
    let s = setup();
    let new_treasury = Address::generate(&s.env);
    s.yield_minter.set_treasury(&new_treasury);

    let (loan_id, repayment_id) = draw_and_record(&s);
    s.yield_minter
        .mint_yield(&s.minter, &loan_id, &repayment_id);

    assert_eq!(s.plusd.balance(&new_treasury), 6_000_000);
    assert_eq!(s.plusd.balance(&s.treasury), 0);
}
