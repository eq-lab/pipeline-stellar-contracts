#![cfg(test)]
use access_manager::{AccessManager, AccessManagerClient, AccessManagerError};
use soroban_sdk::{
    contract, contractimpl, symbol_short,
    testutils::{Address as _, Events as _, Ledger as _},
    vec, Address, BytesN, Env, Event, IntoVal, String, Symbol, TryFromVal, Val, Vec,
};
use stellar_contract_utils::pausable::PausableError;

use super::*;

const NAME: &str = "Pipeline Loan Registry";
const SYMBOL: &str = "PLLR";

const SERVICER_ROLE: Symbol = symbol_short!("servicer");

const DEFAULT_SENIOR_TRANCHE: u128 = 1_000_000_000;
const DEFAULT_EQUITY_TRANCHE: u128 = 200_000_000;
const DEFAULT_FACILITY: u128 = 1_200_000_000;
const DEFAULT_RATE: u32 = ONE as u32 / 10;
const DEFAULT_METADATA_URI: &str = "metadata uri";
const DEFAULT_MAX_FEE_BPS: u32 = 2_000;
const DEFAULT_MAX_RESIDUAL: u128 = 1_000;
const DAY: u64 = 86_400;

// ################## MOCK sPLUSD / POCKET ##################

// Both mocks cover all but a configured `shortfall` of each request, and
// count their calls.

fn covered(e: &Env, amount: i128) -> i128 {
    let shortfall: i128 = e
        .storage()
        .instance()
        .get(&symbol_short!("short"))
        .unwrap_or(0);
    let calls: u32 = e
        .storage()
        .instance()
        .get(&symbol_short!("calls"))
        .unwrap_or(0);
    e.storage()
        .instance()
        .set(&symbol_short!("calls"), &(calls + 1));
    amount - shortfall.min(amount)
}

#[contract]
struct MockStakedPlusd;

#[contractimpl]
impl MockStakedPlusd {
    pub fn __constructor(e: &Env, shortfall: i128) {
        e.storage()
            .instance()
            .set(&symbol_short!("short"), &shortfall);
    }

    pub fn carve_out(e: &Env, _caller: Address, _loan_id: u32, amount: i128) -> i128 {
        covered(e, amount)
    }

    pub fn calls(e: &Env) -> u32 {
        e.storage()
            .instance()
            .get(&symbol_short!("calls"))
            .unwrap_or(0)
    }
}

#[contract]
struct MockPocket;

#[contractimpl]
impl MockPocket {
    pub fn __constructor(e: &Env, shortfall: i128) {
        e.storage()
            .instance()
            .set(&symbol_short!("short"), &shortfall);
    }

    /// Burns all but the shortfall from the loan's pocket; the older pockets
    /// report covering what `set_cover` set (0 by default), unchecked.
    pub fn burn(e: &Env, _loan_id: u32, amount: i128) -> (i128, i128) {
        let cover = e
            .storage()
            .instance()
            .get(&symbol_short!("cover"))
            .unwrap_or(0);
        (covered(e, amount), cover)
    }

    pub fn set_cover(e: &Env, amount: i128) {
        e.storage().instance().set(&symbol_short!("cover"), &amount);
    }

    /// True unless `set_no_holders` was called.
    pub fn has_holders(e: &Env, _loan_id: u32) -> bool {
        !e.storage().instance().has(&symbol_short!("noh"))
    }

    pub fn set_no_holders(e: &Env) {
        e.storage().instance().set(&symbol_short!("noh"), &true);
    }
}

fn deploy_mock_staked_plusd(e: &Env, shortfall: i128) -> Address {
    e.register(MockStakedPlusd, (shortfall,))
}

fn deploy_mock_pocket(e: &Env, shortfall: i128) -> Address {
    e.register(MockPocket, (shortfall,))
}

struct Setup<'a> {
    env: Env,
    servicer: Address,
    minter: Address,
    capital_wallet: Address,
    access_manager: AccessManagerClient<'a>,
    registry: LoanRegistryClient<'a>,
}

fn register<'a>(
    e: &Env,
    owner: &Address,
    staked_plusd: &Address,
    pocket: &Address,
) -> LoanRegistryClient<'a> {
    let addr = e.register(
        LoanRegistry,
        (
            owner.clone(),
            String::from_str(e, NAME),
            String::from_str(e, SYMBOL),
            staked_plusd.clone(),
            pocket.clone(),
        ),
    );
    LoanRegistryClient::new(e, &addr)
}

fn setup<'a>() -> Setup<'a> {
    setup_with(0, 0)
}

fn setup_with<'a>(vault_shortfall: i128, pocket_shortfall: i128) -> Setup<'a> {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let servicer = Address::generate(&env);
    let minter = Address::generate(&env);
    let capital_wallet = Address::generate(&env);

    let access_manager_addr = env.register(AccessManager, (admin.clone(),));
    let access_manager = AccessManagerClient::new(&env, &access_manager_addr);
    let mock_staked_plusd = deploy_mock_staked_plusd(&env, vault_shortfall);
    let mock_pocket = deploy_mock_pocket(&env, pocket_shortfall);
    let registry = register(&env, &access_manager_addr, &mock_staked_plusd, &mock_pocket);

    access_manager.set_target_function_role(
        &registry.address,
        &vec![
            &env,
            Symbol::new(&env, "draw_loan"),
            Symbol::new(&env, "update_mutable"),
            Symbol::new(&env, "rollover"),
            Symbol::new(&env, "amend_economics"),
            Symbol::new(&env, "set_default"),
            Symbol::new(&env, "write_down"),
            Symbol::new(&env, "adjust_interest"),
            Symbol::new(&env, "cure"),
            Symbol::new(&env, "close_loan"),
            Symbol::new(&env, "close_defaulted"),
            Symbol::new(&env, "pause"),
            Symbol::new(&env, "unpause"),
        ],
        &SERVICER_ROLE,
        &admin,
    );
    access_manager.grant_role(&SERVICER_ROLE, &servicer, &0, &admin);

    let e = &env;
    access_manager.execute(
        &registry.address,
        &Symbol::new(e, "set_minter"),
        &vec![e, minter.clone().into_val(e)],
        &admin,
    );
    access_manager.execute(
        &registry.address,
        &Symbol::new(e, "set_capital_wallet"),
        &vec![e, capital_wallet.clone().into_val(e)],
        &admin,
    );
    access_manager.execute(
        &registry.address,
        &Symbol::new(e, "set_max_fee_bps"),
        &vec![e, DEFAULT_MAX_FEE_BPS.into_val(e)],
        &admin,
    );
    access_manager.execute(
        &registry.address,
        &Symbol::new(e, "set_max_residual"),
        &vec![e, DEFAULT_MAX_RESIDUAL.into_val(e)],
        &admin,
    );

    Setup {
        env,
        servicer,
        minter,
        capital_wallet,
        access_manager,
        registry,
    }
}

