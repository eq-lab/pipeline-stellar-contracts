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
//!   vault, and the yield-minter's `set_treasury`).
//! - Self-checking: the contract calls `can_call` itself and requires
//!   `immediate`, so a delayed holder has no schedule path (the yield-minter's
//!   `mint_yield`).

use access_manager::{AccessManager, AccessManagerClient, AccessManagerError};
use deposit_manager::{
    DepositManager, DepositManagerClient, DepositManagerConfig, RateLimitConfig,
};
use loan_registry::{LoanRegistry, LoanRegistryClient};
use staked_pipeline_usd::{StakedPipelineUSD, StakedPipelineUSDClient};
use withdrawal_queue::{WithdrawalQueue, WithdrawalQueueClient};
use yield_minter::{YieldMinter, YieldMinterClient, YieldMinterError};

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
    yield_minter: YieldMinterClient<'a>,
    vault: StakedPipelineUSDClient<'a>,
    deposit_manager_role_setup: RoleSetup,
    withdrawal_queue_role_setup: RoleSetup,
    loan_registry_role_setup: RoleSetup,
    yield_minter_role_setup: RoleSetup,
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
    // dependency of the yield-minter.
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
    let yield_minter = YieldMinterClient::new(
        &env,
        &env.register(
            YieldMinter,
            (
                access_manager.address.clone(),
                vault.address.clone(),
                loan_registry.address.clone(),
                Address::generate(&env),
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
            into_symbol(&env, "provision"),
            into_symbol(&env, "write_down"),
            into_symbol(&env, "adjust_interest"),
            into_symbol(&env, "cure"),
            into_symbol(&env, "close_defaulted"),
            into_symbol(&env, "pause"),
            into_symbol(&env, "unpause"),
            into_symbol(&env, "upgrade"),
        ],
    );
    let yield_minter_role_setup = setup_role(
        &env,
        &access_manager,
        &admin,
        &yield_minter.address,
        "yield_minter_role",
        vec![
            &env,
            into_symbol(&env, "mint_yield"),
            into_symbol(&env, "set_treasury"),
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
        yield_minter,
        vault,
        deposit_manager_role_setup,
        withdrawal_queue_role_setup,
        loan_registry_role_setup,
        yield_minter_role_setup,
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
        &s.yield_minter_role_setup,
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
        &into_args(&s.env, &[new_custodian.clone()]),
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
fn self_checking_mint_yield_blocks_delayed() {
    let s = setup();

    // `mint_yield` is self-checked: the contract calls `can_call` and requires
    // `immediate`, so the delayed holder is rejected outright (no schedule path)
    // before any repayment work is attempted.
    assert_eq!(
        s.yield_minter
            .try_mint_yield(&s.yield_minter_role_setup.delayed, &0, &0),
        Err(Ok(YieldMinterError::Unauthorized.into()))
    );
}
