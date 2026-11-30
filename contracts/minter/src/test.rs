#![cfg(test)]
extern crate std;

use access_manager::{AccessManager, AccessManagerClient};
use loan_registry::{ImmutableLoanData, LoanRegistry, LoanRegistryClient};
use soroban_sdk::{
    contract, contractimpl, symbol_short,
    testutils::{Address as _, Events as _, IssuerFlags, Ledger as _},
    token::{StellarAssetClient, TokenClient},
    vec, Address, BytesN, Env, Event, IntoVal, String, Symbol, TryFromVal, Val, Vec,
};
use stellar_contract_utils::pausable::PausableError;

use super::*;

const YEAR: u64 = 31_557_600;
const DAY: u64 = 86_400;
const TX_LIMIT: i128 = 1_000_000_000_000;
const WINDOW_LIMIT: i128 = 10_000_000_000_000;
const SENIOR_TRANCHE: u128 = 1_000_000_000;

const EXECUTOR: Symbol = symbol_short!("executor");
const OPS: Symbol = symbol_short!("ops");
const MINT_CALLER: Symbol = symbol_short!("mintcall");

// ################## MOCKS ##################
// The factory's `sync_debt` doesn't exist as a contract yet; `MockFactory`
// follows the interface assumed in `external.rs`. `MockVault` and `MockPocket`
// stand in for sPLUSD and the Pocket with the same signatures.

#[contract]
struct MockVault;

#[contractimpl]
impl MockVault {
    pub fn __constructor(e: &Env, plusd: Address) {
        e.storage().instance().set(&symbol_short!("plusd"), &plusd);
    }
    pub fn set_minter(e: &Env, minter: Address) {
        e.storage()
            .instance()
            .set(&symbol_short!("minter"), &minter);
    }
    pub fn query_asset(e: &Env) -> Address {
        e.storage().instance().get(&symbol_short!("plusd")).unwrap()
    }
    pub fn deposit(
        e: &Env,
        assets: i128,
        receiver: Address,
        from: Address,
        operator: Address,
    ) -> i128 {
        operator.require_auth();
        let plusd = Self::query_asset(e);
        TokenClient::new(e, &plusd).transfer(&from, e.current_contract_address(), &assets);
        let shares = Self::shares(e, receiver.clone()) + assets;
        e.storage()
            .persistent()
            .set(&(symbol_short!("sh"), receiver), &shares);
        assets
    }
    pub fn shares(e: &Env, owner: Address) -> i128 {
        e.storage()
            .persistent()
            .get(&(symbol_short!("sh"), owner))
            .unwrap_or(0)
    }
    pub fn pull(e: &Env, _caller: Address, amount: i128) -> i128 {
        let plusd = Self::query_asset(e);
        let minter: Address = e
            .storage()
            .instance()
            .get(&symbol_short!("minter"))
            .unwrap();
        let token = TokenClient::new(e, &plusd);
        let pulled = amount.min(token.balance(&e.current_contract_address()));
        if pulled > 0 {
            token.transfer(&e.current_contract_address(), &minter, &pulled);
        }
        pulled
    }
    /// Called by the loan registry's `set_default`; reports everything moved.
    pub fn carve_out(_e: &Env, _caller: Address, _loan_id: u32, amount: i128) -> i128 {
        amount
    }
}

#[contract]
struct MockPocket;

#[contractimpl]
impl MockPocket {
    pub fn release(e: &Env, loan_id: u32, principal: i128, interest: i128) -> i128 {
        e.storage()
            .persistent()
            .set(&(symbol_short!("r"), loan_id), &(principal, interest));
        principal
    }
    pub fn unrelease(e: &Env, loan_id: u32, principal: i128, interest: i128) {
        e.storage()
            .persistent()
            .set(&(symbol_short!("u"), loan_id), &(principal, interest));
    }
    /// Covers up to what `set_coverable` left (0 by default).
    pub fn cover(e: &Env, amount: i128) -> i128 {
        let coverable: i128 = e
            .storage()
            .instance()
            .get(&symbol_short!("cov"))
            .unwrap_or(0);
        let covered = amount.min(coverable);
        e.storage()
            .instance()
            .set(&symbol_short!("cov"), &(coverable - covered));
        covered
    }
    pub fn set_coverable(e: &Env, amount: i128) {
        e.storage().instance().set(&symbol_short!("cov"), &amount);
    }
    /// True unless `set_no_holders` was called for the loan.
    pub fn has_holders(e: &Env, loan_id: u32) -> bool {
        !e.storage()
            .persistent()
            .has(&(symbol_short!("noh"), loan_id))
    }
    /// The loan's pocket opened with no shares outstanding.
    pub fn set_no_holders(e: &Env, loan_id: u32) {
        e.storage()
            .persistent()
            .set(&(symbol_short!("noh"), loan_id), &true);
    }
    pub fn released(e: &Env, loan_id: u32) -> Option<(i128, i128)> {
        e.storage().persistent().get(&(symbol_short!("r"), loan_id))
    }
    pub fn unreleased(e: &Env, loan_id: u32) -> Option<(i128, i128)> {
        e.storage().persistent().get(&(symbol_short!("u"), loan_id))
    }
}

#[contract]
struct MockFactory;

#[contractimpl]
impl MockFactory {
    pub fn set_fail(e: &Env, fail: bool) {
        e.storage().instance().set(&symbol_short!("fail"), &fail);
    }
    pub fn sync_debt(e: &Env, _loan_id: u32) {
        if e.storage()
            .instance()
            .get(&symbol_short!("fail"))
            .unwrap_or(false)
        {
            panic!("sync failed");
        }
        let calls: u32 = e
            .storage()
            .instance()
            .get(&symbol_short!("calls"))
            .unwrap_or(0);
        e.storage()
            .instance()
            .set(&symbol_short!("calls"), &(calls + 1));
    }
    pub fn calls(e: &Env) -> u32 {
        e.storage()
            .instance()
            .get(&symbol_short!("calls"))
            .unwrap_or(0)
    }
}

// ################## SETUP ##################

struct Setup<'a> {
    env: Env,
    admin: Address,
    executor: Address,
    ops: Address,
    mint_caller: Address,
    treasury: Address,
    am: AccessManagerClient<'a>,
    plusd_addr: Address,
    plusd: TokenClient<'a>,
    usdc_addr: Address,
    vault_addr: Address,
    vault: MockVaultClient<'a>,
    pocket: MockPocketClient<'a>,
    factory: MockFactoryClient<'a>,
    registry: LoanRegistryClient<'a>,
    minter: MinterClient<'a>,
}

fn setup<'a>() -> Setup<'a> {
    setup_inner(false)
}

fn setup_inner<'a>(real_vault: bool) -> Setup<'a> {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let executor = Address::generate(&env);
    let ops = Address::generate(&env);
    let mint_caller = Address::generate(&env);
    let treasury = Address::generate(&env);

    let plusd_sac = env.register_stellar_asset_contract_v2(Address::generate(&env));
    plusd_sac.issuer().set_flag(IssuerFlags::RequiredFlag);
    plusd_sac.issuer().set_flag(IssuerFlags::RevocableFlag);
    let plusd_addr = plusd_sac.address();
    let usdc_addr = env
        .register_stellar_asset_contract_v2(Address::generate(&env))
        .address();

    let am_addr = env.register(AccessManager, (admin.clone(),));
    let am = AccessManagerClient::new(&env, &am_addr);
    StellarAssetClient::new(&env, &plusd_addr).set_admin(&am_addr);
    am.set_target_function_role(
        &plusd_addr,
        &vec![
            &env,
            Symbol::new(&env, "mint"),
            Symbol::new(&env, "set_authorized"),
        ],
        &EXECUTOR,
        &admin,
    );
    am.grant_role(&EXECUTOR, &executor, &0, &admin);

    let vault_addr = if real_vault {
        env.register(
            staked_pipeline_usd::StakedPipelineUSD,
            (
                am_addr.clone(),
                String::from_str(&env, "Staked Pipeline USD"),
                String::from_str(&env, "sPLUSD"),
                plusd_addr.clone(),
                0u32,
            ),
        )
    } else {
        env.register(MockVault, (plusd_addr.clone(),))
    };
    let pocket_addr = env.register(MockPocket, ());
    let factory_addr = env.register(MockFactory, ());

    let registry_addr = env.register(
        LoanRegistry,
        (
            am_addr.clone(),
            String::from_str(&env, "Pipeline Loan Registry"),
            String::from_str(&env, "PLLR"),
            vault_addr.clone(),
            pocket_addr.clone(),
        ),
    );
    let minter_addr = env.register(
        Minter,
        (
            am_addr.clone(),
            vault_addr.clone(),
            registry_addr.clone(),
            treasury.clone(),
            factory_addr.clone(),
            pocket_addr.clone(),
            usdc_addr.clone(),
            RateLimitConfig {
                tx_limit: TX_LIMIT,
                window_limit: WINDOW_LIMIT,
                window: DAY,
                shift: 0,
            },
        ),
    );
    am.grant_role(&EXECUTOR, &minter_addr, &0, &admin);
    if real_vault {
        // Every vault entry and exit releases the vested yield through the
        // minter, so the vault needs it set before the first deposit.
        am.execute(
            &vault_addr,
            &Symbol::new(&env, "set_reporters"),
            &vec![
                &env,
                registry_addr.clone().into_val(&env),
                minter_addr.clone().into_val(&env),
                pocket_addr.clone().into_val(&env),
            ],
            &admin,
        );
    } else {
        MockVaultClient::new(&env, &vault_addr).set_minter(&minter_addr);
    }

    // The minter is the loan registry's `minter`.
    let capital_wallet = Address::generate(&env);
    for (function, arg) in [
        ("set_minter", minter_addr.clone().into_val(&env)),
        ("set_capital_wallet", capital_wallet.into_val(&env)),
        ("set_max_fee_bps", 2_000u32.into_val(&env)),
    ] {
        am.execute(
            &registry_addr,
            &Symbol::new(&env, function),
            &vec![&env, arg],
            &admin,
        );
    }

    am.set_target_function_role(
        &minter_addr,
        &vec![
            &env,
            Symbol::new(&env, "assign_wire_in"),
            Symbol::new(&env, "return_wire_in"),
            Symbol::new(&env, "disburse"),
            Symbol::new(&env, "reverse_disburse"),
            Symbol::new(&env, "reverse_repay"),
            Symbol::new(&env, "settle_wire_out"),
            Symbol::new(&env, "cancel_wire_out"),
            Symbol::new(&env, "open_ramp"),
            Symbol::new(&env, "close_ramp"),
            Symbol::new(&env, "record_expense"),
            Symbol::new(&env, "record_correction"),
            Symbol::new(&env, "correct_vault_mint"),
            Symbol::new(&env, "cancel_yield"),
            Symbol::new(&env, "pause"),
            Symbol::new(&env, "unpause"),
        ],
        &OPS,
        &admin,
    );
    am.grant_role(&OPS, &ops, &0, &admin);
    am.set_target_function_role(
        &minter_addr,
        &vec![
            &env,
            Symbol::new(&env, "record_wire_in"),
            Symbol::new(&env, "record_income"),
            Symbol::new(&env, "repay"),
        ],
        &MINT_CALLER,
        &admin,
    );
    am.grant_role(&MINT_CALLER, &mint_caller, &0, &admin);

    let s = Setup {
        plusd: TokenClient::new(&env, &plusd_addr),
        vault: MockVaultClient::new(&env, &vault_addr),
        pocket: MockPocketClient::new(&env, &pocket_addr),
        factory: MockFactoryClient::new(&env, &factory_addr),
        registry: LoanRegistryClient::new(&env, &registry_addr),
        minter: MinterClient::new(&env, &minter_addr),
        env: env.clone(),
        admin,
        executor,
        ops,
        mint_caller,
        treasury,
        am,
        plusd_addr,
        usdc_addr,
        vault_addr,
    };
    for who in [
        minter_addr,
        s.vault_addr.clone(),
        pocket_addr,
        s.treasury.clone(),
    ] {
        whitelist(&s, &who, true);
    }
    s
}