fn exec_via_access_manager(s: &Setup, caller: &Address, func: &str, args: Vec<Val>) -> Val {
    s.access_manager.execute(
        &s.registry.address,
        &Symbol::new(&s.env, func),
        &args,
        caller,
    )
}

fn default_borrower_ref(e: &Env) -> BytesN<32> {
    BytesN::from_array(e, &[7u8; 32])
}

fn default_economics(e: &Env) -> ImmutableLoanData {
    ImmutableLoanData {
        borrower_ref: default_borrower_ref(e),
        original_facility_size: DEFAULT_FACILITY,
        original_senior_tranche: DEFAULT_SENIOR_TRANCHE,
        original_equity_tranche: DEFAULT_EQUITY_TRANCHE,
        original_offtaker_price: DEFAULT_FACILITY,
        senior_interest_rate: DEFAULT_RATE,
        origination_date: 0,
        original_maturity_date: YEAR as u64,
    }
}

fn draw_default_loan(s: &Setup) -> u32 {
    let e = &s.env;
    let ret = exec_via_access_manager(
        s,
        &s.servicer,
        "draw_loan",
        vec![
            e,
            String::from_str(e, DEFAULT_METADATA_URI).into_val(e),
            default_economics(e).into_val(e),
        ],
    );
    u32::try_from_val(e, &ret).unwrap()
}

fn disburse_full(s: &Setup, loan_id: u32) {
    s.registry.disburse(&loan_id, &DEFAULT_SENIOR_TRANCHE);
}

fn default_repayment() -> RepaymentData {
    RepaymentData {
        offtaker_received: 0,
        senior_principal_repaid: 0,
        senior_interest: 0,
        equity_distributed: 0,
        mgmt_fee: 0,
        perf_fee: 0,
        oet_alloc: 0,
    }
}

fn principal_repayment(amount: u128) -> RepaymentData {
    let mut repayment = default_repayment();
    repayment.senior_principal_repaid = amount;
    repayment.offtaker_received = amount;
    repayment
}

fn interest_repayment(amount: u128) -> RepaymentData {
    let mut repayment = default_repayment();
    repayment.senior_interest = amount;
    repayment.offtaker_received = amount;
    repayment
}

// ################## DRAW / METADATA ##################

#[test]
fn admin_config_views_reflect_setup() {
    let s = setup();
    assert_eq!(s.registry.minter(), s.minter.clone());
    assert_eq!(s.registry.capital_wallet(), s.capital_wallet.clone());
    assert_eq!(s.registry.max_fee_bps(), DEFAULT_MAX_FEE_BPS);
    assert_eq!(s.registry.max_residual(), DEFAULT_MAX_RESIDUAL);
}

#[test]
fn init_sets_metadata_and_manager_ownership() {
    let s = setup();
    assert_eq!(s.registry.name(), String::from_str(&s.env, NAME));
    assert_eq!(s.registry.symbol(), String::from_str(&s.env, SYMBOL));
    assert_eq!(
        s.registry.get_owner(),
        Some(s.access_manager.address.clone())
    );
    assert_eq!(s.registry.next_loan_id(), 0);
}

#[test]
fn draw_loan_mints_to_capital_wallet_as_approved() {
    let s = setup();
    let loan_id = draw_default_loan(&s);

    assert_eq!(loan_id, 0);
    assert_eq!(s.registry.next_loan_id(), 1);
    assert_eq!(s.registry.owner_of(&loan_id), s.capital_wallet);
    assert_eq!(
        s.registry.token_uri(&loan_id),
        String::from_str(&s.env, DEFAULT_METADATA_URI)
    );

    let immutable = s.registry.immutable_loan_data(&loan_id);
    assert_eq!(immutable.original_senior_tranche, DEFAULT_SENIOR_TRANCHE);
    assert_eq!(immutable.borrower_ref, default_borrower_ref(&s.env));

    let mutable = s.registry.mutable_loan_data(&loan_id);
    assert_eq!(mutable.status, LoanStatus::Approved);
    assert_eq!(mutable.next_economics_epochs_id, 0);
    assert_eq!(mutable.disbursed, 0);

    assert_eq!(s.registry.outstanding(&loan_id), 0);
    assert_eq!(s.registry.accrued_interest(&loan_id), 0);
}

#[test]
fn draw_loan_rejects_mismatched_tranches() {
    let s = setup();
    let e = &s.env;
    let mut bad = default_economics(e);
    bad.original_equity_tranche += 1;
    let result = s.access_manager.try_execute(
        &s.registry.address,
        &Symbol::new(e, "draw_loan"),
        &vec![
            e,
            String::from_str(e, DEFAULT_METADATA_URI).into_val(e),
            bad.into_val(e),
        ],
        &s.servicer,
    );
    assert!(result.is_err());
}

#[test]
fn draw_loan_rejects_invalid_maturity_date() {
    let s = setup();
    let e = &s.env;
    let mut bad = default_economics(e);
    bad.original_maturity_date = bad.origination_date;
    let result = s.access_manager.try_execute(
        &s.registry.address,
        &Symbol::new(e, "draw_loan"),
        &vec![
            e,
            String::from_str(e, DEFAULT_METADATA_URI).into_val(e),
            bad.into_val(e),
        ],
        &s.servicer,
    );
    assert!(result.is_err());
}

#[test]
fn draw_loan_rejects_offtaker_below_facility() {
    let s = setup();
    let e = &s.env;
    let mut bad = default_economics(e);
    bad.original_offtaker_price = bad.original_facility_size - 1;
    let result = s.access_manager.try_execute(
        &s.registry.address,
        &Symbol::new(e, "draw_loan"),
        &vec![
            e,
            String::from_str(e, DEFAULT_METADATA_URI).into_val(e),
            bad.into_val(e),
        ],
        &s.servicer,
    );
    assert!(result.is_err());
}

#[test]
fn caller_without_role_cannot_draw() {
    let s = setup();
    let stranger = Address::generate(&s.env);
    let e = &s.env;
    assert_eq!(
        s.access_manager
            .try_execute(
                &s.registry.address,
                &Symbol::new(e, "draw_loan"),
                &vec![
                    e,
                    String::from_str(e, DEFAULT_METADATA_URI).into_val(e),
                    default_economics(e).into_val(e),
                ],
                &stranger,
            )
            .err(),
        Some(Ok(AccessManagerError::Unauthorized.into()))
    );
}

#[test]
fn transfer_is_blocked() {
    let s = setup();
    let other = Address::generate(&s.env);
    let loan_id = draw_default_loan(&s);
    assert_eq!(
        s.registry.try_transfer(&s.capital_wallet, &other, &loan_id),
        Err(Ok(LoanRegistryError::NonTransferable.into()))
    );
}

#[test]
fn approve_is_blocked() {
    let s = setup();
    let spender = Address::generate(&s.env);
    let loan_id = draw_default_loan(&s);
    assert_eq!(
        s.registry
            .try_approve(&s.capital_wallet, &spender, &loan_id, &1000),
        Err(Ok(LoanRegistryError::NonTransferable.into()))
    );
}

