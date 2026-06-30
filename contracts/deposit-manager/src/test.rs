#![cfg(test)]

use super::*;
use access_manager::{AccessManager, AccessManagerClient};
use ed25519_dalek::{Signer, SigningKey};
use request_queue::RequestQueueError;
use soroban_sdk::{
    symbol_short, testutils::Address as _, testutils::Ledger as _, token::StellarAssetClient,
    Address, BytesN, Env, Symbol,
};
use stellar_contract_utils::pausable::PausableError;

const MAX_DEADLINE: u64 = u64::MAX;
const MIN_DEPOSIT: i128 = 10_000_000_000;
const TX_LIMIT: i128 = 50_000_000_000_000;
const WINDOW_LIMIT: i128 = 100_000_000_000_000;
const WINDOW: u64 = 7 * 24 * 60 * 60;
const SHIFT: u64 = 4 * 24 * 60 * 60;

struct Setup<'a> {
    env: Env,
    access_manager: AccessManagerClient<'a>,
    user: Address,
    custodian: Address,
    asset: StellarAssetClient<'a>,
    share: StellarAssetClient<'a>,
    signing_key: SigningKey,
    deposit_manager: DepositManagerClient<'a>,
}

fn setup<'a>() -> Setup<'a> {
    let env = Env::default();

    let admin = Address::generate(&env);
    let token_admin = Address::generate(&env);
    let deposit_manager_admin = Address::generate(&env);
    let user = Address::generate(&env);
    let custodian = Address::generate(&env);

    let asset_addr = env
        .register_stellar_asset_contract_v2(token_admin.clone())
        .address();
    let share_addr = env
        .register_stellar_asset_contract_v2(token_admin.clone())
        .address();

    let signing_key = SigningKey::from_bytes(&[1u8; 32]);
    let verifier = BytesN::from_array(&env, signing_key.verifying_key().as_bytes());

    let access_manager_addr = env.register(AccessManager, (admin.clone(),));
    let access_manager = AccessManagerClient::new(&env, &access_manager_addr);

    let deposit_manager_config = DepositManagerConfig {
        asset: asset_addr.clone(),
        share: share_addr.clone(),
        custodian: custodian.clone(),
        verifier,
        min_deposit: MIN_DEPOSIT,
    };

    let rate_limit_config = RateLimitConfig {
        tx_limit: TX_LIMIT,
        window_limit: WINDOW_LIMIT,
        window: WINDOW,
        shift: SHIFT,
    };

    let deposit_manager_addr = env.register(
        DepositManager,
        (
            access_manager_addr.clone(),
            deposit_manager_config,
            rate_limit_config,
        ),
    );

    let share = StellarAssetClient::new(&env, &share_addr);

    share.mock_all_auths().set_admin(&access_manager_addr);

    access_manager.mock_all_auths().set_target_function_role(
        &share_addr,
        &soroban_sdk::vec![&env, Symbol::new(&env, "mint")],
        &symbol_short!("minter"),
        &admin,
    );

    access_manager.mock_all_auths().grant_role(
        &symbol_short!("minter"),
        &deposit_manager_addr,
        &0,
        &admin,
    );

    let deposit_manager_accessed_methods = soroban_sdk::vec![
        &env,
        Symbol::new(&env, "pause"),
        Symbol::new(&env, "unpause"),
        Symbol::new(&env, "set_custodian"),
        Symbol::new(&env, "set_min_deposit"),
        Symbol::new(&env, "increase_tx_limit"),
        Symbol::new(&env, "decrease_tx_limit"),
        Symbol::new(&env, "increase_window_limit"),
        Symbol::new(&env, "decrease_window_limit")
    ];

    access_manager.mock_all_auths().set_target_function_role(
        &deposit_manager_addr,
        &deposit_manager_accessed_methods,
        &symbol_short!("dm_admin"),
        &admin,
    );

    access_manager.mock_all_auths().grant_role(
        &symbol_short!("dm_admin"),
        &deposit_manager_admin,
        &0,
        &admin,
    );

    Setup {
        env: env.clone(),
        access_manager,
        user,
        custodian,
        asset: StellarAssetClient::new(&env, &asset_addr),
        share,
        signing_key,
        deposit_manager: DepositManagerClient::new(&env, &deposit_manager_addr),
    }
}

