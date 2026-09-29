//! Access-manager governance: each protocol contract is governed by the
//! access-manager through its own dedicated role covering all of that contract's
//! privileged methods. Every role is granted to two accounts — one immediate
//! (zero delay) and one delayed — and the tests assert the resulting access
//! matrix, plus the immediate/scheduled execution paths.
//!
//! Two integration patterns exist and behave differently under delay:
//! - Relayed: privileged methods are owner-gated with the access-manager as
//!   owner, so calls go through `AccessManager::execute` and support scheduling
//!   (deposit-manager, withdrawal-queue, loan-registry, the staked-pipeline-usd
//!   vault, and the minter's `set_treasury`).
//! - Self-checking: the contract calls `can_call` itself and requires
//!   `immediate`, so a delayed holder has no schedule path (the minter's
//!   `record_wire_in` / `record_income` / `repay`).

use access_manager::{AccessManager, AccessManagerClient, AccessManagerError};
use deposit_manager::{
    DepositManager, DepositManagerClient, DepositManagerConfig, RateLimitConfig,
};
use loan_registry::{LoanRegistry, LoanRegistryClient};
use minter::{Minter, MinterClient, MinterError, RateLimitConfig as MinterRateLimitConfig};
use staked_pipeline_usd::{StakedPipelineUSD, StakedPipelineUSDClient};
use withdrawal_queue::{WithdrawalQueue, WithdrawalQueueClient};

use soroban_sdk::{
    testutils::{Address as _, Ledger as _},
    vec, Address, BytesN, Env, IntoVal, String, Symbol, Val, Vec,
};

use crate::constants::{EXECUTION_DELAY, MIN_DEPOSIT, SHIFT, TX_LIMIT, WINDOW, WINDOW_LIMIT};

/// A contract governed by the access-manager: its dedicated role over its full
/// privileged-method list, plus the two accounts holding that role.
struct RoleSetup {
    target: Address,
    methods: Vec<Symbol>,
    immediate: Address,
    delayed: Address,
}

struct Setup<'a> {
    env: Env,
    access_manager: AccessManagerClient<'a>,
    deposit_manager: DepositManagerClient<'a>,
    withdrawal_queue: WithdrawalQueueClient<'a>,
    loan_registry: LoanRegistryClient<'a>,
    minter: MinterClient<'a>,
    vault: StakedPipelineUSDClient<'a>,
    deposit_manager_role_setup: RoleSetup,
    withdrawal_queue_role_setup: RoleSetup,
    loan_registry_role_setup: RoleSetup,
    minter_role_setup: RoleSetup,
    vault_role_setup: RoleSetup,
}

fn into_symbol(env: &Env, name: &str) -> Symbol {
    Symbol::new(env, name)
}

fn into_args<T: IntoVal<Env, Val> + Clone>(env: &Env, values: &[T]) -> Vec<Val> {
    Vec::from_iter(env, values.iter().map(|value| value.clone().into_val(env)))
}

/// Gives `target` a dedicated `role_name` over `methods`, then grants it to a
/// fresh immediate (zero-delay) and delayed account.
fn setup_role(
    env: &Env,
    access_manager: &AccessManagerClient,
    admin: &Address,
    target: &Address,
    role_name: &str,
    methods: Vec<Symbol>,
) -> RoleSetup {
    let role = Symbol::new(env, role_name);
    access_manager.set_target_function_role(target, &methods, &role, admin);

    let immediate = Address::generate(env);
    let delayed = Address::generate(env);
    access_manager.grant_role(&role, &immediate, &0u64, admin);
    access_manager.grant_role(&role, &delayed, &EXECUTION_DELAY, admin);

    RoleSetup {
        target: target.clone(),
        methods,
        immediate,
        delayed,
    }
}