#[test]
fn paused_registry_rejects_draw() {
    let s = setup();
    let e = &s.env;
    exec_via_access_manager(&s, &s.servicer, "pause", vec![e, s.servicer.into_val(e)]);
    assert!(s.registry.paused());

    let result = s.access_manager.try_execute(
        &s.registry.address,
        &Symbol::new(e, "draw_loan"),
        &vec![
            e,
            String::from_str(e, DEFAULT_METADATA_URI).into_val(e),
            default_economics(e).into_val(e),
        ],
        &s.servicer,
    );
    assert_eq!(result.err(), Some(Ok(PausableError::EnforcedPause.into())));
}

// ################## update_mutable ##################

#[test]
fn update_mutable_toggles_performing_and_watchlist() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let e = &s.env;

    exec_via_access_manager(
        &s,
        &s.servicer,
        "update_mutable",
        vec![
            e,
            loan_id.into_val(e),
            LoanStatus::WatchList.into_val(e),
            String::from_str(e, "new metadata uri").into_val(e),
        ],
    );
    let mutable = s.registry.mutable_loan_data(&loan_id);
    assert_eq!(mutable.status, LoanStatus::WatchList);
    assert_eq!(
        s.registry.token_uri(&loan_id),
        String::from_str(e, "new metadata uri")
    );

    exec_via_access_manager(
        &s,
        &s.servicer,
        "update_mutable",
        vec![
            e,
            loan_id.into_val(e),
            LoanStatus::Performing.into_val(e),
            String::from_str(e, "back to performing").into_val(e),
        ],
    );
    assert_eq!(
        s.registry.mutable_loan_data(&loan_id).status,
        LoanStatus::Performing
    );
}

#[test]
fn update_mutable_cannot_change_status_while_approved() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    assert_eq!(
        s.registry.try_update_mutable(
            &loan_id,
            &LoanStatus::Performing,
            &String::from_str(&s.env, "x"),
        ),
        Err(Ok(LoanRegistryError::WrongCurrentStatus.into()))
    );
    // A no-op status update (metadata only) is allowed.
    s.registry.update_mutable(
        &loan_id,
        &LoanStatus::Approved,
        &String::from_str(&s.env, "x"),
    );
}

#[test]
fn update_mutable_cannot_undefault() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    exec_via_access_manager(
        &s,
        &s.servicer,
        "set_default",
        vec![&s.env, loan_id.into_val(&s.env)],
    );
    assert_eq!(
        s.registry.try_update_mutable(
            &loan_id,
            &LoanStatus::WatchList,
            &String::from_str(&s.env, "x"),
        ),
        Err(Ok(LoanRegistryError::WrongCurrentStatus.into()))
    );
}

// ################## disburse / undisburse ##################

#[test]
fn first_disburse_opens_epoch_and_activates() {
    let s = setup();
    let loan_id = draw_default_loan(&s);

    let half = DEFAULT_SENIOR_TRANCHE / 2;
    s.registry.disburse(&loan_id, &half);

    let mutable = s.registry.mutable_loan_data(&loan_id);
    assert_eq!(mutable.status, LoanStatus::Performing);
    assert_eq!(mutable.next_economics_epochs_id, 1);
    assert_eq!(mutable.disbursed, half);
    assert_eq!(s.registry.outstanding(&loan_id), half);
    assert_eq!(s.registry.outstanding_total(), half);
}

#[test]
fn disburse_rejects_non_minter() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    s.env.mock_auths(&[]);
    assert!(s.registry.try_disburse(&loan_id, &1000).is_err());
}

#[test]
fn disburse_rejects_exceeding_tranche() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    assert_eq!(
        s.registry
            .try_disburse(&loan_id, &(DEFAULT_SENIOR_TRANCHE + 1)),
        Err(Ok(LoanRegistryError::DisbursementExceedsTranche.into()))
    );
}

#[test]
fn second_disburse_capitalizes_prior_interest() {
    let s = setup();
    let loan_id = draw_default_loan(&s);

    let half = DEFAULT_SENIOR_TRANCHE / 2;
    s.registry.disburse(&loan_id, &half);

    s.env.ledger().set_timestamp(YEAR as u64);
    // Half the tranche outstanding for a full year at 10%: 5% of 1e9 = 50M.
    assert_eq!(s.registry.accrued_interest(&loan_id), 50_000_000);

    s.registry.disburse(&loan_id, &half);
    let mutable = s.registry.mutable_loan_data(&loan_id);
    assert_eq!(mutable.next_economics_epochs_id, 2);
    assert_eq!(mutable.disbursed, DEFAULT_SENIOR_TRANCHE);
    // Capitalizing is interest-neutral: still 50M right after the second draw.
    assert_eq!(s.registry.accrued_interest(&loan_id), 50_000_000);
    assert_eq!(s.registry.outstanding_total(), DEFAULT_SENIOR_TRANCHE);
}

#[test]
fn undisburse_reverses_a_disbursement() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    let half = DEFAULT_SENIOR_TRANCHE / 2;
    s.registry.disburse(&loan_id, &half);

    s.registry.undisburse(&loan_id, &half);
    assert_eq!(s.registry.mutable_loan_data(&loan_id).disbursed, 0);
    assert_eq!(s.registry.outstanding(&loan_id), 0);
    assert_eq!(s.registry.outstanding_total(), 0);
    // Status stays Performing: undisburse never reverts it.
    assert_eq!(
        s.registry.mutable_loan_data(&loan_id).status,
        LoanStatus::Performing
    );
}

#[test]
fn undisburse_rejects_exceeding_outstanding() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    s.registry.disburse(&loan_id, &300_000_000);
    assert_eq!(
        s.registry.try_undisburse(&loan_id, &300_000_001),
        Err(Ok(LoanRegistryError::AmountExceedsOutstanding.into()))
    );
}

#[test]
fn undisburse_rejects_carved_out_loans() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let e = &s.env;
    exec_via_access_manager(&s, &s.servicer, "set_default", vec![e, loan_id.into_val(e)]);

    // The pocket holds PLUSD for the full outstanding: shrinking it would
    // leave that PLUSD with nothing to release or burn it against.
    assert_eq!(
        s.registry.try_undisburse(&loan_id, &1),
        Err(Ok(LoanRegistryError::CarvedOut.into()))
    );
}

#[test]
fn undisburse_rejects_while_approved() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    assert_eq!(
        s.registry.try_undisburse(&loan_id, &1),
        Err(Ok(LoanRegistryError::WrongCurrentStatus.into()))
    );
}

// ################## record_payment / unrecord_payment ##################