fn valid_configs(env: &Env) -> (DepositManagerConfig, RateLimitConfig) {
    let signing_key = SigningKey::from_bytes(&[1u8; 32]);
    let verifier = BytesN::from_array(env, signing_key.verifying_key().as_bytes());

    let deposit_manager_config = DepositManagerConfig {
        asset: Address::generate(env),
        share: Address::generate(env),
        custodian: Address::generate(env),
        verifier,
        min_deposit: MIN_DEPOSIT,
    };

    let rate_limit_config = RateLimitConfig {
        tx_limit: TX_LIMIT,
        window_limit: WINDOW_LIMIT,
        window: WINDOW,
        shift: SHIFT,
    };

    (deposit_manager_config, rate_limit_config)
}

fn register_deposit_manager(
    env: &Env,
    deposit_manager_config: DepositManagerConfig,
    rate_limit_config: RateLimitConfig,
) {
    let admin = Address::generate(env);
    let access_manager_addr = env.register(AccessManager, (admin,));
    env.register(
        DepositManager,
        (
            access_manager_addr,
            deposit_manager_config,
            rate_limit_config,
        ),
    );
}

#[test]
fn constructor() {
    let s = setup();

    assert_eq!(
        s.deposit_manager.get_owner(),
        Some(s.access_manager.address)
    );
    assert_eq!(s.deposit_manager.asset(), s.asset.address);
    assert_eq!(s.deposit_manager.share(), s.share.address);
    assert_eq!(s.deposit_manager.custodian(), s.custodian);

    assert_eq!(s.deposit_manager.min_deposit(), MIN_DEPOSIT);

    let rate_limit_config = s.deposit_manager.rate_limit_config();
    assert_eq!(rate_limit_config.tx_limit, TX_LIMIT);
    assert_eq!(rate_limit_config.window_limit, WINDOW_LIMIT);
    assert_eq!(rate_limit_config.window, WINDOW);
    assert_eq!(rate_limit_config.shift, SHIFT);
}

#[test]
#[should_panic(expected = "Error(Contract, #5)")]
fn constructor_rejects_zero_window() {
    let env = Env::default();
    let (deposit_manager_config, mut rate_limit_config) = valid_configs(&env);
    rate_limit_config.window = 0;
    register_deposit_manager(&env, deposit_manager_config, rate_limit_config);
}

#[test]
#[should_panic(expected = "Error(Contract, #5)")]
fn constructor_rejects_negative_tx_limit() {
    let env = Env::default();
    let (deposit_manager_config, mut rate_limit_config) = valid_configs(&env);
    rate_limit_config.tx_limit = -1;
    register_deposit_manager(&env, deposit_manager_config, rate_limit_config);
}

#[test]
#[should_panic(expected = "Error(Contract, #5)")]
fn constructor_rejects_non_positive_window_limit() {
    let env = Env::default();
    let (deposit_manager_config, mut rate_limit_config) = valid_configs(&env);
    rate_limit_config.window_limit = 0;
    register_deposit_manager(&env, deposit_manager_config, rate_limit_config);
}

#[test]
#[should_panic(expected = "Error(Contract, #5)")]
fn constructor_rejects_tx_limit_above_window_limit() {
    let env = Env::default();
    let (deposit_manager_config, mut rate_limit_config) = valid_configs(&env);
    rate_limit_config.tx_limit = rate_limit_config.window_limit + 1;
    register_deposit_manager(&env, deposit_manager_config, rate_limit_config);
}

#[test]
#[should_panic(expected = "Error(Contract, #5)")]
fn constructor_rejects_non_positive_min_deposit() {
    let env = Env::default();
    let (mut deposit_manager_config, rate_limit_config) = valid_configs(&env);
    deposit_manager_config.min_deposit = 0;
    register_deposit_manager(&env, deposit_manager_config, rate_limit_config);
}

#[test]
#[should_panic(expected = "Error(Contract, #5)")]
fn constructor_rejects_min_deposit_above_window_limit() {
    let env = Env::default();
    let (mut deposit_manager_config, rate_limit_config) = valid_configs(&env);
    deposit_manager_config.min_deposit = rate_limit_config.window_limit + 1;
    register_deposit_manager(&env, deposit_manager_config, rate_limit_config);
}