fn whitelist(s: &Setup, who: &Address, authorized: bool) {
    s.am.execute(
        &s.plusd_addr,
        &Symbol::new(&s.env, "set_authorized"),
        &vec![&s.env, who.into_val(&s.env), authorized.into_val(&s.env)],
        &s.executor,
    );
}

fn new_lp(s: &Setup) -> Address {
    let lp = Address::generate(&s.env);
    whitelist(s, &lp, true);
    lp
}

fn h(e: &Env, n: u8) -> BytesN<32> {
    BytesN::from_array(e, &[n; 32])
}

/// Runs an owner-gated method through the access-manager as the `ops` role.
fn ops(s: &Setup, func: &str, args: Vec<Val>) -> Val {
    s.am.execute(&s.minter.address, &Symbol::new(&s.env, func), &args, &s.ops)
}

fn ops_err(
    s: &Setup,
    func: &str,
    args: Vec<Val>,
) -> Option<Result<soroban_sdk::Error, soroban_sdk::InvokeError>> {
    s.am.try_execute(&s.minter.address, &Symbol::new(&s.env, func), &args, &s.ops)
        .err()
}

fn admin_exec(s: &Setup, func: &str, args: Vec<Val>) {
    s.am.execute(
        &s.minter.address,
        &Symbol::new(&s.env, func),
        &args,
        &s.admin,
    );
}

fn err(e: MinterError) -> Option<Result<soroban_sdk::Error, soroban_sdk::InvokeError>> {
    Some(Ok(e.into()))
}

/// Escrows `amount` of PLUSD (booking `amount` of bank cash). Returns the wire id.
fn escrow(s: &Setup, amount: i128, ref_n: u8) -> u32 {
    s.minter.record_wire_in(
        &s.mint_caller,
        &s.minter.address,
        &amount,
        &0,
        &h(&s.env, ref_n),
    )
}

/// Stakes `amount` for a fresh LP straight into the vault.
fn wire_in_lp(s: &Setup, amount: i128, ref_n: u8) -> (Address, u32) {
    let lp = new_lp(s);
    let id = s
        .minter
        .record_wire_in(&s.mint_caller, &lp, &amount, &0, &h(&s.env, ref_n));
    (lp, id)
}

/// A fresh whitelisted LP holding `amount` of PLUSD, not staked.
fn lp_with_plusd(s: &Setup, amount: i128) -> Address {
    let lp = new_lp(s);
    StellarAssetClient::new(&s.env, &s.plusd_addr).mint(&lp, &amount);
    lp
}

/// A pending wire-out of `amount` for a fresh LP. Returns the LP and the id.
fn pending_wire_out(s: &Setup, amount: i128) -> (Address, u32) {
    let lp = lp_with_plusd(s, amount);
    let id = s.minter.request_wire_out(&lp, &amount);
    (lp, id)
}

/// Opens a ramp as the `ops` role. Returns the ramp id.
fn open_ramp(s: &Setup, direction: RampDirection, amount: i128, ref_n: u8) -> u32 {
    let e = &s.env;
    let id = ops(
        s,
        "open_ramp",
        vec![
            e,
            direction.into_val(e),
            amount.into_val(e),
            h(e, ref_n).into_val(e),
        ],
    );
    u32::try_from_val(e, &id).unwrap()
}