#[test]
fn record_payment_accrues_and_records() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);

    s.env.ledger().set_timestamp(YEAR as u64);
    let expected_interest = u128::from(DEFAULT_RATE) * DEFAULT_SENIOR_TRANCHE / ONE;
    assert_eq!(s.registry.accrued_interest(&loan_id), expected_interest);
    assert_eq!(expected_interest, 100_000_000);

    let repayment = RepaymentData {
        offtaker_received: 72_500_000,
        senior_principal_repaid: 10_000_000,
        senior_interest: 50_000_000,
        equity_distributed: 0,
        mgmt_fee: 10_000_000,
        perf_fee: 2_500_000,
        oet_alloc: 0,
    };
    let (repayment_id, to_pocket) = s.registry.record_payment(&loan_id, &repayment);
    assert_eq!(repayment_id, 0);
    assert!(!to_pocket);

    let cumulative = s.registry.cumulative_repayment_data(&loan_id);
    assert_eq!(cumulative.senior_interest, 50_000_000);
    assert_eq!(cumulative.senior_principal_repaid, 10_000_000);
    assert_eq!(
        s.registry.repayment_data(&loan_id, &repayment_id),
        repayment
    );
    assert_eq!(
        s.registry
            .mutable_loan_data(&loan_id)
            .next_economics_epochs_id,
        2
    );
    assert_eq!(
        s.registry.outstanding(&loan_id),
        DEFAULT_SENIOR_TRANCHE - 10_000_000
    );
    // accrued_interest also nets out recorded mgmt_fee/perf_fee, not just
    // senior_interest: 100M - (50M + 10M + 2.5M) = 37.5M.
    assert_eq!(s.registry.accrued_interest(&loan_id), 37_500_000);
}

#[test]
fn record_payment_rejects_wrong_sum() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let mut bad = default_repayment();
    bad.offtaker_received = 100;
    bad.senior_principal_repaid = 200;
    assert_eq!(
        s.registry.try_record_payment(&loan_id, &bad),
        Err(Ok(LoanRegistryError::WrongRepaymentData.into()))
    );
}

#[test]
fn record_payment_rejects_interest_exceeding_accrued() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    s.env.ledger().set_timestamp(YEAR as u64);

    let bad = interest_repayment(100_000_001);
    assert_eq!(
        s.registry.try_record_payment(&loan_id, &bad),
        Err(Ok(LoanRegistryError::InterestExceedsMax.into()))
    );
}

#[test]
fn record_payment_rejects_fees_over_cap() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    s.env.ledger().set_timestamp(YEAR as u64);

    // senior_interest 50M + mgmt_fee 10M + perf_fee 2.5M => fee base 62.5M,
    // cap at 20% = 12.5M exactly. oet_alloc pushes 1 over.
    let mut bad = RepaymentData {
        offtaker_received: 62_500_001,
        senior_principal_repaid: 0,
        senior_interest: 50_000_000,
        equity_distributed: 0,
        mgmt_fee: 10_000_000,
        perf_fee: 2_500_000,
        oet_alloc: 1,
    };
    assert_eq!(
        s.registry.try_record_payment(&loan_id, &bad),
        Err(Ok(LoanRegistryError::FeesExceedCap.into()))
    );

    // Exactly at the cap succeeds.
    bad.oet_alloc = 0;
    bad.offtaker_received = 62_500_000;
    s.registry.record_payment(&loan_id, &bad);
}

#[test]
fn record_payment_rejects_repaid_exceeding_disbursed() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    // Only half drawn.
    s.registry.disburse(&loan_id, &(DEFAULT_SENIOR_TRANCHE / 2));

    let bad = principal_repayment(DEFAULT_SENIOR_TRANCHE / 2 + 1);
    assert_eq!(
        s.registry.try_record_payment(&loan_id, &bad),
        Err(Ok(LoanRegistryError::RepaidExceedsDisbursed.into()))
    );
}

#[test]
fn record_payment_rejects_offtaker_ceiling_breach() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    s.env.ledger().set_timestamp(YEAR as u64);

    // Max principal + max interest + a large equity distribution (untouched
    // by the fee cap) pushes cumulative offtaker receipts past the facility.
    let bad = RepaymentData {
        offtaker_received: 1_300_000_000,
        senior_principal_repaid: DEFAULT_SENIOR_TRANCHE,
        senior_interest: 100_000_000,
        equity_distributed: 200_000_000,
        mgmt_fee: 0,
        perf_fee: 0,
        oet_alloc: 0,
    };
    assert_eq!(
        s.registry.try_record_payment(&loan_id, &bad),
        Err(Ok(LoanRegistryError::OfftakerExceedsPrice.into()))
    );
}

#[test]
fn record_payment_on_default_allows_recovery_and_rejects_fees() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    exec_via_access_manager(
        &s,
        &s.servicer,
        "set_default",
        vec![&s.env, loan_id.into_val(&s.env)],
    );

    // Fees are not allowed once Default.
    let mut with_fee = default_repayment();
    with_fee.mgmt_fee = 1;
    with_fee.offtaker_received = 1;
    assert_eq!(
        s.registry.try_record_payment(&loan_id, &with_fee),
        Err(Ok(LoanRegistryError::NonZeroOnDefault.into()))
    );

    // A pure principal recovery is allowed.
    let recovery = principal_repayment(1_000_000);
    let (_, to_pocket) = s.registry.record_payment(&loan_id, &recovery);
    assert!(to_pocket);
    assert_eq!(
        s.registry.outstanding(&loan_id),
        DEFAULT_SENIOR_TRANCHE - 1_000_000
    );
}

#[test]
fn a_recovery_for_a_pocket_with_no_holders_does_not_go_to_it() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    exec_via_access_manager(
        &s,
        &s.servicer,
        "set_default",
        vec![&s.env, loan_id.into_val(&s.env)],
    );
    MockPocketClient::new(&s.env, &s.registry.pocket()).set_no_holders();

    let (_, to_pocket) = s
        .registry
        .record_payment(&loan_id, &principal_repayment(1_000_000));
    assert!(!to_pocket);
    assert!(s.registry.loan_money(&loan_id).carved_out);
}

#[test]
fn unrecord_payment_reverses_state() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);

    let repayment = principal_repayment(10_000_000);
    let (repayment_id, _) = s.registry.record_payment(&loan_id, &repayment);

    let outstanding_before_reversal = s.registry.outstanding(&loan_id);
    let reversed = s.registry.unrecord_payment(&loan_id, &repayment_id);
    assert_eq!(reversed, repayment);
    assert_eq!(
        s.registry.outstanding(&loan_id),
        outstanding_before_reversal + 10_000_000
    );
    assert_eq!(
        s.registry
            .cumulative_repayment_data(&loan_id)
            .senior_principal_repaid,
        0
    );
    assert!(s.registry.is_repayment_reversed(&loan_id, &repayment_id));
}

#[test]
fn unrecord_payment_rejects_double_reversal() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let (repayment_id, _) = s.registry.record_payment(&loan_id, &default_repayment());

    s.registry.unrecord_payment(&loan_id, &repayment_id);
    assert_eq!(
        s.registry.try_unrecord_payment(&loan_id, &repayment_id),
        Err(Ok(LoanRegistryError::RepaymentAlreadyReversed.into()))
    );
}

// ################## reversal restores interest ##################