#[test]
fn request_deposit() {
    let s = setup();
    let mint_amount = 10 * MIN_DEPOSIT;
    s.asset.mock_all_auths().mint(&s.user, &mint_amount);

    let asset = TokenClient::new(&s.env, &s.asset.address);
    let custodian_asset_balance_before = asset.balance(&s.custodian);
    let user_asset_balance_before = asset.balance(&s.user);

    let next_request_id_before = s.deposit_manager.next_request_id();

    let deposit_amount = 4 * MIN_DEPOSIT;
    let request_id = s
        .deposit_manager
        .mock_all_auths()
        .request_deposit(&s.user, &deposit_amount);

    assert_eq!(request_id, 0);
    assert_eq!(
        s.deposit_manager.next_request_id(),
        next_request_id_before + 1
    );
    assert_eq!(
        asset.balance(&s.custodian),
        custodian_asset_balance_before + deposit_amount
    );
    assert_eq!(
        asset.balance(&s.user),
        user_asset_balance_before - deposit_amount
    );
}

#[test]
fn request_deposit_rejects_below_min_deposit() {
    let s = setup();
    s.asset.mock_all_auths().mint(&s.user, &MIN_DEPOSIT);

    assert_eq!(
        s.deposit_manager
            .mock_all_auths()
            .try_request_deposit(&s.user, &(MIN_DEPOSIT - 1)),
        Err(Ok(DepositManagerError::LessThanMinDeposit.into()))
    );
}

#[test]
fn rate_limit() {
    let s = setup();
    let mint_amount = 10 * TX_LIMIT;
    s.asset.mock_all_auths().mint(&s.user, &mint_amount);

    // A single deposit above the per-tx limit is rejected.
    assert_eq!(
        s.deposit_manager
            .mock_all_auths()
            .try_request_deposit(&s.user, &(TX_LIMIT + 1)),
        Err(Ok(DepositManagerError::ExceedsTxLimit.into()))
    );

    // Deposit up to the window limit, then the next deposit is rejected.
    let deposits_until_window_limit = WINDOW_LIMIT / TX_LIMIT;
    for i in 0..deposits_until_window_limit {
        let request_id = s
            .deposit_manager
            .mock_all_auths()
            .request_deposit(&s.user, &TX_LIMIT);
        assert_eq!(request_id, i as u128);
    }

    assert_eq!(
        s.deposit_manager
            .mock_all_auths()
            .try_request_deposit(&s.user, &TX_LIMIT),
        Err(Ok(DepositManagerError::ExceedsWindowLimit.into()))
    );

    // Shift the ledger time to the start of the next window.
    s.env.ledger().set_timestamp(WINDOW - SHIFT);

    // The window cumulative resets, so a full-tx-limit deposit succeeds again.
    let request_id = s
        .deposit_manager
        .mock_all_auths()
        .request_deposit(&s.user, &TX_LIMIT);
    assert_eq!(request_id, deposits_until_window_limit as u128);
}

#[test]
fn claim_deposit_request() {
    let s = setup();

    let deposit_amount = 3 * MIN_DEPOSIT;
    s.asset.mock_all_auths().mint(&s.user, &deposit_amount);
    let request_id = s
        .deposit_manager
        .mock_all_auths()
        .request_deposit(&s.user, &deposit_amount);

    let share = TokenClient::new(&s.env, &s.share.address);
    let user_share_balance_before = share.balance(&s.user);

    let digest = s
        .deposit_manager
        .digest(&request_id, &s.user, &deposit_amount, &MAX_DEADLINE);
    let signature = s.signing_key.sign(&digest.to_array());
    let sig = BytesN::from_array(&s.env, &signature.to_bytes());

    s.deposit_manager
        .claim_request(&request_id, &sig, &MAX_DEADLINE);

    assert_eq!(
        s.share.balance(&s.user),
        user_share_balance_before + deposit_amount
    );
}

#[test]
fn claim_request_bad_signature_panic() {
    let s = setup();
    let deposit_amount = 3 * MIN_DEPOSIT;
    s.asset.mock_all_auths().mint(&s.user, &deposit_amount);

    let request_id = s
        .deposit_manager
        .mock_all_auths()
        .request_deposit(&s.user, &deposit_amount);

    let digest =
        s.deposit_manager
            .digest(&request_id, &s.user, &(deposit_amount + 1), &MAX_DEADLINE);
    let signature = s.signing_key.sign(&digest.to_array());
    let sig = BytesN::from_array(&s.env, &signature.to_bytes());

    assert!(s
        .deposit_manager
        .try_verify_request(&request_id, &sig, &MAX_DEADLINE)
        .is_err());
    assert!(s
        .deposit_manager
        .try_claim_request(&request_id, &sig, &MAX_DEADLINE)
        .is_err());
}