fn setup<'a>() -> Setup<'a> {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let access_manager =
        AccessManagerClient::new(&env, &env.register(AccessManager, (admin.clone(),)));

    let token_admin = Address::generate(&env);
    let usdc = env
        .register_stellar_asset_contract_v2(token_admin.clone())
        .address();
    let plusd = env
        .register_stellar_asset_contract_v2(token_admin)
        .address();
    let custodian = Address::generate(&env);
    let verifier = BytesN::from_array(&env, &[0u8; 32]);

    let deposit_manager = DepositManagerClient::new(
        &env,
        &env.register(
            DepositManager,
            (
                access_manager.address.clone(),
                DepositManagerConfig {
                    asset: usdc.clone(),
                    share: plusd.clone(),
                    custodian: custodian.clone(),
                    verifier: verifier.clone(),
                    min_deposit: MIN_DEPOSIT,
                },
                RateLimitConfig {
                    tx_limit: TX_LIMIT,
                    window_limit: WINDOW_LIMIT,
                    window: WINDOW,
                    shift: SHIFT,
                },
            ),
        ),
    );

    let withdrawal_queue = WithdrawalQueueClient::new(
        &env,
        &env.register(
            WithdrawalQueue,
            (
                access_manager.address.clone(),
                usdc,
                plusd.clone(),
                custodian,
                verifier,
            ),
        ),
    );

    let loan_registry = LoanRegistryClient::new(
        &env,
        &env.register(
            LoanRegistry,
            (
                access_manager.address.clone(),
                String::from_str(&env, "LR"),
                String::from_str(&env, "LR"),
            ),
        ),
    );

    // The vault is access-manager-owned (governed below) and also a construction
    // dependency of the minter.
    let vault = StakedPipelineUSDClient::new(
        &env,
        &env.register(
            StakedPipelineUSD,
            (
                access_manager.address.clone(),
                String::from_str(&env, "V"),
                String::from_str(&env, "V"),
                plusd,
                0u32,
            ),
        ),
    );
    let minter = MinterClient::new(
        &env,
        &env.register(
            Minter,
            (
                access_manager.address.clone(),
                vault.address.clone(),
                loan_registry.address.clone(),
                Address::generate(&env),
                Address::generate(&env),
                Address::generate(&env),
                Address::generate(&env),
                MinterRateLimitConfig {
                    tx_limit: 1_000_000_000_000,
                    window_limit: 10_000_000_000_000,
                    window: 86_400,
                    shift: 0,
                },
            ),
        ),
    );

    let deposit_manager_role_setup = setup_role(
        &env,
        &access_manager,
        &admin,
        &deposit_manager.address,
        "deposit_manager_role",
        vec![
            &env,
            into_symbol(&env, "set_custodian"),
            into_symbol(&env, "set_min_deposit"),
            into_symbol(&env, "increase_tx_limit"),
            into_symbol(&env, "decrease_tx_limit"),
            into_symbol(&env, "increase_window_limit"),
            into_symbol(&env, "decrease_window_limit"),
            into_symbol(&env, "set_verifier"),
            into_symbol(&env, "pause"),
            into_symbol(&env, "unpause"),
            into_symbol(&env, "upgrade"),
        ],
    );
    let withdrawal_queue_role_setup = setup_role(
        &env,
        &access_manager,
        &admin,
        &withdrawal_queue.address,
        "withdrawal_queue_role",
        vec![
            &env,
            into_symbol(&env, "set_custodian"),
            into_symbol(&env, "set_rate"),
            into_symbol(&env, "set_verifier"),
            into_symbol(&env, "pause"),
            into_symbol(&env, "unpause"),
            into_symbol(&env, "upgrade"),
        ],
    );
    let loan_registry_role_setup = setup_role(
        &env,
        &access_manager,
        &admin,
        &loan_registry.address,
        "loan_registry_role",
        vec![
            &env,
            into_symbol(&env, "draw_loan"),
            into_symbol(&env, "update_mutable"),
            into_symbol(&env, "rollover"),
            into_symbol(&env, "amend_economics"),
            into_symbol(&env, "set_default"),
            into_symbol(&env, "close_loan"),
            into_symbol(&env, "set_minter"),
            into_symbol(&env, "set_capital_wallet"),
            into_symbol(&env, "set_staked_plusd"),
            into_symbol(&env, "set_max_fee_bps"),
            into_symbol(&env, "set_max_residual"),
            into_symbol(&env, "set_pocket"),
            into_symbol(&env, "write_down"),
            into_symbol(&env, "adjust_interest"),
            into_symbol(&env, "cure"),
            into_symbol(&env, "close_defaulted"),
            into_symbol(&env, "pause"),
            into_symbol(&env, "unpause"),
            into_symbol(&env, "upgrade"),
        ],
    );
    let minter_role_setup = setup_role(
        &env,
        &access_manager,
        &admin,
        &minter.address,
        "minter_role",
        vec![
            &env,
            into_symbol(&env, "record_wire_in"),
            into_symbol(&env, "record_income"),
            into_symbol(&env, "repay"),
            into_symbol(&env, "assign_wire_in"),
            into_symbol(&env, "return_wire_in"),
            into_symbol(&env, "disburse"),
            into_symbol(&env, "reverse_disburse"),
            into_symbol(&env, "reverse_repay"),
            into_symbol(&env, "settle_wire_out"),
            into_symbol(&env, "cancel_wire_out"),
            into_symbol(&env, "open_ramp"),
            into_symbol(&env, "close_ramp"),
            into_symbol(&env, "record_expense"),
            into_symbol(&env, "record_correction"),
            into_symbol(&env, "correct_vault_mint"),
            into_symbol(&env, "set_treasury"),
            into_symbol(&env, "set_factory"),
            into_symbol(&env, "set_pocket"),
            into_symbol(&env, "set_custodians"),
            into_symbol(&env, "increase_tx_limit"),
            into_symbol(&env, "decrease_tx_limit"),
            into_symbol(&env, "increase_window_limit"),
            into_symbol(&env, "decrease_window_limit"),
            into_symbol(&env, "pause"),
            into_symbol(&env, "unpause"),
            into_symbol(&env, "upgrade"),
        ],
    );
    let vault_role_setup = setup_role(
        &env,
        &access_manager,
        &admin,
        &vault.address,
        "vault_role",
        vec![
            &env,
            into_symbol(&env, "pause"),
            into_symbol(&env, "unpause"),
            into_symbol(&env, "upgrade"),
        ],
    );

    Setup {
        env: env.clone(),
        access_manager,
        deposit_manager,
        withdrawal_queue,
        loan_registry,
        minter,
        vault,
        deposit_manager_role_setup,
        withdrawal_queue_role_setup,
        loan_registry_role_setup,
        minter_role_setup,
        vault_role_setup,
    }
}