/// Interest a reversal restores on `principal`, given the sum of
/// `rate * seconds` over the span: rounded up, once.
fn restored_interest(principal: u128, rate_seconds: u128) -> u128 {
    (principal * rate_seconds).div_ceil(YEAR * ONE)
}

fn rate_seconds(rate: u32, elapsed: u64) -> u128 {
    u128::from(rate) * u128::from(elapsed)
}

/// Every epoch (and the restoration) rounds its interest up, so splitting a
/// period into more epochs never accrues less, and at most one unit more per
/// extra epoch.
fn assert_within_rounding(actual: u128, expected: u128, extra_epochs: u128) {
    assert!(
        actual >= expected && actual - expected <= extra_epochs,
        "accrued {actual}, expected {expected} (tolerance +{extra_epochs})"
    );
}

/// Whether the registry's last invocation emitted `event`.
fn emitted(s: &Setup, event: impl Event) -> bool {
    let event = event.to_xdr(&s.env, &s.registry.address);
    s.env
        .events()
        .all()
        .filter_by_contract(&s.registry.address)
        .events()
        .contains(&event)
}

/// The event of a reversal that leaves the whole tranche outstanding again,
/// as every reversal checked here does.
fn reversed_in_full(
    loan_id: u32,
    repayment_id: u32,
    repayment: RepaymentData,
    interest_restored: Option<u128>,
) -> event::PaymentUnrecorded {
    event::PaymentUnrecorded {
        loan_id,
        repayment_id,
        repayment,
        outstanding: DEFAULT_SENIOR_TRANCHE,
        interest_restored,
    }
}

fn amend_rate(s: &Setup, loan_id: u32, rate: u32) {
    let e = &s.env;
    exec_via_access_manager(
        s,
        &s.servicer,
        "amend_economics",
        vec![
            e,
            loan_id.into_val(e),
            rate.into_val(e),
            (2 * YEAR as u64).into_val(e),
        ],
    );
}

/// Draws and fully disburses two identical loans at t = 0: the second is the
/// control, which never sees the reversed repayment.
fn loan_and_control(s: &Setup) -> (u32, u32) {
    let loan_id = draw_default_loan(s);
    let control = draw_default_loan(s);
    disburse_full(s, loan_id);
    disburse_full(s, control);
    (loan_id, control)
}

#[test]
fn unrecord_payment_restores_interest_since_the_repayment() {
    let s = setup();
    let (loan_id, control) = loan_and_control(&s);
    let half = DEFAULT_SENIOR_TRANCHE / 2;

    s.env.ledger().set_timestamp(10 * DAY);
    let (repayment_id, _) = s
        .registry
        .record_payment(&loan_id, &principal_repayment(half));

    s.env.ledger().set_timestamp(13 * DAY);
    let before = s.registry.accrued_interest(&loan_id);
    // The three days the reversed half was off the books are charged at once.
    let restored = restored_interest(half, rate_seconds(DEFAULT_RATE, 3 * DAY));
    s.registry.unrecord_payment(&loan_id, &repayment_id);
    assert!(emitted(
        &s,
        reversed_in_full(
            loan_id,
            repayment_id,
            principal_repayment(half),
            Some(restored)
        )
    ));
    assert_eq!(s.registry.accrued_interest(&loan_id) - before, restored);

    s.env.ledger().set_timestamp(30 * DAY);
    let money = s.registry.loan_money(&loan_id);
    assert_eq!(money.outstanding, s.registry.outstanding(&control));
    assert_eq!(
        money.accrued_interest,
        s.registry.accrued_interest(&loan_id)
    );
    assert_within_rounding(
        money.accrued_interest,
        s.registry.accrued_interest(&control),
        3,
    );
}

#[test]
fn unrecord_payment_restores_interest_at_each_epochs_rate() {
    let s = setup();
    let (loan_id, control) = loan_and_control(&s);
    let half = DEFAULT_SENIOR_TRANCHE / 2;
    let new_rate = ONE as u32 / 5; // 20%

    s.env.ledger().set_timestamp(10 * DAY);
    let (repayment_id, _) = s
        .registry
        .record_payment(&loan_id, &principal_repayment(half));

    s.env.ledger().set_timestamp(11 * DAY);
    amend_rate(&s, loan_id, new_rate);
    amend_rate(&s, control, new_rate);

    s.env.ledger().set_timestamp(13 * DAY);
    let before = s.registry.accrued_interest(&loan_id);
    s.registry.unrecord_payment(&loan_id, &repayment_id);
    // One rounding over both rates, not one per epoch.
    assert_eq!(
        s.registry.accrued_interest(&loan_id) - before,
        restored_interest(
            half,
            rate_seconds(DEFAULT_RATE, DAY) + rate_seconds(new_rate, 2 * DAY)
        )
    );

    s.env.ledger().set_timestamp(30 * DAY);
    assert_within_rounding(
        s.registry.accrued_interest(&loan_id),
        s.registry.accrued_interest(&control),
        4,
    );
}

/// The audit finding's example (Certora): interest invoiced monthly, a
/// principal repayment on day 10 of month 2 reversed three days later. The
/// borrower's month-2 interest, what the control loan accrued, must book.
#[test]
fn unrecord_payment_lets_the_borrowers_full_interest_book() {
    let s = setup();
    let (loan_id, control) = loan_and_control(&s);
    let month = YEAR as u64 / 12;

    s.env.ledger().set_timestamp(month);
    let month_1 = s.registry.accrued_interest(&control);
    s.registry
        .record_payment(&loan_id, &interest_repayment(month_1));
    s.registry
        .record_payment(&control, &interest_repayment(month_1));

    s.env.ledger().set_timestamp(month + 10 * DAY);
    let (repayment_id, _) = s
        .registry
        .record_payment(&loan_id, &principal_repayment(DEFAULT_SENIOR_TRANCHE / 2));
    s.env.ledger().set_timestamp(month + 13 * DAY);
    s.registry.unrecord_payment(&loan_id, &repayment_id);

    s.env.ledger().set_timestamp(2 * month);
    let month_2 = s.registry.accrued_interest(&control);
    s.registry
        .record_payment(&loan_id, &interest_repayment(month_2));
    s.registry
        .record_payment(&control, &interest_repayment(month_2));
    assert_eq!(
        s.registry.cumulative_repayment_data(&loan_id),
        s.registry.cumulative_repayment_data(&control)
    );
}

#[test]
fn unrecord_payment_in_the_same_ledger_restores_nothing() {
    let s = setup();
    let (loan_id, control) = loan_and_control(&s);

    s.env.ledger().set_timestamp(10 * DAY);
    let before = s.registry.accrued_interest(&loan_id);
    let (repayment_id, _) = s
        .registry
        .record_payment(&loan_id, &principal_repayment(DEFAULT_SENIOR_TRANCHE / 2));
    s.registry.unrecord_payment(&loan_id, &repayment_id);
    assert!(emitted(
        &s,
        reversed_in_full(
            loan_id,
            repayment_id,
            principal_repayment(DEFAULT_SENIOR_TRANCHE / 2),
            Some(0)
        )
    ));
    assert_eq!(s.registry.accrued_interest(&loan_id), before);

    s.env.ledger().set_timestamp(30 * DAY);
    assert_within_rounding(
        s.registry.accrued_interest(&loan_id),
        s.registry.accrued_interest(&control),
        1,
    );
}