#[test]
fn claim_request_double_claim_panic() {
    let s = setup();
    let deposit_amount = 3 * MIN_DEPOSIT;
    s.asset.mock_all_auths().mint(&s.user, &deposit_amount);

    let request_id = s
        .deposit_manager
        .mock_all_auths()
        .request_deposit(&s.user, &deposit_amount);

    let digest = s
        .deposit_manager
        .digest(&request_id, &s.user, &deposit_amount, &MAX_DEADLINE);
    let signature = s.signing_key.sign(&digest.to_array());
    let sig = BytesN::from_array(&s.env, &signature.to_bytes());

    assert_eq!(
        s.deposit_manager
            .verify_request(&request_id, &sig, &MAX_DEADLINE),
        digest
    );
    s.deposit_manager
        .claim_request(&request_id, &sig, &MAX_DEADLINE);

    assert_eq!(
        s.deposit_manager
            .try_claim_request(&request_id, &sig, &MAX_DEADLINE),
        Err(Ok(RequestQueueError::AlreadyClaimed.into()))
    );
}

#[test]
fn pauses() {
    let s = setup();
    let deposit_amount = 3 * MIN_DEPOSIT;
    s.asset.mock_all_auths().mint(&s.user, &deposit_amount);

    s.deposit_manager
        .mock_all_auths()
        .pause(&s.access_manager.address);
    assert!(s.deposit_manager.paused());

    assert_eq!(
        s.deposit_manager
            .try_request_deposit(&s.user, &deposit_amount),
        Err(Ok(PausableError::EnforcedPause.into()))
    );

    s.deposit_manager
        .mock_all_auths()
        .unpause(&s.access_manager.address);
    assert!(!s.deposit_manager.paused());

    let request_id = s
        .deposit_manager
        .mock_all_auths()
        .request_deposit(&s.user, &deposit_amount);
    assert_eq!(request_id, 0);
}

#[test]
fn set_custodian() {
    let s = setup();
    let new_custodian = Address::generate(&s.env);

    s.deposit_manager
        .mock_all_auths()
        .set_custodian(&new_custodian);
    assert_eq!(s.deposit_manager.custodian(), new_custodian);
}

#[test]
fn set_min_deposit() {
    let s = setup();
    let new_min_deposit = s.deposit_manager.min_deposit() + 1;

    s.deposit_manager
        .mock_all_auths()
        .set_min_deposit(&new_min_deposit);
    assert_eq!(s.deposit_manager.min_deposit(), new_min_deposit);
}

#[test]
fn set_min_deposit_rejects_negative() {
    let s = setup();

    assert_eq!(
        s.deposit_manager.mock_all_auths().try_set_min_deposit(&-1),
        Err(Ok(DepositManagerError::WrongValue.into()))
    );
}

#[test]
fn increase_tx_limit() {
    let s = setup();
    let new_tx_limit = s.deposit_manager.rate_limit_config().tx_limit + 1;

    s.deposit_manager
        .mock_all_auths()
        .increase_tx_limit(&new_tx_limit);
    assert_eq!(s.deposit_manager.rate_limit_config().tx_limit, new_tx_limit);
}

#[test]
fn increase_tx_limit_rejects_not_greater() {
    let s = setup();
    let tx_limit = s.deposit_manager.rate_limit_config().tx_limit;

    assert_eq!(
        s.deposit_manager
            .mock_all_auths()
            .try_increase_tx_limit(&tx_limit),
        Err(Ok(DepositManagerError::WrongValue.into()))
    );
}

#[test]
fn increase_tx_limit_rejects_above_window_limit() {
    let s = setup();
    let window_limit = s.deposit_manager.rate_limit_config().window_limit;

    assert_eq!(
        s.deposit_manager
            .mock_all_auths()
            .try_increase_tx_limit(&(window_limit + 1)),
        Err(Ok(DepositManagerError::WrongValue.into()))
    );
}

#[test]
fn decrease_tx_limit() {
    let s = setup();
    let new_tx_limit = s.deposit_manager.rate_limit_config().tx_limit - 1;

    s.deposit_manager
        .mock_all_auths()
        .decrease_tx_limit(&new_tx_limit);
    assert_eq!(s.deposit_manager.rate_limit_config().tx_limit, new_tx_limit);
}