/// The delayed-holder path for a relayed contract: a direct execute is rejected,
/// then a schedule + wait + execute succeeds.
fn schedule_and_execute(s: &Setup, role_setup: &RoleSetup, function: &Symbol, args: &Vec<Val>) {
    assert_eq!(
        s.access_manager
            .try_execute(&role_setup.target, function, args, &role_setup.delayed)
            .err(),
        Some(Ok(AccessManagerError::OperationNotScheduled.into()))
    );

    let now = s.env.ledger().timestamp();
    s.access_manager.schedule(
        &role_setup.target,
        function,
        args,
        &0u64,
        &role_setup.delayed,
    );
    s.env.ledger().set_timestamp(now + EXECUTION_DELAY);
    s.access_manager
        .execute(&role_setup.target, function, args, &role_setup.delayed);
}

#[test]
fn can_call_matrix_per_contract() {
    let s = setup();
    let role_setups = [
        &s.deposit_manager_role_setup,
        &s.withdrawal_queue_role_setup,
        &s.loan_registry_role_setup,
        &s.minter_role_setup,
        &s.vault_role_setup,
    ];

    role_setups.iter().for_each(|setup| {
        setup.methods.iter().for_each(|function| {
            let immediate_caller =
                s.access_manager
                    .can_call(&setup.immediate, &setup.target, &function);
            assert!(immediate_caller.immediate);
            assert_eq!(immediate_caller.delay, 0);

            let delayed_caller =
                s.access_manager
                    .can_call(&setup.delayed, &setup.target, &function);
            assert!(!delayed_caller.immediate);
            assert_eq!(delayed_caller.delay, EXECUTION_DELAY);
        });
    });

    // A holder of one contract's role has no access to the next contract, and a
    // role-less stranger has access to none.
    let stranger = Address::generate(&s.env);
    role_setups
        .iter()
        .zip(role_setups.iter().cycle().skip(1))
        .for_each(|(role_setup_first, role_setup_second)| {
            let cross_access = s.access_manager.can_call(
                &role_setup_first.immediate,
                &role_setup_second.target,
                &role_setup_second.methods.get(0).unwrap(),
            );
            assert!(!cross_access.immediate);
            assert_eq!(cross_access.delay, 0);

            let stranger_access = s.access_manager.can_call(
                &stranger,
                &role_setup_first.target,
                &role_setup_first.methods.get(0).unwrap(),
            );
            assert!(!stranger_access.immediate);
            assert_eq!(stranger_access.delay, 0);
        });
}