#[test]
fn unrecord_payment_with_later_repayments_and_interest_matches_control() {
    let s = setup();
    let (loan_id, control) = loan_and_control(&s);
    let half = DEFAULT_SENIOR_TRANCHE / 2;

    // Reversed later: half the principal plus the interest accrued so far.
    s.env.ledger().set_timestamp(10 * DAY);
    let interest = s.registry.accrued_interest(&loan_id);
    let mut first = principal_repayment(half);
    first.senior_interest = interest;
    first.offtaker_received += interest;
    let (first_id, _) = s.registry.record_payment(&loan_id, &first);

    // Kept: the other half, on both loans. It pays the loan off for now, so
    // nothing accrues on it until the reversal.
    s.env.ledger().set_timestamp(20 * DAY);
    s.registry
        .record_payment(&loan_id, &principal_repayment(half));
    s.registry
        .record_payment(&control, &principal_repayment(half));
    assert_eq!(s.registry.outstanding(&loan_id), 0);

    s.env.ledger().set_timestamp(25 * DAY);
    s.registry.unrecord_payment(&loan_id, &first_id);
    assert_eq!(s.registry.outstanding(&loan_id), half);

    s.env.ledger().set_timestamp(30 * DAY);
    assert_within_rounding(
        s.registry.accrued_interest(&loan_id),
        s.registry.accrued_interest(&control),
        4,
    );
}

#[test]
fn unrecord_payment_without_stored_epoch_restores_nothing() {
    let s = setup();
    let (loan_id, _) = loan_and_control(&s);

    s.env.ledger().set_timestamp(10 * DAY);
    let (repayment_id, _) = s
        .registry
        .record_payment(&loan_id, &principal_repayment(DEFAULT_SENIOR_TRANCHE / 2));
    // Raw removal: as for a repayment recorded by an earlier contract version.
    s.env.as_contract(&s.registry.address, || {
        s.env
            .storage()
            .persistent()
            .remove(&store::DataKey::RepaymentEpoch(loan_id, repayment_id));
    });

    s.env.ledger().set_timestamp(13 * DAY);
    let before = s.registry.accrued_interest(&loan_id);
    s.registry.unrecord_payment(&loan_id, &repayment_id);
    assert!(emitted(
        &s,
        reversed_in_full(
            loan_id,
            repayment_id,
            principal_repayment(DEFAULT_SENIOR_TRANCHE / 2),
            None
        )
    ));
    assert_eq!(s.registry.accrued_interest(&loan_id), before);
    assert_eq!(s.registry.outstanding(&loan_id), DEFAULT_SENIOR_TRANCHE);
}

#[test]
fn interest_only_repayment_stores_no_epoch_and_reverses_with_nothing_to_restore() {
    let s = setup();
    let (loan_id, _) = loan_and_control(&s);

    s.env.ledger().set_timestamp(10 * DAY);
    let interest = s.registry.accrued_interest(&loan_id);
    let (repayment_id, _) = s
        .registry
        .record_payment(&loan_id, &interest_repayment(interest));
    let stored = s.env.as_contract(&s.registry.address, || {
        store::repayment_epoch(&s.env, loan_id, repayment_id)
    });
    assert_eq!(stored, None);

    s.env.ledger().set_timestamp(13 * DAY);
    s.registry.unrecord_payment(&loan_id, &repayment_id);
    assert!(emitted(
        &s,
        reversed_in_full(loan_id, repayment_id, interest_repayment(interest), Some(0))
    ));
    // The reversed interest is owed again.
    assert!(s.registry.accrued_interest(&loan_id) > interest);
}

/// Records `count` empty repayments an hour apart, after `start`: each opens
/// an epoch. Returns the last one's time.
fn open_epochs(s: &Setup, loan_id: u32, start: u64, count: u32) -> u64 {
    let mut now = start;
    for _ in 0..count {
        now += 3_600;
        s.env.ledger().set_timestamp(now);
        s.registry.record_payment(&loan_id, &default_repayment());
    }
    now
}

#[test]
fn unrecord_payment_restores_interest_up_to_the_epoch_cap() {
    let s = setup();
    let (at_cap, past_cap) = loan_and_control(&s);
    let half = DEFAULT_SENIOR_TRANCHE / 2;

    s.env.ledger().set_timestamp(10 * DAY);
    let (at_cap_id, _) = s
        .registry
        .record_payment(&at_cap, &principal_repayment(half));
    let (past_cap_id, _) = s
        .registry
        .record_payment(&past_cap, &principal_repayment(half));
    // The reversal opens one more epoch: MAX_RESTORE_EPOCHS in all, and one
    // past it.
    open_epochs(&s, at_cap, 10 * DAY, MAX_RESTORE_EPOCHS - 1);
    open_epochs(&s, past_cap, 10 * DAY, MAX_RESTORE_EPOCHS);

    s.env.ledger().set_timestamp(13 * DAY);
    let before = s.registry.accrued_interest(&at_cap);
    let restored = restored_interest(half, rate_seconds(DEFAULT_RATE, 3 * DAY));
    s.registry.unrecord_payment(&at_cap, &at_cap_id);
    assert!(emitted(
        &s,
        reversed_in_full(at_cap, at_cap_id, principal_repayment(half), Some(restored))
    ));
    assert_eq!(s.registry.accrued_interest(&at_cap) - before, restored);

    // Past the cap the reversal still goes through, restoring no interest.
    let before = s.registry.accrued_interest(&past_cap);
    s.registry.unrecord_payment(&past_cap, &past_cap_id);
    assert!(emitted(
        &s,
        reversed_in_full(past_cap, past_cap_id, principal_repayment(half), None)
    ));
    assert_eq!(s.registry.accrued_interest(&past_cap), before);
    assert_eq!(s.registry.outstanding(&past_cap), DEFAULT_SENIOR_TRANCHE);
}

// ################## default / write_down / cure ##################

#[test]
fn set_default_carves_out_outstanding() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let e = &s.env;

    exec_via_access_manager(&s, &s.servicer, "set_default", vec![e, loan_id.into_val(e)]);

    let money = s.registry.loan_money(&loan_id);
    assert_eq!(s.registry.status(&loan_id), LoanStatus::Default);
    assert!(money.carved_out);
    // Nothing leaves outstanding: the PLUSD moves, the claim stays.
    assert_eq!(money.outstanding, DEFAULT_SENIOR_TRANCHE);
    assert_eq!(s.registry.outstanding_total(), DEFAULT_SENIOR_TRANCHE);
    assert_eq!(s.registry.unabsorbed_total(), 0);
    assert_eq!(
        MockStakedPlusdClient::new(e, &s.registry.staked_plusd()).calls(),
        1
    );
}