fn draw_loan(s: &Setup) -> u32 {
    let e = &s.env;
    let economics = ImmutableLoanData {
        borrower_ref: h(e, 9),
        original_facility_size: SENIOR_TRANCHE + 200_000_000,
        original_senior_tranche: SENIOR_TRANCHE,
        original_equity_tranche: 200_000_000,
        original_offtaker_price: SENIOR_TRANCHE + 200_000_000,
        senior_interest_rate: 100_000,
        origination_date: 0,
        original_maturity_date: YEAR,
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

fn repayment() -> RepaymentData {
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

/// `repayment()` without its 6M of fees.
fn repayment_without_fees() -> RepaymentData {
    RepaymentData {
        offtaker_received: 94_000_000,
        mgmt_fee: 0,
        perf_fee: 0,
        oet_alloc: 0,
        ..repayment()
    }
}

/// A funded, disbursed loan a year old, ready to `repay`.
fn loan_ready_to_repay(s: &Setup) -> u32 {
    wire_in_lp(s, SENIOR_TRANCHE as i128, 1);
    let loan_id = draw_loan(s);
    ops(
        s,
        "disburse",
        vec![
            &s.env,
            loan_id.into_val(&s.env),
            (SENIOR_TRANCHE as i128).into_val(&s.env),
            0u64.into_val(&s.env),
            h(&s.env, 2).into_val(&s.env),
        ],
    );
    s.env.ledger().set_timestamp(YEAR);
    loan_id
}

/// Defaults the loan (carving its PLUSD out to the pocket) and cures it back
/// to `WatchList`, where fees are allowed again but repayments still go to
/// the pocket.
fn carve_out(s: &Setup, loan_id: u32) {
    for function in ["set_default", "cure"] {
        s.am.execute(
            &s.registry.address,
            &Symbol::new(&s.env, function),
            &vec![&s.env, loan_id.into_val(&s.env)],
            &s.admin,
        );
    }
    assert!(s.registry.loan_money(&loan_id).carved_out);
}

/// Moves the ledger to `elapsed` seconds into yield epoch `epoch`.
fn at_epoch(s: &Setup, epoch: u64, elapsed: u64) {
    s.env.ledger().set_timestamp(epoch * YIELD_EPOCH + elapsed);
}

fn do_repay(s: &Setup, loan_id: u32, ref_n: u8) -> u32 {
    s.minter.repay(
        &s.mint_caller,
        &loan_id,
        &repayment(),
        &0,
        &h(&s.env, ref_n),
        &0,
    )
}

// ################## CONFIG / ADMIN ##################

#[test]
fn constructor_sets_config() {
    let s = setup();
    let config = s.minter.addresses_config();
    assert_eq!(config.plusd, s.plusd_addr);
    assert_eq!(config.staked_plusd, s.vault_addr);
    assert_eq!(config.loan_registry, s.registry.address);
    assert_eq!(config.treasury, s.treasury);
    assert_eq!(config.usdc, s.usdc_addr);
    assert_eq!(s.minter.rate_limit_config().tx_limit, TX_LIMIT);
    assert_eq!(s.minter.bank_cash(), 0);
}

#[test]
fn admin_setters() {
    let s = setup();
    let other = Address::generate(&s.env);
    admin_exec(
        &s,
        "set_treasury",
        vec![&s.env, other.clone().into_val(&s.env)],
    );
    assert_eq!(s.minter.addresses_config().treasury, other);
    assert_eq!(
        s.minter.try_set_treasury(&other),
        Err(Ok(MinterError::SameValue.into()))
    );
}

#[test]
fn set_custodians_stores_funded_wallets() {
    let s = setup();
    let custodian = fund_custody(&s, 1);
    assert_eq!(s.minter.custodians(), vec![&s.env, custodian]);
}

#[test]
fn rate_limit_setters() {
    let s = setup();
    admin_exec(
        &s,
        "decrease_tx_limit",
        vec![&s.env, 5_000i128.into_val(&s.env)],
    );
    admin_exec(
        &s,
        "decrease_window_limit",
        vec![&s.env, 8_000i128.into_val(&s.env)],
    );
    admin_exec(
        &s,
        "increase_tx_limit",
        vec![&s.env, 6_000i128.into_val(&s.env)],
    );
    admin_exec(
        &s,
        "increase_window_limit",
        vec![&s.env, 9_000i128.into_val(&s.env)],
    );
    let cfg = s.minter.rate_limit_config();
    assert_eq!((cfg.tx_limit, cfg.window_limit), (6_000, 9_000));
    assert_eq!(
        s.minter.try_decrease_tx_limit(&7_000),
        Err(Ok(MinterError::WrongValue.into()))
    );
}

// ################## WIRES IN ##################

#[test]
fn record_wire_in_stakes_for_lp() {
    let s = setup();
    let (lp, id) = wire_in_lp(&s, 500, 1);

    assert_eq!(s.minter.bank_cash(), 500);
    assert_eq!(s.vault.shares(&lp), 500);
    assert_eq!(s.plusd.balance(&s.vault_addr), 500);
    assert_eq!(s.plusd.balance(&s.minter.address), 0);
    assert_eq!(s.minter.wire_in(&id).status, WireInStatus::Direct);
    assert!(s.minter.ref_hash_seen(&h(&s.env, 1)));
}

#[test]
fn record_wire_in_stakes_into_the_real_vault() {
    let s = setup_inner(true);
    let lp = new_lp(&s);
    s.minter
        .record_wire_in(&s.mint_caller, &lp, &500, &0, &h(&s.env, 1));
    let vault = staked_pipeline_usd::StakedPipelineUSDClient::new(&s.env, &s.vault_addr);
    assert!(vault.balance(&lp) > 0);
    assert_eq!(s.plusd.balance(&s.vault_addr), 500);
    assert_eq!(s.plusd.balance(&s.minter.address), 0);
}

#[test]
fn record_wire_in_to_the_minter_escrows() {
    let s = setup();
    let id = escrow(&s, 500, 1);
    assert_eq!(s.plusd.balance(&s.minter.address), 500);
    assert_eq!(s.minter.bank_cash(), 500);
    assert_eq!(s.minter.wire_in(&id).status, WireInStatus::Escrowed);
}

#[test]
fn record_wire_in_rejects_frozen_receiver() {
    let s = setup();
    let lp = new_lp(&s);
    whitelist(&s, &lp, false);
    assert_eq!(
        s.minter
            .try_record_wire_in(&s.mint_caller, &lp, &500, &0, &h(&s.env, 1)),
        Err(Ok(MinterError::ReceiverNotAuthorized.into()))
    );
}

#[test]
fn record_wire_in_rejects_a_receiver_without_a_plusd_trustline() {
    let s = setup();
    let nobody = Address::generate(&s.env);
    assert_eq!(
        s.minter
            .try_record_wire_in(&s.mint_caller, &nobody, &500, &0, &h(&s.env, 1)),
        Err(Ok(MinterError::ReceiverNotAuthorized.into()))
    );
}

#[test]
fn record_wire_in_rejects_a_seen_ref_hash() {
    let s = setup();
    escrow(&s, 500, 1);
    assert_eq!(
        s.minter
            .try_record_wire_in(&s.mint_caller, &s.minter.address, &500, &0, &h(&s.env, 1)),
        Err(Ok(MinterError::RefHashSeen.into()))
    );
}

#[test]
fn every_booking_refuses_the_zero_ref_hash() {
    let s = setup();
    let e = &s.env;
    // A live record for each call that checks its record before the
    // reference: the disbursement, an escrowed wire, a repayment, a pending
    // wire-out and an open ramp.
    let loan_id = loan_ready_to_repay(&s);
    let disbursement_entry = 0;
    assert_eq!(
        s.minter.cash_entry(&disbursement_entry).reason,
        CashReason::Disbursed
    );
    let wire_id = escrow(&s, 500, 3);
    let repayment_id = do_repay(&s, loan_id, 4);
    let (_, wire_out_id) = pending_wire_out(&s, 300);
    let ramp_id = open_ramp(&s, RampDirection::BankToUsdc, 100, 5);

    // The zero hash would skip the replay check, so every booking must name
    // its record. Owner-gated calls are made directly (auths are mocked):
    // each reaches the check before any external call.
    let z = no_ref(e);
    let tranche = SENIOR_TRANCHE as i128;
    let m = &s.minter;
    let refused = [
        (
            "record_wire_in",
            m.try_record_wire_in(&s.mint_caller, &m.address, &10, &0, &z)
                .err(),
        ),
        (
            "repay",
            m.try_repay(&s.mint_caller, &loan_id, &repayment(), &0, &z, &0)
                .err(),
        ),
        (
            "record_income",
            m.try_record_income(&s.mint_caller, &10, &0, &z).err(),
        ),
        ("return_wire_in", m.try_return_wire_in(&wire_id, &z).err()),
        ("disburse", m.try_disburse(&loan_id, &1, &0, &z).err()),
        (
            "reverse_disburse",
            m.try_reverse_disburse(&loan_id, &tranche, &z, &disbursement_entry)
                .err(),
        ),
        (
            "reverse_repay",
            m.try_reverse_repay(&loan_id, &repayment_id, &z).err(),
        ),
        (
            "settle_wire_out",
            m.try_settle_wire_out(&wire_out_id, &300, &0, &z).err(),
        ),
        (
            "open_ramp",
            m.try_open_ramp(&RampDirection::BankToUsdc, &1, &z).err(),
        ),
        ("close_ramp", m.try_close_ramp(&ramp_id, &100, &z).err()),
        ("record_expense", m.try_record_expense(&1, &0, &z).err()),
        (
            "record_correction",
            m.try_record_correction(&1, &z, &disbursement_entry).err(),
        ),
        ("correct_vault_mint", m.try_correct_vault_mint(&1, &z).err()),
        ("cancel_yield", m.try_cancel_yield(&1, &0, &z).err()),
    ];
    for (function, result) in refused {
        assert_eq!(result, err(MinterError::MissingRef), "{function}");
    }
}

#[test]
fn a_retried_booking_lands_once_per_ref_hash() {
    // An attempt that fails leaves its reference unused, so a retry under the
    // same reference can land. Once one attempt has landed, every repeat
    // under that reference is refused and nothing is booked twice.
    let s = setup();
    let e = &s.env;
    let expense = || vec![e, 10i128.into_val(e), 0u64.into_val(e), h(e, 7).into_val(e)];
    wire_in_lp(&s, 5, 1);
    assert_eq!(
        ops_err(&s, "record_expense", expense()),
        err(MinterError::InsufficientBankCash)
    );
    // The failed call left no trace, its reference included.
    assert!(!s.minter.ref_hash_seen(&h(e, 7)));

    wire_in_lp(&s, 100, 2);
    ops(&s, "record_expense", expense());
    assert_eq!(
        ops_err(&s, "record_expense", expense()),
        err(MinterError::RefHashSeen)
    );
    assert_eq!(s.minter.bank_cash(), 95);
    assert_eq!(s.plusd.balance(&s.vault_addr), 95);

    // The same for the other bookings that no record status guards.
    let loan_id = draw_loan(&s);
    let disburse = || {
        vec![
            e,
            loan_id.into_val(e),
            40i128.into_val(e),
            0u64.into_val(e),
            h(e, 8).into_val(e),
        ]
    };
    ops(&s, "disburse", disburse());
    assert_eq!(
        ops_err(&s, "disburse", disburse()),
        err(MinterError::RefHashSeen)
    );
    assert_eq!(s.registry.outstanding(&loan_id), 40);

    let ramp = || {
        vec![
            e,
            RampDirection::BankToUsdc.into_val(e),
            50i128.into_val(e),
            h(e, 10).into_val(e),
        ]
    };
    ops(&s, "open_ramp", ramp());
    assert_eq!(
        ops_err(&s, "open_ramp", ramp()),
        err(MinterError::RefHashSeen)
    );
    assert_eq!((s.minter.bank_cash(), s.minter.in_flight()), (5, 50));
}

#[test]
fn record_wire_in_requires_the_mint_caller_role() {
    let s = setup();
    let stranger = Address::generate(&s.env);
    assert_eq!(
        s.minter
            .try_record_wire_in(&stranger, &s.minter.address, &500, &0, &h(&s.env, 1)),
        Err(Ok(MinterError::Unauthorized.into()))
    );
}

#[test]
fn mint_budget_applies_per_tx_and_per_window() {
    let s = setup();
    admin_exec(
        &s,
        "decrease_tx_limit",
        vec![&s.env, 1_000i128.into_val(&s.env)],
    );
    admin_exec(
        &s,
        "decrease_window_limit",
        vec![&s.env, 1_500i128.into_val(&s.env)],
    );

    assert_eq!(
        s.minter
            .try_record_wire_in(&s.mint_caller, &s.minter.address, &1_001, &0, &h(&s.env, 1)),
        Err(Ok(MinterError::ExceedsTxLimit.into()))
    );
    escrow(&s, 1_000, 2);
    assert_eq!(
        s.minter
            .try_record_wire_in(&s.mint_caller, &s.minter.address, &1_000, &0, &h(&s.env, 3)),
        Err(Ok(MinterError::ExceedsWindowLimit.into()))
    );
    // The next UTC day starts a fresh window.
    s.env.ledger().set_timestamp(DAY);
    escrow(&s, 1_000, 4);
}

#[test]
fn assign_wire_in_stakes_escrow_for_lp() {
    let s = setup();
    let id = escrow(&s, 500, 1);
    let lp = new_lp(&s);
    ops(
        &s,
        "assign_wire_in",
        vec![&s.env, id.into_val(&s.env), lp.clone().into_val(&s.env)],
    );

    assert_eq!(s.vault.shares(&lp), 500);
    assert_eq!(s.plusd.balance(&s.minter.address), 0);
    let wire = s.minter.wire_in(&id);
    assert_eq!(
        (wire.status, wire.receiver),
        (WireInStatus::Assigned, lp.clone())
    );

    assert_eq!(
        ops_err(
            &s,
            "assign_wire_in",
            vec![&s.env, id.into_val(&s.env), lp.into_val(&s.env)]
        ),
        err(MinterError::WrongWireStatus)
    );
}

#[test]
fn return_wire_in_burns_escrow_and_takes_cash_back() {
    let s = setup();
    let id = escrow(&s, 500, 1);
    ops(
        &s,
        "return_wire_in",
        vec![&s.env, id.into_val(&s.env), h(&s.env, 8).into_val(&s.env)],
    );

    assert_eq!(s.plusd.balance(&s.minter.address), 0);
    assert_eq!(s.minter.bank_cash(), 0);
    let wire = s.minter.wire_in(&id);
    assert_eq!(
        (wire.status, wire.return_ref),
        (WireInStatus::Returned, h(&s.env, 8))
    );
    assert_eq!(
        ops_err(
            &s,
            "return_wire_in",
            vec![&s.env, id.into_val(&s.env), h(&s.env, 9).into_val(&s.env)]
        ),
        err(MinterError::WrongWireStatus)
    );
}

#[test]
fn only_escrowed_wires_can_be_returned() {
    let s = setup();
    let (_, id) = wire_in_lp(&s, 500, 1);
    assert_eq!(
        ops_err(
            &s,
            "return_wire_in",
            vec![&s.env, id.into_val(&s.env), h(&s.env, 8).into_val(&s.env)]
        ),
        err(MinterError::WrongWireStatus)
    );
}

#[test]
fn bank_cash_never_goes_below_zero() {
    let s = setup();
    let id = escrow(&s, 500, 1);
    let loan_id = draw_loan(&s);
    ops(
        &s,
        "disburse",
        vec![
            &s.env,
            loan_id.into_val(&s.env),
            500i128.into_val(&s.env),
            0u64.into_val(&s.env),
            h(&s.env, 2).into_val(&s.env),
        ],
    );
    assert_eq!(s.minter.bank_cash(), 0);
    assert_eq!(
        ops_err(
            &s,
            "return_wire_in",
            vec![&s.env, id.into_val(&s.env), h(&s.env, 3).into_val(&s.env)]
        ),
        err(MinterError::InsufficientBankCash)
    );
}

// ################## LOANS ##################

#[test]
fn disburse_moves_cash_and_records_on_the_registry() {
    let s = setup();
    escrow(&s, 500, 1);
    let loan_id = draw_loan(&s);
    let entry_id = u32::try_from_val(
        &s.env,
        &ops(
            &s,
            "disburse",
            vec![
                &s.env,
                loan_id.into_val(&s.env),
                300i128.into_val(&s.env),
                5u64.into_val(&s.env),
                h(&s.env, 2).into_val(&s.env),
            ],
        ),
    )
    .unwrap();

    assert_eq!(s.minter.bank_cash(), 200);
    assert_eq!(s.registry.outstanding(&loan_id), 300);
    assert_eq!(s.factory.calls(), 1);
    let entry = s.minter.cash_entry(&entry_id);
    assert_eq!((entry.delta, entry.reason), (-300, CashReason::Disbursed));
}

#[test]
fn disburse_rejects_more_than_bank_cash() {
    let s = setup();
    escrow(&s, 100, 1);
    let loan_id = draw_loan(&s);
    assert_eq!(
        ops_err(
            &s,
            "disburse",
            vec![
                &s.env,
                loan_id.into_val(&s.env),
                101i128.into_val(&s.env),
                0u64.into_val(&s.env),
                h(&s.env, 2).into_val(&s.env)
            ]
        ),
        err(MinterError::InsufficientBankCash)
    );
}

#[test]
fn disburse_fails_when_sync_debt_fails() {
    let s = setup();
    escrow(&s, 500, 1);
    let loan_id = draw_loan(&s);
    s.factory.set_fail(&true);
    assert!(ops_err(
        &s,
        "disburse",
        vec![
            &s.env,
            loan_id.into_val(&s.env),
            300i128.into_val(&s.env),
            0u64.into_val(&s.env),
            h(&s.env, 2).into_val(&s.env),
        ],
    )
    .is_some());
    assert_eq!(s.registry.outstanding(&loan_id), 0);
    assert_eq!(s.minter.bank_cash(), 500);
}

#[test]
fn reverse_disburse_undoes_the_entry_once() {
    let s = setup();
    escrow(&s, 500, 1);
    let loan_id = draw_loan(&s);
    let entry_id = u32::try_from_val(
        &s.env,
        &ops(
            &s,
            "disburse",
            vec![
                &s.env,
                loan_id.into_val(&s.env),
                300i128.into_val(&s.env),
                0u64.into_val(&s.env),
                h(&s.env, 2).into_val(&s.env),
            ],
        ),
    )
    .unwrap();

    let reverse = |amount: i128, ref_n: u8| {
        vec![
            &s.env,
            loan_id.into_val(&s.env),
            amount.into_val(&s.env),
            h(&s.env, ref_n).into_val(&s.env),
            entry_id.into_val(&s.env),
        ]
    };
    assert_eq!(
        ops_err(&s, "reverse_disburse", reverse(299, 3)),
        err(MinterError::WrongEntry)
    );
    ops(&s, "reverse_disburse", reverse(300, 3));
    assert_eq!(s.minter.bank_cash(), 500);
    assert_eq!(s.registry.outstanding(&loan_id), 0);
    assert!(s.minter.cash_entry(&entry_id).reversed);
    assert_eq!(
        ops_err(&s, "reverse_disburse", reverse(300, 4)),
        err(MinterError::AlreadyReversed)
    );
}

#[test]
fn reverse_disburse_reverses_that_entry_on_the_registry_not_the_latest() {
    let s = setup();
    escrow(&s, 500, 1);
    let loan_id = draw_loan(&s);
    let disburse = |amount: i128, ref_n: u8| {
        u32::try_from_val(
            &s.env,
            &ops(
                &s,
                "disburse",
                vec![
                    &s.env,
                    loan_id.into_val(&s.env),
                    amount.into_val(&s.env),
                    0u64.into_val(&s.env),
                    h(&s.env, ref_n).into_val(&s.env),
                ],
            ),
        )
        .unwrap()
    };
    let first = disburse(100, 2);
    let second = disburse(50, 3);

    // The older, larger entry: LIFO would have hit the 50 and reverted.
    ops(
        &s,
        "reverse_disburse",
        vec![
            &s.env,
            loan_id.into_val(&s.env),
            100i128.into_val(&s.env),
            h(&s.env, 4).into_val(&s.env),
            first.into_val(&s.env),
        ],
    );
    assert!(s.minter.cash_entry(&first).reversed);
    assert!(!s.minter.cash_entry(&second).reversed);
    assert_eq!(s.registry.outstanding(&loan_id), 50);
}

#[test]
fn repay_a_live_loan_books_interest_as_yield_and_fees_as_pending() {
    let s = setup();
    let loan_id = loan_ready_to_repay(&s);
    let vault_before = s.plusd.balance(&s.vault_addr);
    let bank_before = s.minter.bank_cash();

    let repayment_id = do_repay(&s, loan_id, 3);

    assert_eq!(s.minter.bank_cash(), bank_before + 100_000_000);
    // Nothing reaches the vault yet: the 50M interest vests into it over the
    // next epoch, the 6M fees wait `FEE_DELAY` to be staked for the treasury.
    assert_eq!(s.plusd.balance(&s.vault_addr), vault_before);
    assert_eq!(s.minter.pending_yield(), 50_000_000);
    assert_eq!(
        s.minter.repayment_yield_epoch(&loan_id, &repayment_id),
        Some(YEAR / YIELD_EPOCH)
    );
    assert_eq!(
        s.minter.pending_fee(&loan_id, &repayment_id),
        Some(PendingFee {
            amount: 6_000_000,
            unlocks_at: YEAR + FEE_DELAY
        })
    );
    assert_eq!(s.minter.pending_fees(), 6_000_000);
    assert_eq!(s.minter.pool_state().pending_fees, 6_000_000);
    assert_eq!(s.vault.shares(&s.treasury), 0);
    assert_eq!(s.plusd.balance(&s.minter.address), 50_000_000);
    assert_eq!(
        s.registry.outstanding(&loan_id),
        SENIOR_TRANCHE - 44_000_000
    );

    let rec = s.minter.repayment(&loan_id, &repayment_id);
    assert_eq!(
        (rec.cash, rec.interest_minted, rec.fee_shares, rec.to_pocket),
        (100_000_000, 50_000_000, 0, false)
    );

    // Two epochs on, all of the interest has reached the vault.
    s.env.ledger().set_timestamp(YEAR + 2 * YIELD_EPOCH);
    assert_eq!(s.minter.release_yield(), 50_000_000);
    assert_eq!(s.plusd.balance(&s.vault_addr), vault_before + 50_000_000);
    assert_eq!(s.minter.pending_yield(), 0);
}

#[test]
fn repay_a_carved_out_loan_mints_interest_to_the_pocket() {
    let s = setup();
    let loan_id = loan_ready_to_repay(&s);
    carve_out(&s, loan_id);
    let vault_before = s.plusd.balance(&s.vault_addr);

    let repayment_id = do_repay(&s, loan_id, 3);

    assert_eq!(s.plusd.balance(&s.pocket.address), 50_000_000);
    assert_eq!(s.pocket.released(&loan_id), Some((44_000_000, 50_000_000)));
    assert_eq!(s.plusd.balance(&s.vault_addr), vault_before);
    assert_eq!(s.minter.pending_fees(), 6_000_000);
    assert_eq!(s.minter.pending_yield(), 0);
    assert_eq!(
        s.minter.repayment_yield_epoch(&loan_id, &repayment_id),
        None
    );
    assert!(s.minter.repayment(&loan_id, &repayment_id).to_pocket);
}

#[test]
fn repay_a_carved_out_loan_whose_pocket_has_no_holders_books_yield() {
    // Defaulted while no shares existed: nobody could claim from the pocket,
    // so the interest goes to the vault like a live loan's.
    let s = setup();
    let loan_id = loan_ready_to_repay(&s);
    carve_out(&s, loan_id);
    s.pocket.set_no_holders(&loan_id);
    let vault_before = s.plusd.balance(&s.vault_addr);

    let repayment_id = do_repay(&s, loan_id, 3);

    assert_eq!(s.pocket.released(&loan_id), None);
    assert_eq!(s.plusd.balance(&s.pocket.address), 0);
    assert_eq!(s.minter.pending_yield(), 50_000_000);
    assert_eq!(
        s.minter.repayment_yield_epoch(&loan_id, &repayment_id),
        Some(YEAR / YIELD_EPOCH)
    );
    let rec = s.minter.repayment(&loan_id, &repayment_id);
    assert_eq!((rec.principal, rec.to_pocket), (44_000_000, false));

    s.env.ledger().set_timestamp(YEAR + 2 * YIELD_EPOCH);
    assert_eq!(s.minter.release_yield(), 50_000_000);
    assert_eq!(s.plusd.balance(&s.vault_addr), vault_before + 50_000_000);
}

#[test]
fn reverse_repay_of_a_pocket_without_holders_unbooks_the_yield() {
    let s = setup();
    let loan_id = loan_ready_to_repay(&s);
    carve_out(&s, loan_id);
    s.pocket.set_no_holders(&loan_id);
    let repayment_id = do_repay(&s, loan_id, 3);

    ops(
        &s,
        "reverse_repay",
        vec![
            &s.env,
            loan_id.into_val(&s.env),
            repayment_id.into_val(&s.env),
            h(&s.env, 4).into_val(&s.env),
        ],
    );

    assert_eq!(s.pocket.unreleased(&loan_id), None);
    assert_eq!(s.minter.pending_yield(), 0);
    assert_eq!(s.plusd.balance(&s.minter.address), 0);
    assert_eq!(s.minter.unabsorbed_total(), 0);
}

#[test]
fn repay_counts_minted_plusd_against_the_budget() {
    let s = setup();
    let loan_id = loan_ready_to_repay(&s);
    admin_exec(
        &s,
        "decrease_tx_limit",
        vec![&s.env, 55_999_999i128.into_val(&s.env)],
    );
    assert_eq!(
        s.minter.try_repay(
            &s.mint_caller,
            &loan_id,
            &repayment(),
            &0,
            &h(&s.env, 3),
            &0
        ),
        Err(Ok(MinterError::ExceedsTxLimit.into()))
    );
}

#[test]
fn repay_requires_the_mint_caller_role() {
    let s = setup();
    let loan_id = loan_ready_to_repay(&s);
    let stranger = Address::generate(&s.env);
    assert_eq!(
        s.minter
            .try_repay(&stranger, &loan_id, &repayment(), &0, &h(&s.env, 3), &0),
        Err(Ok(MinterError::Unauthorized.into()))
    );
}

#[test]
fn reverse_repay_undoes_cash_interest_and_pending_fees() {
    let s = setup();
    let loan_id = loan_ready_to_repay(&s);
    let vault_before = s.plusd.balance(&s.vault_addr);
    let bank_before = s.minter.bank_cash();
    let repayment_id = do_repay(&s, loan_id, 3);

    let args = || {
        vec![
            &s.env,
            loan_id.into_val(&s.env),
            repayment_id.into_val(&s.env),
            h(&s.env, 4).into_val(&s.env),
        ]
    };
    // The last second of `FEE_DELAY`: the fees are still pending, and the
    // interest's epoch (24.75 days after the repayment) hasn't begun.
    s.env.ledger().set_timestamp(YEAR + FEE_DELAY - 1);
    assert_eq!(s.minter.releasable_yield(), 0);
    ops(&s, "reverse_repay", args());

    assert_eq!(s.minter.bank_cash(), bank_before);
    assert_eq!(s.plusd.balance(&s.vault_addr), vault_before);
    assert_eq!(s.vault.shares(&s.treasury), 0);
    assert_eq!(s.minter.pending_fee(&loan_id, &repayment_id), None);
    assert_eq!(s.minter.pending_fees(), 0);
    assert_eq!(s.minter.pending_yield(), 0);
    assert_eq!(s.plusd.balance(&s.minter.address), 0);
    assert_eq!(s.registry.outstanding(&loan_id), SENIOR_TRANCHE);
    assert!(s.minter.repayment(&loan_id, &repayment_id).reversed);
    assert_eq!(s.minter.unabsorbed_total(), 0);
    s.env.ledger().set_timestamp(YEAR + FEE_DELAY);
    assert_eq!(
        s.minter.try_stake_fee(&loan_id, &repayment_id),
        Err(Ok(MinterError::NoPendingFee.into()))
    );
    assert_eq!(
        ops_err(
            &s,
            "reverse_repay",
            vec![
                &s.env,
                loan_id.into_val(&s.env),
                repayment_id.into_val(&s.env),
                h(&s.env, 5).into_val(&s.env)
            ]
        ),
        err(MinterError::AlreadyReversed)
    );
}

#[test]
fn stake_fee_waits_for_the_delay_then_stakes_for_the_treasury() {
    let s = setup();
    let loan_id = loan_ready_to_repay(&s);
    let repayment_id = do_repay(&s, loan_id, 3);

    s.env.ledger().set_timestamp(YEAR + FEE_DELAY - 1);
    assert_eq!(
        s.minter.try_stake_fee(&loan_id, &repayment_id),
        Err(Ok(MinterError::FeeLocked.into()))
    );

    s.env.ledger().set_timestamp(YEAR + FEE_DELAY);
    // What the vault holds once the interest vested so far is in.
    let vault_before = s.plusd.balance(&s.vault_addr) + s.minter.releasable_yield();
    assert_eq!(s.minter.stake_fee(&loan_id, &repayment_id), 6_000_000);
    assert_eq!(s.plusd.balance(&s.vault_addr), vault_before + 6_000_000);
    assert_eq!(s.vault.shares(&s.treasury), 6_000_000);
    assert_eq!(
        s.minter.repayment(&loan_id, &repayment_id).fee_shares,
        6_000_000
    );
    assert_eq!(s.minter.pending_fee(&loan_id, &repayment_id), None);
    assert_eq!(s.minter.pending_fees(), 0);
    assert_eq!(s.plusd.balance(&s.minter.address), s.minter.pending_yield());
    assert_eq!(
        s.minter.try_stake_fee(&loan_id, &repayment_id),
        Err(Ok(MinterError::NoPendingFee.into()))
    );
}

#[test]
fn stake_fee_against_the_real_vault() {
    let s = setup_inner(true);
    let vault = staked_pipeline_usd::StakedPipelineUSDClient::new(&s.env, &s.vault_addr);
    let loan_id = loan_ready_to_repay(&s);
    let repayment_id = do_repay(&s, loan_id, 3);
    assert_eq!(vault.balance(&s.treasury), 0);

    // Staked late, 30 days after the repayment: priced after the 8.75M of
    // interest vested by then (5.25 days into its epoch): 6M × 1_000M /
    // 1_008.75M.
    s.env.ledger().set_timestamp(YEAR + 30 * 86_400);
    let shares = s.minter.stake_fee(&loan_id, &repayment_id);
    assert_eq!(shares, 5_947_955);
    assert_eq!(vault.balance(&s.treasury), shares);
    assert_eq!(
        s.minter.repayment(&loan_id, &repayment_id).fee_shares,
        shares
    );
    assert_eq!(s.plusd.balance(&s.minter.address), s.minter.pending_yield());
}

#[test]
fn reverse_repay_is_refused_once_the_fee_delay_passed() {
    let s = setup();
    let loan_id = loan_ready_to_repay(&s);
    let repayment_id = do_repay(&s, loan_id, 3);
    let reverse = || {
        ops_err(
            &s,
            "reverse_repay",
            vec![
                &s.env,
                loan_id.into_val(&s.env),
                repayment_id.into_val(&s.env),
                h(&s.env, 4).into_val(&s.env),
            ],
        )
    };

    // Refused as soon as the fee could be staked, whether or not it was.
    s.env.ledger().set_timestamp(YEAR + FEE_DELAY);
    assert_eq!(reverse(), err(MinterError::ReversalWindowClosed));
    s.minter.stake_fee(&loan_id, &repayment_id);
    assert_eq!(reverse(), err(MinterError::ReversalWindowClosed));
    assert!(!s.minter.repayment(&loan_id, &repayment_id).reversed);
}

#[test]
fn reverse_repay_refuses_fees_staked_before_the_delay_existed() {
    let s = setup();
    let loan_id = loan_ready_to_repay(&s);
    let repayment_id = do_repay(&s, loan_id, 3);
    // Such a repayment has fees on the registry and no pending fee.
    s.env.as_contract(&s.minter.address, || {
        crate::storage::remove_pending_fee(&s.env, loan_id, repayment_id)
    });

    assert_eq!(
        ops_err(
            &s,
            "reverse_repay",
            vec![
                &s.env,
                loan_id.into_val(&s.env),
                repayment_id.into_val(&s.env),
                h(&s.env, 4).into_val(&s.env),
            ],
        ),
        err(MinterError::ReversalWindowClosed)
    );
}

#[test]
fn reverse_repay_of_a_carved_out_loan_unreleases_the_pocket() {
    let s = setup();
    let loan_id = loan_ready_to_repay(&s);
    carve_out(&s, loan_id);
    let repayment_id = do_repay(&s, loan_id, 3);
    ops(
        &s,
        "reverse_repay",
        vec![
            &s.env,
            loan_id.into_val(&s.env),
            repayment_id.into_val(&s.env),
            h(&s.env, 4).into_val(&s.env),
        ],
    );
    assert_eq!(
        s.pocket.unreleased(&loan_id),
        Some((44_000_000, 50_000_000))
    );
}

#[test]
fn reverse_repay_counts_what_the_vault_could_not_cover() {
    let s = setup();
    let loan_id = loan_ready_to_repay(&s);
    // Without fees: this reversal comes past `FEE_DELAY`.
    let repayment_id = s.minter.repay(
        &s.mint_caller,
        &loan_id,
        &repayment_without_fees(),
        &0,
        &h(&s.env, 3),
        &0,
    );
    // The interest has all reached the vault...
    s.env.ledger().set_timestamp(YEAR + 2 * YIELD_EPOCH);
    s.minter.release_yield();
    // ...which pays out everything but 20M before the reversal.
    let vault_balance = s.plusd.balance(&s.vault_addr);
    s.minter
        .correct_vault_mint(&(vault_balance - 20_000_000), &h(&s.env, 6));
    let before = s.minter.unabsorbed_total();
    ops(
        &s,
        "reverse_repay",
        vec![
            &s.env,
            loan_id.into_val(&s.env),
            repayment_id.into_val(&s.env),
            h(&s.env, 4).into_val(&s.env),
        ],
    );
    // 50M of interest pulled from 20M: 30M unabsorbed.
    assert_eq!(s.minter.unabsorbed_total() - before, 30_000_000);
}

// ################## WIRES OUT ##################

#[test]
fn wire_out_settles_and_burns() {
    let s = setup();
    wire_in_lp(&s, 500, 1);
    let (lp, id) = pending_wire_out(&s, 300);
    assert_eq!(s.plusd.balance(&lp), 0);
    assert_eq!(s.plusd.balance(&s.minter.address), 300);

    assert_eq!(
        ops_err(
            &s,
            "settle_wire_out",
            vec![
                &s.env,
                id.into_val(&s.env),
                299i128.into_val(&s.env),
                0u64.into_val(&s.env),
                h(&s.env, 2).into_val(&s.env)
            ]
        ),
        err(MinterError::AmountMismatch)
    );
    ops(
        &s,
        "settle_wire_out",
        vec![
            &s.env,
            id.into_val(&s.env),
            300i128.into_val(&s.env),
            0u64.into_val(&s.env),
            h(&s.env, 2).into_val(&s.env),
        ],
    );
    assert_eq!(s.plusd.balance(&s.minter.address), 0);
    assert_eq!(s.minter.bank_cash(), 200);
    assert_eq!(s.minter.wire_out(&id).status, WireOutStatus::Settled);
}

#[test]
fn wire_out_cancel_returns_plusd_unless_the_lp_is_frozen() {
    let s = setup();
    let (lp, id) = pending_wire_out(&s, 300);

    whitelist(&s, &lp, false);
    assert_eq!(
        ops_err(&s, "cancel_wire_out", vec![&s.env, id.into_val(&s.env)]),
        err(MinterError::LpFrozen)
    );
    whitelist(&s, &lp, true);
    ops(&s, "cancel_wire_out", vec![&s.env, id.into_val(&s.env)]);
    assert_eq!(s.plusd.balance(&lp), 300);
    assert_eq!(s.minter.wire_out(&id).status, WireOutStatus::Cancelled);
}

#[test]
fn request_wire_out_fails_for_a_frozen_lp() {
    let s = setup();
    let lp = lp_with_plusd(&s, 300);
    whitelist(&s, &lp, false);
    assert_eq!(
        s.minter.try_request_wire_out(&lp, &300),
        Err(Ok(MinterError::LpFrozen.into()))
    );
}

// ################## RAMPS ##################

fn fund_custody(s: &Setup, amount: i128) -> Address {
    let custodian = Address::generate(&s.env);
    StellarAssetClient::new(&s.env, &s.usdc_addr).mint(&custodian, &amount);
    s.minter.set_custodians(&vec![&s.env, custodian.clone()]);
    custodian
}

#[test]
fn usdc_to_bank_ramp_books_cash_and_absorbs_the_shortfall() {
    let s = setup();
    wire_in_lp(&s, 500, 1);
    fund_custody(&s, 1_000);
    let id = open_ramp(&s, RampDirection::UsdcToBank, 400, 2);
    assert_eq!(s.minter.in_flight(), 400);

    ops(
        &s,
        "close_ramp",
        vec![
            &s.env,
            id.into_val(&s.env),
            390i128.into_val(&s.env),
            h(&s.env, 3).into_val(&s.env),
        ],
    );
    assert_eq!(s.minter.in_flight(), 0);
    assert_eq!(s.minter.bank_cash(), 500 + 390);
    // 10 lost: pulled from the vault and burned.
    assert_eq!(s.plusd.balance(&s.vault_addr), 490);
    assert_eq!(s.minter.unabsorbed_total(), 0);
    assert!(s.minter.ramp(&id).closed);
}

#[test]
fn usdc_to_bank_ramp_needs_the_custody_usdc() {
    let s = setup();
    fund_custody(&s, 100);
    assert_eq!(
        ops_err(
            &s,
            "open_ramp",
            vec![
                &s.env,
                RampDirection::UsdcToBank.into_val(&s.env),
                101i128.into_val(&s.env),
                h(&s.env, 2).into_val(&s.env)
            ]
        ),
        err(MinterError::InsufficientCustody)
    );
}

#[test]
fn bank_to_usdc_ramp_moves_cash_into_flight_and_back_out() {
    let s = setup();
    wire_in_lp(&s, 500, 1);
    let id = open_ramp(&s, RampDirection::BankToUsdc, 400, 2);
    assert_eq!((s.minter.bank_cash(), s.minter.in_flight()), (100, 400));

    ops(
        &s,
        "close_ramp",
        vec![
            &s.env,
            id.into_val(&s.env),
            400i128.into_val(&s.env),
            h(&s.env, 3).into_val(&s.env),
        ],
    );
    assert_eq!((s.minter.bank_cash(), s.minter.in_flight()), (100, 0));
    assert_eq!(
        ops_err(
            &s,
            "close_ramp",
            vec![
                &s.env,
                id.into_val(&s.env),
                400i128.into_val(&s.env),
                h(&s.env, 4).into_val(&s.env)
            ]
        ),
        err(MinterError::RampClosed)
    );
}

#[test]
fn close_ramp_rejects_more_than_the_ramp_amount() {
    let s = setup();
    wire_in_lp(&s, 500, 1);
    let id = open_ramp(&s, RampDirection::BankToUsdc, 400, 2);
    assert_eq!(
        ops_err(
            &s,
            "close_ramp",
            vec![
                &s.env,
                id.into_val(&s.env),
                401i128.into_val(&s.env),
                h(&s.env, 3).into_val(&s.env)
            ]
        ),
        err(MinterError::ReceivedExceedsAmount)
    );
}

// ################## CASH ##################

#[test]
fn record_income_books_yield_for_the_vault() {
    let s = setup();
    s.minter
        .record_income(&s.mint_caller, &700, &0, &h(&s.env, 1));
    assert_eq!(s.minter.bank_cash(), 700);
    assert_eq!(s.plusd.balance(&s.vault_addr), 0);
    assert_eq!(s.minter.pending_yield(), 700);
    assert_eq!(s.minter.cash_entry(&0).reason, CashReason::Income);
}

#[test]
fn record_expense_takes_cash_and_burns_from_the_vault() {
    let s = setup();
    wire_in_lp(&s, 500, 1);
    ops(
        &s,
        "record_expense",
        vec![
            &s.env,
            40i128.into_val(&s.env),
            0u64.into_val(&s.env),
            h(&s.env, 2).into_val(&s.env),
        ],
    );
    assert_eq!(s.minter.bank_cash(), 460);
    assert_eq!(s.plusd.balance(&s.vault_addr), 460);
}

#[test]
fn absorbing_more_than_the_vault_holds_is_tracked_as_unabsorbed() {
    let s = setup();
    wire_in_lp(&s, 100, 1);
    s.minter
        .record_income(&s.mint_caller, &100, &0, &h(&s.env, 2));
    at_epoch(&s, 2, 0);
    s.minter.release_yield();
    // 200 of bank cash, 200 in the vault; pretend the vault lost 150.
    ops(
        &s,
        "correct_vault_mint",
        vec![
            &s.env,
            150i128.into_val(&s.env),
            h(&s.env, 3).into_val(&s.env),
        ],
    );
    ops(
        &s,
        "record_expense",
        vec![
            &s.env,
            100i128.into_val(&s.env),
            0u64.into_val(&s.env),
            h(&s.env, 4).into_val(&s.env),
        ],
    );
    assert_eq!(s.plusd.balance(&s.vault_addr), 0);
    assert_eq!(s.minter.unabsorbed_total(), 50);
}

#[test]
fn a_loss_the_vault_cannot_take_is_covered_by_the_pockets_first() {
    let s = setup();
    wire_in_lp(&s, 100, 1);
    // The pockets hold 30 of the share holders' PLUSD.
    s.pocket.set_coverable(&30);

    ops(
        &s,
        "correct_vault_mint",
        vec![
            &s.env,
            150i128.into_val(&s.env),
            h(&s.env, 2).into_val(&s.env),
        ],
    );
    // 100 from the vault, 30 from the pockets, 20 unabsorbed.
    assert_eq!(s.plusd.balance(&s.vault_addr), 0);
    assert_eq!(s.minter.unabsorbed_total(), 20);
}

#[test]
fn record_correction_is_bounded_by_zero_and_lands_once() {
    let s = setup();
    escrow(&s, 100, 1);
    let loan_id = draw_loan(&s);
    let entry_id = u32::try_from_val(
        &s.env,
        &ops(
            &s,
            "disburse",
            vec![
                &s.env,
                loan_id.into_val(&s.env),
                10i128.into_val(&s.env),
                0u64.into_val(&s.env),
                h(&s.env, 2).into_val(&s.env),
            ],
        ),
    )
    .unwrap();

    let e = &s.env;
    let correction = |delta: i128, reason_n: u8, entry: u32| {
        vec![
            e,
            delta.into_val(e),
            h(e, reason_n).into_val(e),
            entry.into_val(e),
        ]
    };
    ops(&s, "record_correction", correction(25, 3, entry_id));
    assert_eq!(s.minter.bank_cash(), 115);
    // The same correction cannot land twice.
    assert_eq!(
        ops_err(&s, "record_correction", correction(25, 3, entry_id)),
        err(MinterError::RefHashSeen)
    );
    assert_eq!(
        ops_err(&s, "record_correction", correction(-116, 4, entry_id)),
        err(MinterError::InsufficientBankCash)
    );
    assert_eq!(
        ops_err(&s, "record_correction", correction(1, 4, 99)),
        err(MinterError::NonExistentCashEntry)
    );
    assert_eq!(s.minter.bank_cash(), 115);
}

#[test]
fn correct_vault_mint_pulls_and_burns() {
    let s = setup();
    wire_in_lp(&s, 500, 1);
    ops(
        &s,
        "correct_vault_mint",
        vec![
            &s.env,
            120i128.into_val(&s.env),
            h(&s.env, 2).into_val(&s.env),
        ],
    );
    assert_eq!(s.plusd.balance(&s.vault_addr), 380);
    assert_eq!(s.minter.bank_cash(), 500);
}

// ################## YIELD ##################

#[test]
fn yield_booked_in_an_epoch_vests_over_the_next() {
    let s = setup();
    let income = |amount: i128, ref_n: u8| {
        s.minter
            .record_income(&s.mint_caller, &amount, &0, &h(&s.env, ref_n));
    };
    let vault = || s.plusd.balance(&s.vault_addr);

    // Epoch 0 books 300 and 600: none of it reaches the vault during it.
    s.env.ledger().set_timestamp(5 * DAY);
    income(300, 1);
    s.env.ledger().set_timestamp(20 * DAY);
    income(600, 2);
    at_epoch(&s, 0, YIELD_EPOCH - 1);
    assert_eq!(s.minter.release_yield(), 0);
    assert_eq!(s.minter.pending_yield(), 900);
    assert_eq!(s.minter.pool_state().pending_yield, 900);

    // Epoch 1 mints both at 30 a day, and books another 900 for epoch 2
    // (releasing what is due first).
    s.env.ledger().set_timestamp(40 * DAY);
    assert_eq!(s.minter.releasable_yield(), 300);
    income(900, 3);
    assert_eq!(vault(), 300);
    s.env.ledger().set_timestamp(45 * DAY);
    assert_eq!(s.minter.release_yield(), 150);
    assert_eq!(vault(), 450);
    assert_eq!(
        s.minter.yield_schedule(),
        YieldSchedule {
            epoch: 1,
            accruing: 900,
            vesting: 900,
            released: 450,
            accruing_booked: 900,
            vesting_booked: 900,
        }
    );

    // Epoch 2 finishes the first 900, then mints the next.
    s.env.ledger().set_timestamp(75 * DAY);
    s.minter.release_yield();
    assert_eq!(vault(), 1_350);
    s.env.ledger().set_timestamp(90 * DAY);
    s.minter.release_yield();
    assert_eq!(vault(), 1_800);
    assert_eq!(s.minter.pending_yield(), 0);
    assert_eq!(s.minter.bank_cash(), 1_800);
}

#[test]
fn release_yield_catches_up_after_a_gap() {
    let s = setup();
    s.minter
        .record_income(&s.mint_caller, &300, &0, &h(&s.env, 1));
    at_epoch(&s, 1, DAY);
    // Booking releases the 10 due first.
    s.minter
        .record_income(&s.mint_caller, &600, &0, &h(&s.env, 2));
    assert_eq!(s.plusd.balance(&s.vault_addr), 10);

    // Nobody releases for two epochs: one call mints the rest of both.
    at_epoch(&s, 3, 0);
    assert_eq!(s.minter.releasable_yield(), 890);
    assert_eq!(s.minter.release_yield(), 890);
    assert_eq!(s.plusd.balance(&s.vault_addr), 900);
    assert_eq!(s.minter.release_yield(), 0);
}

/// With nothing due, a release still makes its PLUSD transfer to the vault,
/// of 0, and emits `YieldReleased { amount: 0 }`, so a vault call touches
/// the same entries and emits the same events whether or not yield is due
/// when it applies (see `release`).
#[test]
fn a_release_with_nothing_due_still_transfers_and_emits() {
    let s = setup();
    // Booked in epoch 0: none of it is due before epoch 1.
    s.minter
        .record_income(&s.mint_caller, &300, &0, &h(&s.env, 1));

    assert_eq!(s.minter.release_yield(), 0);
    let events = s.env.events().all();

    let released = event::YieldReleased { amount: 0 }.to_xdr(&s.env, &s.minter.address);
    assert_eq!(
        events.filter_by_contract(&s.minter.address).events(),
        [released]
    );
    let transfer = (
        s.plusd_addr.clone(),
        vec![
            &s.env,
            Symbol::new(&s.env, "transfer").into_val(&s.env),
            s.minter.address.into_val(&s.env),
            s.vault_addr.into_val(&s.env),
            s.plusd.name().into_val(&s.env),
        ],
        0i128.into_val(&s.env),
    );
    assert_eq!(
        events.filter_by_contract(&s.plusd_addr),
        vec![&s.env, transfer]
    );
}

#[test]
fn new_shares_are_priced_after_the_vested_yield() {
    let s = setup_inner(true);
    let vault = staked_pipeline_usd::StakedPipelineUSDClient::new(&s.env, &s.vault_addr);
    let (first, _) = wire_in_lp(&s, 1_000, 1);
    s.minter
        .record_income(&s.mint_caller, &1_000, &0, &h(&s.env, 2));

    // Half of the income is due: it goes in before the new LP's deposit, so
    // the 1_500 buys 1_000 shares (1_500 × 1_001 / 1_501), not 1_500.
    at_epoch(&s, 1, YIELD_EPOCH / 2);
    let (second, _) = wire_in_lp(&s, 1_500, 3);
    assert_eq!(vault.balance(&first), 1_000);
    assert_eq!(vault.balance(&second), 1_000);
    assert_eq!(s.plusd.balance(&s.vault_addr), 3_000);
    assert_eq!(s.minter.releasable_yield(), 0);
}

#[test]
fn reverse_repay_mid_vesting_burns_what_was_not_released() {
    let s = setup();
    let loan_id = loan_ready_to_repay(&s);
    let vault_before = s.plusd.balance(&s.vault_addr);
    // 50M of interest and 10M of income, booked in the same epoch. Without
    // fees: this reversal comes past `FEE_DELAY`.
    let repayment_id = s.minter.repay(
        &s.mint_caller,
        &loan_id,
        &repayment_without_fees(),
        &0,
        &h(&s.env, 3),
        &0,
    );
    s.minter
        .record_income(&s.mint_caller, &10_000_000, &0, &h(&s.env, 4));
    let epoch = YEAR / YIELD_EPOCH;
    at_epoch(&s, epoch + 1, YIELD_EPOCH / 2);
    // Released by the reversal itself, inside `AccessManager::execute`.
    assert_eq!(s.minter.releasable_yield(), 30_000_000);

    ops(
        &s,
        "reverse_repay",
        vec![
            &s.env,
            loan_id.into_val(&s.env),
            repayment_id.into_val(&s.env),
            h(&s.env, 5).into_val(&s.env),
        ],
    );

    // The 25M of the interest not released is burned from the minter. The
    // 25M in the vault is taken back as a loss: from the 5M of the income
    // still held first (see `absorb`), then 20M from the vault.
    assert_eq!(s.plusd.balance(&s.vault_addr), vault_before + 10_000_000);
    assert_eq!(s.minter.pending_yield(), 0);
    assert_eq!(s.plusd.balance(&s.minter.address), 0);
    assert_eq!(s.minter.unabsorbed_total(), 0);
    at_epoch(&s, epoch + 2, 0);
    s.minter.release_yield();
    assert_eq!(s.plusd.balance(&s.vault_addr), vault_before + 10_000_000);
}

#[test]
fn cancel_yield_takes_back_a_mistaken_income() {
    let s = setup();
    s.minter
        .record_income(&s.mint_caller, &700, &0, &h(&s.env, 1));
    s.minter
        .record_income(&s.mint_caller, &300, &0, &h(&s.env, 2));
    let args = |amount: i128, epoch: u64, ref_n: u8| {
        vec![
            &s.env,
            amount.into_val(&s.env),
            epoch.into_val(&s.env),
            h(&s.env, ref_n).into_val(&s.env),
        ]
    };
    // More than epoch 0 booked, or an epoch still to come, is refused.
    assert_eq!(
        ops_err(&s, "cancel_yield", args(1_001, 0, 3)),
        err(MinterError::ExceedsBookedYield)
    );
    assert_eq!(
        ops_err(&s, "cancel_yield", args(1, 1, 3)),
        err(MinterError::ExceedsBookedYield)
    );

    // Halfway through vesting: the 350 of the 700 not released is burned
    // from the minter. The 350 in the vault is taken back as a loss: from
    // the 150 of the 300 still held first (see `absorb`), then 200 from the
    // vault.
    at_epoch(&s, 1, YIELD_EPOCH / 2);
    ops(&s, "cancel_yield", args(700, 0, 3));
    assert_eq!(s.plusd.balance(&s.vault_addr), 300);
    assert_eq!(s.minter.pending_yield(), 0);
    assert_eq!(s.plusd.balance(&s.minter.address), 0);
    // Cash is left to `record_correction`.
    assert_eq!(s.minter.bank_cash(), 1_000);

    // Once fully released, cancelling pulls all of it from the vault.
    at_epoch(&s, 3, 0);
    ops(&s, "cancel_yield", args(300, 0, 4));
    assert_eq!(s.plusd.balance(&s.vault_addr), 0);
    assert_eq!(s.minter.pending_yield(), 0);
    assert_eq!(s.plusd.balance(&s.minter.address), 0);
    assert_eq!(s.minter.unabsorbed_total(), 0);
}

// ################## HELD YIELD TAKES LOSSES ##################
// Certora's pending-yield finding: the yield held here for the vault is the
// share holders' too. A loss takes it before the vault's PLUSD (see
// `release_for_loss`); a carve-out takes the same share of it as of the
// vault (see `release_for_carve_out`).

fn expense(s: &Setup, amount: i128, ref_n: u8) {
    let e = &s.env;
    ops(
        s,
        "record_expense",
        vec![
            e,
            amount.into_val(e),
            0u64.into_val(e),
            h(e, ref_n).into_val(e),
        ],
    );
}

fn correct_vault_mint(s: &Setup, amount: i128, ref_n: u8) {
    let e = &s.env;
    ops(
        s,
        "correct_vault_mint",
        vec![e, amount.into_val(e), h(e, ref_n).into_val(e)],
    );
}

fn cancel_yield_args(s: &Setup, amount: i128, epoch: u64, ref_n: u8) -> Vec<Val> {
    let e = &s.env;
    vec![
        e,
        amount.into_val(e),
        epoch.into_val(e),
        h(e, ref_n).into_val(e),
    ]
}

/// 1_000 staked, and 300 of income booked on day 10 of epoch 0: it vests
/// over epoch 1.
fn staked_with_held_yield(s: &Setup) {
    wire_in_lp(s, 1_000, 1);
    s.env.ledger().set_timestamp(10 * DAY);
    s.minter
        .record_income(&s.mint_caller, &300, &0, &h(&s.env, 2));
}

#[test]
fn a_loss_the_held_yield_covers_leaves_the_vault_alone() {
    let s = setup();
    staked_with_held_yield(&s);
    // 3 days into epoch 1: 30 vested, 270 held. The 100 comes out of the
    // 270.
    at_epoch(&s, 1, 3 * DAY);
    expense(&s, 100, 3);

    assert_eq!(s.plusd.balance(&s.vault_addr), 1_030);
    assert_eq!(s.minter.pending_yield(), 170);
    assert_eq!(s.minter.unabsorbed_total(), 0);
    // The 300 shrunk to 188 (by 100 / 270): 18 of it counts as vested, and
    // the 170 left vests over the other 27 days.
    assert_eq!(
        s.minter.yield_schedule(),
        YieldSchedule {
            epoch: 1,
            accruing: 0,
            vesting: 188,
            released: 18,
            accruing_booked: 0,
            vesting_booked: 300,
        }
    );
    at_epoch(&s, 1, 33 * DAY / 2);
    assert_eq!(s.minter.release_yield(), 85);
    at_epoch(&s, 2, 0);
    assert_eq!(s.minter.release_yield(), 85);
    assert_eq!(s.plusd.balance(&s.vault_addr), 1_200);
}

/// Certora's case 2: without the 270 held, 170 of the loss would have been
/// unabsorbed while the 270 went on vesting.
#[test]
fn a_loss_beyond_the_held_yield_takes_the_rest_from_the_vault() {
    let s = setup();
    staked_with_held_yield(&s);
    at_epoch(&s, 1, 3 * DAY);
    expense(&s, 1_200, 3);

    assert_eq!(s.plusd.balance(&s.vault_addr), 100);
    assert_eq!(s.minter.unabsorbed_total(), 0);
    assert_eq!(s.minter.pending_yield(), 0);
    assert_eq!(s.plusd.balance(&s.minter.address), 0);
    assert_eq!(
        s.minter.yield_schedule(),
        YieldSchedule {
            epoch: 1,
            accruing: 0,
            vesting: 0,
            released: 0,
            accruing_booked: 0,
            vesting_booked: 300,
        }
    );
    at_epoch(&s, 3, 0);
    assert_eq!(s.minter.release_yield(), 0);
}

#[test]
fn a_loss_beyond_the_vault_and_its_yield_falls_to_the_pockets_then_unabsorbed() {
    let s = setup();
    staked_with_held_yield(&s);
    s.pocket.set_coverable(&30);

    // Still epoch 0, nothing vested: 300 + 1_000 pulled, 30 from the
    // pockets, 70 unabsorbed.
    correct_vault_mint(&s, 1_400, 3);

    assert_eq!(s.plusd.balance(&s.vault_addr), 0);
    assert_eq!(s.minter.pending_yield(), 0);
    assert_eq!(s.minter.unabsorbed_total(), 70);
}

#[test]
fn a_loss_shrinks_every_booking_held_by_the_same_share() {
    let s = setup();
    staked_with_held_yield(&s);
    // 100 booked in epoch 1 (after releasing the 30 vested): 370 held.
    at_epoch(&s, 1, 3 * DAY);
    s.minter
        .record_income(&s.mint_caller, &100, &0, &h(&s.env, 3));
    expense(&s, 185, 4);

    // Half of each is left: 150 vesting (15 of it vested), 50 accruing.
    assert_eq!(
        s.minter.yield_schedule(),
        YieldSchedule {
            epoch: 1,
            accruing: 50,
            vesting: 150,
            released: 15,
            accruing_booked: 100,
            vesting_booked: 300,
        }
    );
    assert_eq!(s.plusd.balance(&s.vault_addr), 1_030);
    at_epoch(&s, 2, 0);
    assert_eq!(s.minter.release_yield(), 135);
    at_epoch(&s, 3, 0);
    assert_eq!(s.minter.release_yield(), 50);
    assert_eq!(s.plusd.balance(&s.vault_addr), 1_215);
}

/// Half of a booking taken back after a loss took half of each: half of
/// what the loss left of it (25) is burned, and the 25 the loss took of it
/// is taken again, from all the yield still held.
#[test]
fn cancel_yield_after_a_loss_burns_its_share_of_what_the_loss_left() {
    let s = setup();
    staked_with_held_yield(&s);
    at_epoch(&s, 1, 3 * DAY);
    s.minter
        .record_income(&s.mint_caller, &100, &0, &h(&s.env, 3));
    expense(&s, 185, 4);

    ops(&s, "cancel_yield", cancel_yield_args(&s, 50, 1, 5));

    // 25 + 135 held, less the 25 absorbed: each shrunk by 135 / 160.
    assert_eq!(
        s.minter.yield_schedule(),
        YieldSchedule {
            epoch: 1,
            accruing: 21,
            vesting: 126,
            released: 12,
            accruing_booked: 50,
            vesting_booked: 300,
        }
    );
    assert_eq!(s.minter.pending_yield(), 135);
    assert_eq!(s.plusd.balance(&s.vault_addr), 1_030);
}

#[test]
fn release_for_carve_out_releases_the_carve_outs_share_of_the_held_yield() {
    let s = setup();
    staked_with_held_yield(&s);
    at_epoch(&s, 1, YIELD_EPOCH / 2);
    // Only sPLUSD may ask.
    assert_eq!(
        s.minter
            .try_release_for_carve_out(&s.registry.address, &920)
            .err(),
        err(MinterError::Unauthorized)
    );

    // 920 is four fifths of the 1_000 and the 150 vested: 120 of the 150
    // held goes in with the 150.
    assert_eq!(s.minter.release_for_carve_out(&s.vault_addr, &920), 270);
    assert_eq!(s.plusd.balance(&s.vault_addr), 1_270);
    assert_eq!(s.minter.pending_yield(), 30);

    // All of the vault takes all of it, paused or not.
    ops(&s, "pause", vec![&s.env, s.ops.clone().into_val(&s.env)]);
    assert_eq!(s.minter.release_for_carve_out(&s.vault_addr, &1_270), 30);
    assert_eq!(s.plusd.balance(&s.vault_addr), 1_300);
    assert_eq!(s.minter.pending_yield(), 0);
}

/// A mistaken income a loss took, then cancelled: what it covered of the
/// loss comes back on the vault, and past it is unabsorbed.
#[test]
fn cancel_yield_after_a_loss_took_the_yield_takes_it_from_the_vault() {
    let s = setup();
    wire_in_lp(&s, 1_000, 1);
    s.minter
        .record_income(&s.mint_caller, &700, &0, &h(&s.env, 2));
    // The 700 takes 700 of the 1_200, the vault the other 500.
    correct_vault_mint(&s, 1_200, 3);
    assert_eq!(s.plusd.balance(&s.vault_addr), 500);
    assert_eq!(s.minter.pending_yield(), 0);

    // Without the 700, the 1_000 staked leaves 200 of the loss unabsorbed.
    ops(&s, "cancel_yield", cancel_yield_args(&s, 700, 0, 4));
    assert_eq!(s.plusd.balance(&s.vault_addr), 0);
    assert_eq!(s.minter.unabsorbed_total(), 200);
    // Nothing more was booked in epoch 0.
    assert_eq!(
        ops_err(&s, "cancel_yield", cancel_yield_args(&s, 1, 0, 5)),
        err(MinterError::ExceedsBookedYield)
    );
}

/// As above, with real yield booked in the same epoch after the loss.
#[test]
fn cancel_yield_after_a_loss_with_later_yield_booked_in_the_epoch() {
    let s = setup();
    wire_in_lp(&s, 1_000, 1);
    s.env.ledger().set_timestamp(10 * DAY);
    s.minter
        .record_income(&s.mint_caller, &300, &0, &h(&s.env, 2));
    s.env.ledger().set_timestamp(20 * DAY);
    correct_vault_mint(&s, 1_200, 3);
    assert_eq!(s.plusd.balance(&s.vault_addr), 100);
    // A real 200, booked after the loss: it vests over epoch 1 with what
    // the loss left of the 300 (nothing).
    s.env.ledger().set_timestamp(25 * DAY);
    s.minter
        .record_income(&s.mint_caller, &200, &0, &h(&s.env, 4));

    // Half way through epoch 1 the 300 turns out a mistake. Every amount
    // booked in epoch 0 counts as having lost the same share: 60 of the 100
    // held is burned, and the other 240 is absorbed, the last 40 held first.
    at_epoch(&s, 1, YIELD_EPOCH / 2);
    ops(&s, "cancel_yield", cancel_yield_args(&s, 300, 0, 5));

    // Either way the real 1_000 and 200 took the 1_200 loss in full.
    assert_eq!(s.plusd.balance(&s.vault_addr), 0);
    assert_eq!(s.minter.pending_yield(), 0);
    assert_eq!(s.plusd.balance(&s.minter.address), 0);
    assert_eq!(s.minter.unabsorbed_total(), 0);
    // Only the real 200 is left to take back from epoch 0.
    assert_eq!(
        ops_err(&s, "cancel_yield", cancel_yield_args(&s, 201, 0, 6)),
        err(MinterError::ExceedsBookedYield)
    );
}

/// A reversal after a loss took part of the interest: the interest never
/// was, so the part of the loss it took falls on the vault.
#[test]
fn reverse_repay_after_a_loss_took_part_of_its_interest() {
    let s = setup();
    let loan_id = loan_ready_to_repay(&s);
    // Bank cash for the expense and the reversal both.
    wire_in_lp(&s, 30_000_000, 6);
    let vault_before = s.plusd.balance(&s.vault_addr);
    let repayment_id = s.minter.repay(
        &s.mint_caller,
        &loan_id,
        &repayment_without_fees(),
        &0,
        &h(&s.env, 3),
        &0,
    );
    // 30M of the 50M of interest held takes a 30M loss.
    expense(&s, 30_000_000, 4);
    assert_eq!(s.plusd.balance(&s.vault_addr), vault_before);
    assert_eq!(s.minter.pending_yield(), 20_000_000);

    ops(
        &s,
        "reverse_repay",
        vec![
            &s.env,
            loan_id.into_val(&s.env),
            repayment_id.into_val(&s.env),
            h(&s.env, 5).into_val(&s.env),
        ],
    );

    // The 20M held is burned; the 30M the loss took comes from the vault.
    assert_eq!(s.plusd.balance(&s.vault_addr), vault_before - 30_000_000);
    assert_eq!(s.minter.pending_yield(), 0);
    assert_eq!(s.plusd.balance(&s.minter.address), 0);
    assert_eq!(s.minter.unabsorbed_total(), 0);
}

/// Owner-gated calls run inside `AccessManager::execute`, so the yield they
/// release on the way must not go back through it (Soroban forbids
/// re-entry): each works with yield due.
#[test]
fn owner_calls_release_due_yield_inside_the_manager() {
    let s = setup();
    wire_in_lp(&s, 1_000, 1);
    let wire_id = escrow(&s, 100, 2);
    let lp = new_lp(&s);
    let ramp_id = open_ramp(&s, RampDirection::BankToUsdc, 200, 3);
    // Vests at 100 a day over epoch 1.
    s.minter
        .record_income(&s.mint_caller, &3_000, &0, &h(&s.env, 4));

    let e = &s.env;
    let calls = [
        (
            "record_expense",
            vec![e, 40i128.into_val(e), 0u64.into_val(e), h(e, 5).into_val(e)],
        ),
        (
            "correct_vault_mint",
            vec![e, 50i128.into_val(e), h(e, 6).into_val(e)],
        ),
        // A loss of 50.
        (
            "close_ramp",
            vec![
                e,
                ramp_id.into_val(e),
                150i128.into_val(e),
                h(e, 7).into_val(e),
            ],
        ),
        (
            "assign_wire_in",
            vec![e, wire_id.into_val(e), lp.into_val(e)],
        ),
    ];
    let vault = || s.plusd.balance(&s.vault_addr);
    for (i, (function, args)) in calls.into_iter().enumerate() {
        at_epoch(&s, 1, (i as u64 + 1) * 3 * DAY);
        let due = s.minter.releasable_yield();
        assert!(due > 0, "{function}");
        let before = vault();
        ops(&s, function, args);
        assert_eq!(s.minter.releasable_yield(), 0, "{function}");
        // Each loss came out of the yield still held: the vault gained what
        // vested, and lost nothing.
        assert!(vault() >= before + due, "{function}");
    }

    // 1_000 + 3_000 of yield, - 40 - 50 - 50 absorbed, + 100 staked.
    assert_eq!(vault(), 2_268);
    assert_eq!(s.minter.pending_yield(), 1_692);
    assert_eq!(s.plusd.balance(&s.minter.address), 1_692);
}

// ################## VIEWS / PAUSE ##################

#[test]
fn total_assets_sums_custody_bank_flight_and_outstanding() {
    let s = setup();
    wire_in_lp(&s, 1_000, 1);
    let custodian = fund_custody(&s, 300);
    let loan_id = draw_loan(&s);
    ops(
        &s,
        "disburse",
        vec![
            &s.env,
            loan_id.into_val(&s.env),
            200i128.into_val(&s.env),
            0u64.into_val(&s.env),
            h(&s.env, 2).into_val(&s.env),
        ],
    );
    open_ramp(&s, RampDirection::BankToUsdc, 100, 3);

    let pool = s.minter.pool_state();
    assert_eq!(pool.custody, vec![&s.env, (custodian, 300)]);
    assert!(!pool.read_failed);
    // bank 700, in flight 100, outstanding 200, custody 300.
    assert_eq!(
        (
            pool.bank_cash,
            pool.in_flight,
            pool.outstanding_total,
            pool.total_assets
        ),
        (700, 100, 200, 1_300)
    );
    assert_eq!(s.minter.total_assets(), 1_300);
    s.minter.snapshot();
}

#[test]
fn paused_minter_blocks_intake_but_not_reversals() {
    let s = setup();
    let id = escrow(&s, 500, 1);
    ops(&s, "pause", vec![&s.env, s.ops.clone().into_val(&s.env)]);

    assert_eq!(
        s.minter
            .try_record_wire_in(&s.mint_caller, &s.minter.address, &1, &0, &h(&s.env, 2)),
        Err(Ok(PausableError::EnforcedPause.into()))
    );
    assert_eq!(
        s.minter
            .try_record_income(&s.mint_caller, &1, &0, &h(&s.env, 3)),
        Err(Ok(PausableError::EnforcedPause.into()))
    );
    assert_eq!(
        s.minter.try_release_yield(),
        Err(Ok(PausableError::EnforcedPause.into()))
    );
    assert_eq!(
        s.minter.try_stake_fee(&0, &0),
        Err(Ok(PausableError::EnforcedPause.into()))
    );
    ops(
        &s,
        "return_wire_in",
        vec![&s.env, id.into_val(&s.env), h(&s.env, 4).into_val(&s.env)],
    );
    assert_eq!(s.minter.bank_cash(), 0);
}