#[test]
fn deposit_manager_role_governs_execution() {
    let s = setup();
    let function = into_symbol(&s.env, "set_min_deposit");

    s.access_manager.execute(
        &s.deposit_manager_role_setup.target,
        &function,
        &into_args(&s.env, &[11i128]),
        &s.deposit_manager_role_setup.immediate,
    );
    assert_eq!(s.deposit_manager.min_deposit(), 11);

    schedule_and_execute(
        &s,
        &s.deposit_manager_role_setup,
        &function,
        &into_args(&s.env, &[22i128]),
    );
    assert_eq!(s.deposit_manager.min_deposit(), 22);
}

#[test]
fn withdrawal_queue_role_governs_execution() {
    let s = setup();

    // `set_rate` shuts the queue down permanently once called, so the immediate
    // and delayed paths are each exercised through a distinct governed call.
    let set_rate = into_symbol(&s.env, "set_rate");
    s.access_manager.execute(
        &s.withdrawal_queue_role_setup.target,
        &set_rate,
        &into_args(&s.env, &[100i128]),
        &s.withdrawal_queue_role_setup.immediate,
    );
    assert_eq!(s.withdrawal_queue.rate(), 100);

    let set_custodian = into_symbol(&s.env, "set_custodian");
    let new_custodian = Address::generate(&s.env);
    schedule_and_execute(
        &s,
        &s.withdrawal_queue_role_setup,
        &set_custodian,
        &into_args(&s.env, core::slice::from_ref(&new_custodian)),
    );
    assert_eq!(s.withdrawal_queue.custodian(), new_custodian);
}

#[test]
fn loan_registry_role_governs_execution() {
    let s = setup();
    let function = into_symbol(&s.env, "set_minter");
    let first = Address::generate(&s.env);
    let second = Address::generate(&s.env);

    s.access_manager.execute(
        &s.loan_registry_role_setup.target,
        &function,
        &into_args(&s.env, core::slice::from_ref(&first)),
        &s.loan_registry_role_setup.immediate,
    );
    assert_eq!(s.loan_registry.minter(), first);

    schedule_and_execute(
        &s,
        &s.loan_registry_role_setup,
        &function,
        &into_args(&s.env, core::slice::from_ref(&second)),
    );
    assert_eq!(s.loan_registry.minter(), second);
}

#[test]
fn vault_role_governs_pause() {
    // The vault's `pause`/`unpause` are owner-gated, so they are relayed through
    // `execute` and support scheduling. (`_caller` is ignored by the contract.)
    let s = setup();

    s.access_manager.execute(
        &s.vault_role_setup.target,
        &into_symbol(&s.env, "pause"),
        &into_args(&s.env, core::slice::from_ref(&s.vault_role_setup.immediate)),
        &s.vault_role_setup.immediate,
    );
    assert!(s.vault.paused());

    schedule_and_execute(
        &s,
        &s.vault_role_setup,
        &into_symbol(&s.env, "unpause"),
        &into_args(&s.env, core::slice::from_ref(&s.vault_role_setup.delayed)),
    );
    assert!(!s.vault.paused());
}

#[test]
fn self_checking_direct_calls_block_delayed() {
    let s = setup();
    let delayed = &s.minter_role_setup.delayed;
    let hash = BytesN::from_array(&s.env, &[1u8; 32]);

    // `record_income` / `record_wire_in` / `repay` are self-checked: the
    // contract calls `can_call` and requires `immediate`, so the delayed holder
    // is rejected outright (no schedule path) before any work is attempted.
    assert_eq!(
        s.minter.try_record_income(delayed, &1, &0, &hash),
        Err(Ok(MinterError::Unauthorized.into()))
    );
    assert_eq!(
        s.minter.try_record_wire_in(
            delayed,
            &s.minter.address,
            &1,
            &0,
            &hash,
            &BytesN::from_array(&s.env, &[0u8; 32])
        ),
        Err(Ok(MinterError::Unauthorized.into()))
    );
}