#[test]
fn set_default_does_not_count_what_the_vault_could_not_move() {
    let s = setup_with(1_000_000, 0);
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let e = &s.env;

    exec_via_access_manager(&s, &s.servicer, "set_default", vec![e, loan_id.into_val(e)]);

    // Not a loss yet: it may be recovered. `write_down` counts it (once) if
    // it is not.
    assert_eq!(s.registry.unabsorbed_total(), 0);
}

#[test]
fn cure_keeps_pocket_and_redefault_does_not_carve_again() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    s.registry.disburse(&loan_id, &(DEFAULT_SENIOR_TRANCHE / 2));
    let e = &s.env;

    exec_via_access_manager(&s, &s.servicer, "set_default", vec![e, loan_id.into_val(e)]);
    exec_via_access_manager(&s, &s.servicer, "cure", vec![e, loan_id.into_val(e)]);
    assert_eq!(s.registry.status(&loan_id), LoanStatus::WatchList);
    assert!(s.registry.loan_money(&loan_id).carved_out);

    // No new money into a loan whose PLUSD sits in a pocket.
    assert_eq!(
        s.registry.try_disburse(&loan_id, &1),
        Err(Ok(LoanRegistryError::CarvedOut.into()))
    );

    // A cured loan can be defaulted again; its pocket is reused.
    exec_via_access_manager(&s, &s.servicer, "set_default", vec![e, loan_id.into_val(e)]);
    assert_eq!(s.registry.status(&loan_id), LoanStatus::Default);
    assert_eq!(
        MockStakedPlusdClient::new(e, &s.registry.staked_plusd()).calls(),
        1
    );
}

#[test]
fn redefault_carves_again_when_the_pocket_has_no_holders() {
    // The first default found no shares: the vault took the cured loan's
    // interest since, so a re-default takes its PLUSD too.
    let s = setup();
    let loan_id = draw_default_loan(&s);
    s.registry.disburse(&loan_id, &(DEFAULT_SENIOR_TRANCHE / 2));
    let e = &s.env;
    let vault = MockStakedPlusdClient::new(e, &s.registry.staked_plusd());

    exec_via_access_manager(&s, &s.servicer, "set_default", vec![e, loan_id.into_val(e)]);
    MockPocketClient::new(e, &s.registry.pocket()).set_no_holders();
    exec_via_access_manager(&s, &s.servicer, "cure", vec![e, loan_id.into_val(e)]);
    exec_via_access_manager(&s, &s.servicer, "set_default", vec![e, loan_id.into_val(e)]);

    assert_eq!(s.registry.status(&loan_id), LoanStatus::Default);
    assert!(s.registry.loan_money(&loan_id).carved_out);
    assert_eq!(vault.calls(), 2);
}

#[test]
fn write_down_reduces_outstanding_and_burns_from_pocket() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let e = &s.env;
    exec_via_access_manager(&s, &s.servicer, "set_default", vec![e, loan_id.into_val(e)]);

    exec_via_access_manager(
        &s,
        &s.servicer,
        "write_down",
        vec![e, loan_id.into_val(e), 3_000_000u128.into_val(e)],
    );

    assert_eq!(
        s.registry.mutable_loan_data(&loan_id).written_down,
        3_000_000
    );
    assert_eq!(
        s.registry.outstanding(&loan_id),
        DEFAULT_SENIOR_TRANCHE - 3_000_000
    );
    assert_eq!(
        s.registry.outstanding_total(),
        DEFAULT_SENIOR_TRANCHE - 3_000_000
    );
    assert_eq!(s.registry.unabsorbed_total(), 0); // mock pocket burns it all
}

#[test]
fn write_down_tracks_unabsorbed_total() {
    // The pocket holds 1M less than each write-down asks to burn.
    let s = setup_with(0, 1_000_000);
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let e = &s.env;

    exec_via_access_manager(&s, &s.servicer, "set_default", vec![e, loan_id.into_val(e)]);
    exec_via_access_manager(
        &s,
        &s.servicer,
        "write_down",
        vec![e, loan_id.into_val(e), 3_000_000u128.into_val(e)],
    );

    assert_eq!(s.registry.unabsorbed_total(), 1_000_000);
}

#[test]
fn write_down_reports_what_older_pockets_covered() {
    // The loan's pocket lacks 1M of the 3M; older pockets cover 600k of it.
    let s = setup_with(0, 1_000_000);
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let e = &s.env;
    MockPocketClient::new(e, &s.registry.pocket()).set_cover(&600_000);

    exec_via_access_manager(&s, &s.servicer, "set_default", vec![e, loan_id.into_val(e)]);
    exec_via_access_manager(
        &s,
        &s.servicer,
        "write_down",
        vec![e, loan_id.into_val(e), 3_000_000u128.into_val(e)],
    );

    assert!(emitted(
        &s,
        event::LoanWrittenDown {
            loan_id,
            amount: 3_000_000,
            outstanding: DEFAULT_SENIOR_TRANCHE - 3_000_000,
            burned: 2_000_000,
            covered: 600_000,
            unabsorbed: 400_000,
        }
    ));
    assert_eq!(s.registry.unabsorbed_total(), 400_000);
}

#[test]
fn write_down_rejects_a_pocket_covering_more_than_it_lacked() {
    // The pocket lacks 1M but reports 1M + 1 covered by older pockets.
    let s = setup_with(0, 1_000_000);
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let e = &s.env;
    MockPocketClient::new(e, &s.registry.pocket()).set_cover(&1_000_001);
    exec_via_access_manager(&s, &s.servicer, "set_default", vec![e, loan_id.into_val(e)]);

    let result = s.registry.try_write_down(&loan_id, &3_000_000u128);
    assert_eq!(
        result,
        Err(Ok(LoanRegistryError::CounterpartOverreported.into()))
    );
}

#[test]
fn write_down_rejects_exceeding_outstanding() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let e = &s.env;
    exec_via_access_manager(&s, &s.servicer, "set_default", vec![e, loan_id.into_val(e)]);

    let result = s.access_manager.try_execute(
        &s.registry.address,
        &Symbol::new(e, "write_down"),
        &vec![
            e,
            loan_id.into_val(e),
            (DEFAULT_SENIOR_TRANCHE + 1).into_val(e),
        ],
        &s.servicer,
    );
    assert!(result.is_err());
}

#[test]
fn adjust_interest_applies_signed_delta() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    s.env.ledger().set_timestamp(YEAR as u64);
    let base = s.registry.accrued_interest(&loan_id);
    let e = &s.env;

    exec_via_access_manager(
        &s,
        &s.servicer,
        "adjust_interest",
        vec![
            e,
            loan_id.into_val(e),
            (-1_000_000i128).into_val(e),
            BytesN::<32>::from_array(e, &[1u8; 32]).into_val(e),
        ],
    );
    assert_eq!(s.registry.accrued_interest(&loan_id), base - 1_000_000);
}

// ################## close_loan / close_defaulted ##################

