#![cfg(test)]
extern crate std;

use access_manager::{AccessManager, AccessManagerClient};
use loan_registry::{
    ImmutableLoanData, LoanRegistry, LoanRegistryClient, LocationType, LocationUpdate,
    RepaymentData,
};
use soroban_sdk::{
    symbol_short,
    testutils::{Address as _, Ledger as _},
    token::{StellarAssetClient, TokenClient},
    vec, Address, Env, IntoVal, String, Symbol, TryFromVal, Val, Vec,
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
const TREASURER: Symbol = symbol_short!("treasurer");

struct Setup<'a> {
    env: Env,
    treasurer: Address,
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
    let treasurer = Address::generate(&env);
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

    access_manager.execute(
        &registry_addr,
        &Symbol::new(&env, "set_yield_minter"),
        &vec![&env, ym_addr.into_val(&env)],
        &admin,
    );

    access_manager.set_target_function_role(
        &registry_addr,
        &vec![
            &env,
            Symbol::new(&env, "draw_loan"),
            Symbol::new(&env, "record_payment"),
        ],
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
    access_manager.set_target_function_role(
        &ym_addr,
        &vec![&env, Symbol::new(&env, "set_treasury")],
        &TREASURER,
        &admin,
    );
    access_manager.grant_role(&MINTER, &minter, &0, &admin);
    access_manager.grant_role(&TREASURER, &treasurer, &0, &admin);

    Setup {
        env: env.clone(),
        treasurer,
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

fn draw_loan(s: &Setup, borrower: &Address) -> u32 {
    let e = &s.env;
    let economics = ImmutableLoanData {
        original_facility_size: FACILITY,
        original_senior_tranche: SENIOR_TRANCHE,
        original_equity_tranche: EQUITY_TRANCHE,
        original_offtaker_price: FACILITY,
        senior_interest_rate: RATE,
        origination_date: 0,
        original_maturity_date: YEAR,
    };
    let location = LocationUpdate {
        location_type: LocationType::Vessel,
        location_identifier: String::from_str(e, "location"),
        tracking_url: String::from_str(e, "tracking url"),
        updated_at: 0,
    };
    let ret = exec(
        s,
        &s.servicer,
        &s.registry.address,
        "draw_loan",
        vec![
            e,
            borrower.into_val(e),
            String::from_str(e, "metadata uri").into_val(e),
            economics.into_val(e),
            1_000_000u32.into_val(e),
            location.into_val(e),
        ],
    );
    u32::try_from_val(e, &ret).unwrap()
}

fn record_payment(s: &Setup, loan_id: u32, repayment: &RepaymentData) -> u32 {
    let e = &s.env;
    let ret = exec(
        s,
        &s.servicer,
        &s.registry.address,
        "record_payment",
        vec![e, loan_id.into_val(e), repayment.clone().into_val(e)],
    );
    u32::try_from_val(e, &ret).unwrap()
}

fn yield_repayment() -> RepaymentData {
    RepaymentData {
        offtaker_received: 100_000_000,
        senior_principal_repaid: 0,
        senior_interest: 50_000_000,
        equity_distributed: 0,
        mgmt_fee: 1_000_000,
        perf_fee: 2_000_000,
        oet_alloc: 3_000_000,
    }
}

fn draw_and_record(s: &Setup) -> (u32, u32) {
    let borrower = Address::generate(&s.env);
    let loan_id = draw_loan(s, &borrower);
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
fn mint_yield_splits_between_vault_and_treasury_and_marks_minted() {
    let s = setup();
    let (loan_id, repayment_id) = draw_and_record(&s);

    assert!(s.registry.can_yield_be_minted(&loan_id, &repayment_id));

    s.yield_minter
        .mint_yield(&s.minter, &loan_id, &repayment_id);

    assert_eq!(s.plusd.balance(&s.vault), 50_000_000);
    assert_eq!(s.plusd.balance(&s.treasury), 6_000_000);
    assert!(!s.registry.can_yield_be_minted(&loan_id, &repayment_id));
}

#[test]
#[should_panic(expected = "Error(Contract, #7)")]
fn mint_yield_twice_is_rejected() {
    let s = setup();
    let (loan_id, repayment_id) = draw_and_record(&s);
    s.yield_minter
        .mint_yield(&s.minter, &loan_id, &repayment_id);
    s.yield_minter
        .mint_yield(&s.minter, &loan_id, &repayment_id);
}

#[test]
#[should_panic(expected = "Error(Contract, #8)")]
fn mint_yield_unknown_repayment_is_rejected() {
    let s = setup();
    let borrower = Address::generate(&s.env);
    let loan_id = draw_loan(&s, &borrower);
    s.yield_minter.mint_yield(&s.minter, &loan_id, &0);
}

#[test]
#[should_panic(expected = "Error(Contract, #1)")]
fn mint_yield_with_zero_amounts_is_rejected() {
    let s = setup();
    let borrower = Address::generate(&s.env);
    let loan_id = draw_loan(&s, &borrower);

    let empty = RepaymentData {
        offtaker_received: 10,
        senior_principal_repaid: 0,
        senior_interest: 0,
        equity_distributed: 0,
        mgmt_fee: 0,
        perf_fee: 0,
        oet_alloc: 0,
    };
    let repayment_id = record_payment(&s, loan_id, &empty);
    s.yield_minter
        .mint_yield(&s.minter, &loan_id, &repayment_id);
}

#[test]
#[should_panic]
fn non_minter_cannot_mint_yield() {
    let s = setup();
    let (loan_id, repayment_id) = draw_and_record(&s);
    let stranger = Address::generate(&s.env);
    s.yield_minter
        .mint_yield(&stranger, &loan_id, &repayment_id);
}

#[test]
fn admin_can_set_treasury() {
    let s = setup();
    let new_treasury = Address::generate(&s.env);
    s.yield_minter.set_treasury(&s.treasurer, &new_treasury);
    assert_eq!(s.yield_minter.treasury(), new_treasury);
}

#[test]
#[should_panic(expected = "Error(Contract, #2)")]
fn set_treasury_to_same_value_is_rejected() {
    let s = setup();
    s.yield_minter.set_treasury(&s.treasurer, &s.treasury);
}

#[test]
#[should_panic]
fn non_admin_cannot_set_treasury() {
    let s = setup();
    let new_treasury = Address::generate(&s.env);
    s.yield_minter.set_treasury(&s.minter, &new_treasury);
}

#[test]
fn yield_routes_to_updated_treasury() {
    let s = setup();
    let new_treasury = Address::generate(&s.env);
    s.yield_minter.set_treasury(&s.treasurer, &new_treasury);

    let (loan_id, repayment_id) = draw_and_record(&s);
    s.yield_minter
        .mint_yield(&s.minter, &loan_id, &repayment_id);

    assert_eq!(s.plusd.balance(&new_treasury), 6_000_000);
    assert_eq!(s.plusd.balance(&s.treasury), 0);
}