#[test]
fn decrease_tx_limit_to_zero_stops_deposits() {
    let s = setup();

    s.deposit_manager.mock_all_auths().decrease_tx_limit(&0);
    assert_eq!(s.deposit_manager.rate_limit_config().tx_limit, 0);

    s.asset.mock_all_auths().mint(&s.user, &MIN_DEPOSIT);
    assert_eq!(
        s.deposit_manager
            .mock_all_auths()
            .try_request_deposit(&s.user, &MIN_DEPOSIT),
        Err(Ok(DepositManagerError::ExceedsTxLimit.into()))
    );
}

#[test]
fn decrease_tx_limit_rejects_not_less() {
    let s = setup();
    let tx_limit = s.deposit_manager.rate_limit_config().tx_limit;

    assert_eq!(
        s.deposit_manager
            .mock_all_auths()
            .try_decrease_tx_limit(&tx_limit),
        Err(Ok(DepositManagerError::WrongValue.into()))
    );
}

#[test]
fn decrease_tx_limit_rejects_negative() {
    let s = setup();

    assert_eq!(
        s.deposit_manager
            .mock_all_auths()
            .try_decrease_tx_limit(&-1),
        Err(Ok(DepositManagerError::WrongValue.into()))
    );
}

#[test]
fn increase_window_limit() {
    let s = setup();
    let new_window_limit = s.deposit_manager.rate_limit_config().window_limit + 1;

    s.deposit_manager
        .mock_all_auths()
        .increase_window_limit(&new_window_limit);
    assert_eq!(
        s.deposit_manager.rate_limit_config().window_limit,
        new_window_limit
    );
}

#[test]
fn increase_window_limit_rejects_not_greater() {
    let s = setup();
    let window_limit = s.deposit_manager.rate_limit_config().window_limit;

    assert_eq!(
        s.deposit_manager
            .mock_all_auths()
            .try_increase_window_limit(&window_limit),
        Err(Ok(DepositManagerError::WrongValue.into()))
    );
}

#[test]
fn decrease_window_limit() {
    let s = setup();
    let new_window_limit = s.deposit_manager.rate_limit_config().window_limit - 1;

    s.deposit_manager
        .mock_all_auths()
        .decrease_window_limit(&new_window_limit);
    assert_eq!(
        s.deposit_manager.rate_limit_config().window_limit,
        new_window_limit
    );
}

#[test]
fn decrease_window_limit_rejects_not_less() {
    let s = setup();
    let window_limit = s.deposit_manager.rate_limit_config().window_limit;

    assert_eq!(
        s.deposit_manager
            .mock_all_auths()
            .try_decrease_window_limit(&window_limit),
        Err(Ok(DepositManagerError::WrongValue.into()))
    );
}

#[test]
fn decrease_window_limit_rejects_below_tx_limit() {
    let s = setup();
    let tx_limit = s.deposit_manager.rate_limit_config().tx_limit;

    assert_eq!(
        s.deposit_manager
            .mock_all_auths()
            .try_decrease_window_limit(&(tx_limit - 1)),
        Err(Ok(DepositManagerError::WrongValue.into()))
    );
}

#[test]
fn only_owner_methods_reject_missing_owner_auth() {
    let s = setup();

    let owner = s.access_manager.address.clone();
    let new_custodian = Address::generate(&s.env);
    let new_verifier = BytesN::from_array(&s.env, &[0u8; 32]);
    let wasm_hash = BytesN::from_array(&s.env, &[0u8; 32]);

    let rate_limit_config = s.deposit_manager.rate_limit_config();
    let tx_limit = rate_limit_config.tx_limit;
    let window_limit = rate_limit_config.window_limit;

    assert!(s.deposit_manager.try_set_custodian(&new_custodian).is_err());
    assert!(s
        .deposit_manager
        .try_set_min_deposit(&(MIN_DEPOSIT + 1))
        .is_err());
    assert!(s
        .deposit_manager
        .try_increase_tx_limit(&(tx_limit + 1))
        .is_err());
    assert!(s
        .deposit_manager
        .try_decrease_tx_limit(&(tx_limit - 1))
        .is_err());
    assert!(s
        .deposit_manager
        .try_increase_window_limit(&(window_limit + 1))
        .is_err());
    assert!(s
        .deposit_manager
        .try_decrease_window_limit(&(window_limit - 1))
        .is_err());
    assert!(s
        .deposit_manager
        .try_set_verifier(&owner, &new_verifier)
        .is_err());
    assert!(s.deposit_manager.try_pause(&owner).is_err());
    assert!(s.deposit_manager.try_unpause(&owner).is_err());
    assert!(s.deposit_manager.try_upgrade(&wasm_hash, &owner).is_err());
}