#[test]
fn close_loan_cancelled_requires_zero_net_disbursed() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    let e = &s.env;

    // Never disbursed: Cancelled succeeds directly.
    exec_via_access_manager(
        &s,
        &s.servicer,
        "close_loan",
        vec![e, loan_id.into_val(e), ClosureReason::Cancelled.into_val(e)],
    );
    assert_eq!(
        s.registry.mutable_loan_data(&loan_id).status,
        LoanStatus::Closed
    );

    // A loan with a net outstanding draw can't be Cancelled.
    let other_id = draw_default_loan(&s);
    s.registry.disburse(&other_id, &1_000);
    let result = s.access_manager.try_execute(
        &s.registry.address,
        &Symbol::new(e, "close_loan"),
        &vec![
            e,
            other_id.into_val(e),
            ClosureReason::Cancelled.into_val(e),
        ],
        &s.servicer,
    );
    assert!(result.is_err());

    // Fully undisbursed back to zero: Cancelled now succeeds.
    s.registry.undisburse(&other_id, &1_000);
    exec_via_access_manager(
        &s,
        &s.servicer,
        "close_loan",
        vec![
            e,
            other_id.into_val(e),
            ClosureReason::Cancelled.into_val(e),
        ],
    );
    assert_eq!(
        s.registry.mutable_loan_data(&other_id).status,
        LoanStatus::Closed
    );
}

#[test]
fn close_loan_waives_residual_within_max() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let e = &s.env;

    s.env.ledger().set_timestamp(1);
    // 1 second of accrual at 10% APY on 1e9 is well under DEFAULT_MAX_RESIDUAL.
    let repay = principal_repayment(DEFAULT_SENIOR_TRANCHE);
    s.registry.record_payment(&loan_id, &repay);
    assert_eq!(s.registry.outstanding(&loan_id), 0);

    exec_via_access_manager(
        &s,
        &s.servicer,
        "close_loan",
        vec![
            e,
            loan_id.into_val(e),
            ClosureReason::EarlyRepayment.into_val(e),
        ],
    );
    assert_eq!(
        s.registry.mutable_loan_data(&loan_id).status,
        LoanStatus::Closed
    );
}

#[test]
fn close_loan_rejects_residual_above_max() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let e = &s.env;

    s.env.ledger().set_timestamp(YEAR as u64);
    let repay = principal_repayment(DEFAULT_SENIOR_TRANCHE);
    s.registry.record_payment(&loan_id, &repay);
    // Full year of interest (100M) never got paid off: way above max_residual.
    assert!(s.registry.accrued_interest(&loan_id) > DEFAULT_MAX_RESIDUAL);

    let result = s.access_manager.try_execute(
        &s.registry.address,
        &Symbol::new(e, "close_loan"),
        &vec![
            e,
            loan_id.into_val(e),
            ClosureReason::ScheduledMaturity.into_val(e),
        ],
        &s.servicer,
    );
    assert!(result.is_err());
}

#[test]
fn close_defaulted_requires_zero_outstanding() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let e = &s.env;
    exec_via_access_manager(&s, &s.servicer, "set_default", vec![e, loan_id.into_val(e)]);

    let result = s.access_manager.try_execute(
        &s.registry.address,
        &Symbol::new(e, "close_defaulted"),
        &vec![e, loan_id.into_val(e), ClosureReason::Default.into_val(e)],
        &s.servicer,
    );
    assert!(result.is_err());

    exec_via_access_manager(
        &s,
        &s.servicer,
        "write_down",
        vec![e, loan_id.into_val(e), DEFAULT_SENIOR_TRANCHE.into_val(e)],
    );
    assert_eq!(s.registry.outstanding(&loan_id), 0);

    exec_via_access_manager(
        &s,
        &s.servicer,
        "close_defaulted",
        vec![e, loan_id.into_val(e), ClosureReason::Default.into_val(e)],
    );
    assert_eq!(
        s.registry.mutable_loan_data(&loan_id).status,
        LoanStatus::Closed
    );
}

// ################## rollover / amend_economics ##################

#[test]
fn rollover_before_maturity_is_rejected() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let e = &s.env;
    let result = s.access_manager.try_execute(
        &s.registry.address,
        &Symbol::new(e, "rollover"),
        &vec![
            e,
            loan_id.into_val(e),
            DEFAULT_RATE.into_val(e),
            (2 * YEAR as u64).into_val(e),
        ],
        &s.servicer,
    );
    assert!(result.is_err());
}

#[test]
fn rollover_after_maturity_never_changes_status() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let e = &s.env;

    exec_via_access_manager(
        &s,
        &s.servicer,
        "update_mutable",
        vec![
            e,
            loan_id.into_val(e),
            LoanStatus::WatchList.into_val(e),
            String::from_str(e, "watch").into_val(e),
        ],
    );

    s.env.ledger().set_timestamp(YEAR as u64 + 1);
    let new_maturity = 2 * YEAR as u64;
    exec_via_access_manager(
        &s,
        &s.servicer,
        "rollover",
        vec![
            e,
            loan_id.into_val(e),
            120_000u32.into_val(e),
            new_maturity.into_val(e),
        ],
    );

    let mutable = s.registry.mutable_loan_data(&loan_id);
    // Still WatchList: rollover no longer resets status to Performing.
    assert_eq!(mutable.status, LoanStatus::WatchList);
    assert_eq!(mutable.current_maturity_timestamp, new_maturity);
    assert_eq!(mutable.next_economics_epochs_id, 2);
}

#[test]
fn amend_economics_works_before_first_disburse() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    let e = &s.env;

    let new_rate = ONE as u32 / 5; // 20%
    exec_via_access_manager(
        &s,
        &s.servicer,
        "amend_economics",
        vec![
            e,
            loan_id.into_val(e),
            new_rate.into_val(e),
            (2 * YEAR as u64).into_val(e),
        ],
    );
    // No epoch yet: amending while Approved doesn't open one.
    assert_eq!(
        s.registry
            .mutable_loan_data(&loan_id)
            .next_economics_epochs_id,
        0
    );
    assert_eq!(
        s.registry.mutable_loan_data(&loan_id).status,
        LoanStatus::Approved
    );

    // The amended rate applies once epoch 0 finally opens.
    disburse_full(&s, loan_id);
    s.env.ledger().set_timestamp(YEAR as u64);
    assert_eq!(
        s.registry.accrued_interest(&loan_id),
        u128::from(new_rate) * DEFAULT_SENIOR_TRANCHE / ONE
    );
}

#[test]
fn amend_economics_allowed_on_default() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let e = &s.env;
    exec_via_access_manager(&s, &s.servicer, "set_default", vec![e, loan_id.into_val(e)]);

    exec_via_access_manager(
        &s,
        &s.servicer,
        "amend_economics",
        vec![
            e,
            loan_id.into_val(e),
            DEFAULT_RATE.into_val(e),
            (2 * YEAR as u64).into_val(e),
        ],
    );
    // Status untouched.
    assert_eq!(
        s.registry.mutable_loan_data(&loan_id).status,
        LoanStatus::Default
    );
}
