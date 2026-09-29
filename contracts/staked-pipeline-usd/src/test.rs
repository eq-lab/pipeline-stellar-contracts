#![cfg(test)]
extern crate std;

use access_manager::AccessManager;
use soroban_sdk::{
    contract, contractimpl, symbol_short,
    testutils::{Address as _, Ledger as _},
    Address, BytesN, Env, MuxedAddress, String,
};
use stellar_contract_utils::pausable::PausableError;
use stellar_tokens::fungible::{Base, FungibleToken};

use super::*;

const ASSET_DECIMALS: u32 = 7;
const DECIMALS_OFFSET: u32 = 6;
const INITIAL_SUPPLY: i128 = 1_000_000 * 10i128.pow(ASSET_DECIMALS);

#[contract]
pub struct PLUsdMock;

#[contractimpl]
impl PLUsdMock {
    pub fn __constructor(e: &Env, admin: Address, initial_supply: i128) {
        Base::set_metadata(
            e,
            ASSET_DECIMALS,
            String::from_str(e, "Pipeline USD"),
            String::from_str(e, "PLUSD"),
        );
        Base::mint(e, &admin, initial_supply);
    }
}

#[contractimpl(contracttrait)]
impl FungibleToken for PLUsdMock {
    type ContractType = Base;
}

fn setup<'a>() -> (
    Env,
    Address,
    Address,
    PLUsdMockClient<'a>,
    StakedPipelineUSDClient<'a>,
) {
    let e = Env::default();
    e.mock_all_auths();

    let access_manager = e.register(AccessManager, (Address::generate(&e),));
    let funder = Address::generate(&e);
    let pl_usd_addr = e.register(PLUsdMock, (funder.clone(), INITIAL_SUPPLY));
    let pl_usd = PLUsdMockClient::new(&e, &pl_usd_addr);

    let vault_addr = e.register(
        StakedPipelineUSD,
        (
            access_manager.clone(),
            String::from_str(&e, "sPLUSD"),
            String::from_str(&e, "PLUSD"),
            pl_usd_addr.clone(),
            DECIMALS_OFFSET,
        ),
    );
    let vault = StakedPipelineUSDClient::new(&e, &vault_addr);

    (e, access_manager, funder, pl_usd, vault)
}

#[test]
fn staked_pl_usd_initialization() {
    let (_e, access_manager, _, pl_usd, staked_pl_usd) = setup();
    assert_eq!(staked_pl_usd.get_owner(), Some(access_manager));
    assert_eq!(staked_pl_usd.query_asset(), pl_usd.address);
    assert_eq!(staked_pl_usd.decimals(), ASSET_DECIMALS + DECIMALS_OFFSET);
    assert_eq!(staked_pl_usd.total_supply(), 0);
    assert_eq!(staked_pl_usd.total_assets(), 0);
}

#[test]
fn deposit_mints_shares() {
    let (e, _owner, funder, pl_usd, staked_pl_usd) = setup();
    let user = Address::generate(&e);
    let amount: i128 = 100 * 10i128.pow(ASSET_DECIMALS);

    pl_usd.transfer(&funder, &user, &amount);
    let shares = staked_pl_usd.deposit(&amount, &user, &user, &user);

    assert_eq!(staked_pl_usd.balance(&user), shares);
    assert_eq!(staked_pl_usd.total_assets(), amount);
    assert_eq!(pl_usd.balance(&user), 0);
    assert_eq!(pl_usd.balance(&staked_pl_usd.address), amount);
}

#[test]
fn withdraw_burns_shares_and_returns_assets() {
    let (e, _owner, funder, pl_usd, staked_pl_usd) = setup();
    let user = Address::generate(&e);
    let amount: i128 = 100 * 10i128.pow(ASSET_DECIMALS);

    pl_usd.transfer(&funder, &user, &amount);
    staked_pl_usd.deposit(&amount, &user, &user, &user);

    let half = amount / 2;
    staked_pl_usd.withdraw(&half, &user, &user, &user);

    assert_eq!(pl_usd.balance(&user), half);
    assert_eq!(staked_pl_usd.total_assets(), amount - half);
}

#[test]
fn constructor_sets_owner() {
    let (_e, owner, _funder, _pl_usd, staked_pl_usd) = setup();
    assert_eq!(staked_pl_usd.get_owner(), Some(owner));
}

#[test]
fn upgrade_requires_owner_auth() {
    let (e, owner, _funder, _pl_usd, staked_pl_usd) = setup();
    let wasm_hash = BytesN::from_array(&e, &[0u8; 32]);

    e.mock_auths(&[]);
    assert!(staked_pl_usd.try_upgrade(&wasm_hash, &owner).is_err());
}

#[test]
fn pause_requires_owner_auth() {
    let (e, owner, _funder, _pl_usd, staked_pl_usd) = setup();
    e.mock_auths(&[]);
    assert!(staked_pl_usd.try_pause(&owner).is_err());
}

#[test]
fn unpause_requires_owner_auth() {
    let (e, owner, _funder, _pl_usd, staked_pl_usd) = setup();
    staked_pl_usd.pause(&owner);

    e.mock_auths(&[]);
    assert!(staked_pl_usd.try_unpause(&owner).is_err());
}

#[test]
fn pause_blocks_mutations_and_unpause_restores_them() {
    let (e, owner, funder, pl_usd, staked_pl_usd) = setup();
    let user = Address::generate(&e);
    let amount: i128 = 100 * 10i128.pow(ASSET_DECIMALS);

    pl_usd.transfer(&funder, &user, &(2 * amount));
    assert!(!staked_pl_usd.paused());

    let shares = staked_pl_usd.deposit(&amount, &user, &user, &user);

    staked_pl_usd.pause(&owner);
    assert!(staked_pl_usd.paused());
    assert_eq!(
        staked_pl_usd.try_deposit(&amount, &user, &user, &user),
        Err(Ok(PausableError::EnforcedPause.into()))
    );
    assert_eq!(
        staked_pl_usd.try_mint(&shares, &user, &user, &user),
        Err(Ok(PausableError::EnforcedPause.into()))
    );
    assert_eq!(
        staked_pl_usd.try_withdraw(&amount, &user, &user, &user),
        Err(Ok(PausableError::EnforcedPause.into()))
    );
    assert_eq!(
        staked_pl_usd.try_redeem(&shares, &user, &user, &user),
        Err(Ok(PausableError::EnforcedPause.into()))
    );

    staked_pl_usd.unpause(&owner);
    assert!(!staked_pl_usd.paused());
    let new_shares = staked_pl_usd.deposit(&amount, &user, &user, &user);
    assert_eq!(staked_pl_usd.balance(&user), shares + new_shares);
}

// ################## HISTORY / REPORTERS ##################

/// Records the `open` call sPLUSD makes on `carve_out`.
#[contract]
pub struct MockPocket;

#[contractimpl]
impl MockPocket {
    pub fn open(e: &Env, loan_id: u32, amount: i128, snapshot_ledger: u32, supply: i128) {
        e.storage().instance().set(
            &symbol_short!("open"),
            &(loan_id, amount, snapshot_ledger, supply),
        );
    }

    pub fn opened(e: &Env) -> Option<(u32, i128, u32, i128)> {
        e.storage().instance().get(&symbol_short!("open"))
    }
}

struct Reported<'a> {
    e: Env,
    owner: Address,
    funder: Address,
    pl_usd: PLUsdMockClient<'a>,
    vault: StakedPipelineUSDClient<'a>,
    loan_registry: Address,
    minter: Address,
    pocket: MockPocketClient<'a>,
}

fn setup_reported<'a>() -> Reported<'a> {
    let (e, owner, funder, pl_usd, vault) = setup();
    let loan_registry = Address::generate(&e);
    let minter = Address::generate(&e);
    let pocket = MockPocketClient::new(&e, &e.register(MockPocket, ()));
    vault.set_reporters(&loan_registry, &minter, &pocket.address);
    e.ledger().set_sequence_number(100);
    Reported {
        e,
        owner,
        funder,
        pl_usd,
        vault,
        loan_registry,
        minter,
        pocket,
    }
}

/// Funds a fresh LP and deposits `amount` for it. Returns the LP.
fn staker(r: &Reported, amount: i128) -> Address {
    let lp = Address::generate(&r.e);
    r.pl_usd.transfer(&r.funder, &lp, &amount);
    r.vault.deposit(&amount, &lp, &lp, &lp);
    lp
}

const UNIT: i128 = 10i128.pow(ASSET_DECIMALS);

#[test]
fn balance_history_follows_deposits_transfers_and_withdrawals() {
    let r = setup_reported();
    let lp = staker(&r, 100 * UNIT); // ledger 100
    let shares = r.vault.balance(&lp);
    let other = Address::generate(&r.e);

    r.e.ledger().set_sequence_number(110);
    r.vault
        .transfer(&lp, MuxedAddress::from(other.clone()), &(shares / 4));
    r.e.ledger().set_sequence_number(120);
    r.vault.redeem(&(shares / 4), &lp, &lp, &lp);

    assert_eq!(r.vault.balance_at(&lp, &99), 0);
    assert_eq!(r.vault.balance_at(&lp, &100), shares);
    assert_eq!(r.vault.balance_at(&lp, &109), shares);
    assert_eq!(r.vault.balance_at(&lp, &110), shares - shares / 4);
    assert_eq!(r.vault.balance_at(&lp, &120), shares / 2);
    assert_eq!(r.vault.balance_at(&lp, &1_000), shares / 2);
    assert_eq!(r.vault.balance_at(&other, &109), 0);
    assert_eq!(r.vault.balance_at(&other, &110), shares / 4);

    assert_eq!(r.vault.total_supply_at(&99), 0);
    assert_eq!(r.vault.total_supply_at(&110), shares);
    assert_eq!(r.vault.total_supply_at(&120), shares - shares / 4);
}

#[test]
fn several_changes_in_one_ledger_keep_the_last_balance() {
    let r = setup_reported();
    let lp = staker(&r, 100 * UNIT);
    r.pl_usd.transfer(&r.funder, &lp, &(50 * UNIT));
    r.vault.deposit(&(50 * UNIT), &lp, &lp, &lp);

    assert_eq!(r.vault.balance_at(&lp, &100), r.vault.balance(&lp));
    assert_eq!(r.vault.balance_at(&lp, &99), 0);
}

#[test]
fn balances_from_before_the_upgrade_read_back() {
    let r = setup_reported();
    // Shares minted without checkpoints, as they were before this upgrade.
    let legacy = Address::generate(&r.e);
    let untouched = Address::generate(&r.e);
    r.e.as_contract(&r.vault.address, || {
        Base::mint(&r.e, &legacy, 1_000);
        Base::mint(&r.e, &untouched, 500);
    });

    r.e.ledger().set_sequence_number(200);
    r.vault
        .transfer(&legacy, MuxedAddress::from(untouched.clone()), &400);

    assert_eq!(r.vault.balance_at(&legacy, &150), 1_000);
    assert_eq!(r.vault.balance_at(&legacy, &200), 600);
    assert_eq!(r.vault.balance_at(&untouched, &150), 500);
    assert_eq!(r.vault.balance_at(&untouched, &200), 900);
    assert_eq!(r.vault.total_supply_at(&150), 1_500);

    // A holder never touched since the upgrade reads its current balance.
    let dormant = Address::generate(&r.e);
    r.e.as_contract(&r.vault.address, || Base::mint(&r.e, &dormant, 77));
    assert_eq!(r.vault.balance_at(&dormant, &150), 77);
}

#[test]
fn carve_out_moves_plusd_to_the_pocket_and_snapshots_this_ledger() {
    let r = setup_reported();
    let lp = staker(&r, 100 * UNIT);
    r.e.ledger().set_sequence_number(150);
    r.vault.pause(&r.owner);

    let moved = r.vault.carve_out(&r.loan_registry, &7, &(30 * UNIT));

    assert_eq!(moved, 30 * UNIT);
    assert_eq!(r.pl_usd.balance(&r.pocket.address), 30 * UNIT);
    assert_eq!(r.vault.total_assets(), 70 * UNIT);
    assert_eq!(
        r.pocket.opened(),
        Some((7, 30 * UNIT, 150, r.vault.total_supply()))
    );
    assert_eq!(r.vault.balance_at(&lp, &150), r.vault.balance(&lp));
}

#[test]
fn carve_out_moves_at_most_what_the_vault_holds() {
    let r = setup_reported();
    staker(&r, 10 * UNIT);
    let moved = r.vault.carve_out(&r.loan_registry, &1, &(25 * UNIT));
    assert_eq!(moved, 10 * UNIT);
    // Staked earlier in the carve-out ledger: in the snapshot.
    assert_eq!(
        r.pocket.opened(),
        Some((1, 10 * UNIT, 100, r.vault.total_supply()))
    );
}

#[test]
fn share_balances_are_frozen_for_the_rest_of_the_carve_out_ledger() {
    let r = setup_reported();
    let lp = staker(&r, 100 * UNIT);
    let other = Address::generate(&r.e);
    r.e.ledger().set_sequence_number(150);

    // Exiting before the carve-out in the same ledger is fine: pre-carve NAV,
    // and out of the snapshot.
    r.vault.redeem(&(r.vault.balance(&lp) / 10), &lp, &lp, &lp);
    let at_snapshot = r.vault.balance(&lp);
    r.vault.carve_out(&r.loan_registry, &7, &(30 * UNIT));
    assert_eq!(r.vault.balance_at(&lp, &150), at_snapshot);

    let frozen = Some(Ok(StakedPlusdError::CarveOutLedger.into()));
    assert_eq!(r.vault.try_redeem(&UNIT, &lp, &lp, &lp).err(), frozen);
    assert_eq!(r.vault.try_withdraw(&UNIT, &lp, &lp, &lp).err(), frozen);
    assert_eq!(
        r.vault
            .try_transfer(&lp, MuxedAddress::from(other.clone()), &UNIT)
            .err(),
        frozen
    );
    assert_eq!(r.vault.try_burn_shares(&r.minter, &lp, &UNIT).err(), frozen);
    r.pl_usd.transfer(&r.funder, &other, &UNIT);
    assert_eq!(
        r.vault.try_deposit(&UNIT, &other, &other, &other).err(),
        frozen
    );
    // Another loan can still default in the same ledger.
    r.vault.carve_out(&r.loan_registry, &8, &UNIT);

    r.e.ledger().set_sequence_number(151);
    r.vault.redeem(&UNIT, &lp, &lp, &lp);
    assert_eq!(r.vault.balance_at(&lp, &150), at_snapshot);
    assert_eq!(r.vault.balance(&lp), at_snapshot - UNIT);
}

#[test]
fn pull_sends_to_the_minter_and_works_while_paused() {
    let r = setup_reported();
    staker(&r, 10 * UNIT);
    r.vault.pause(&r.owner);

    assert_eq!(r.vault.pull(&r.minter, &(4 * UNIT)), 4 * UNIT);
    assert_eq!(r.vault.pull(&r.minter, &(20 * UNIT)), 6 * UNIT);
    assert_eq!(r.pl_usd.balance(&r.minter), 10 * UNIT);
    assert_eq!(r.vault.total_assets(), 0);
}

#[test]
fn burn_shares_burns_and_sends_their_plusd_to_the_minter() {
    let r = setup_reported();
    let lp = staker(&r, 100 * UNIT);
    let shares = r.vault.balance(&lp);
    r.e.ledger().set_sequence_number(130);
    r.vault.pause(&r.owner);

    let assets = r.vault.burn_shares(&r.minter, &lp, &(shares / 2));

    assert_eq!(assets, 50 * UNIT);
    assert_eq!(r.vault.balance(&lp), shares - shares / 2);
    assert_eq!(r.pl_usd.balance(&r.minter), 50 * UNIT);
    assert_eq!(r.vault.balance_at(&lp, &129), shares);
    assert_eq!(r.vault.balance_at(&lp, &130), shares - shares / 2);
    assert_eq!(r.vault.total_supply_at(&130), shares - shares / 2);
}

#[test]
fn reporter_functions_reject_other_callers() {
    let r = setup_reported();
    let lp = staker(&r, 10 * UNIT);
    let err = Err(Ok(StakedPlusdError::Unauthorized.into()));

    assert_eq!(r.vault.try_carve_out(&r.minter, &0, &1), err);
    assert_eq!(r.vault.try_pull(&r.loan_registry, &1), err);
    assert_eq!(r.vault.try_burn_shares(&lp, &lp, &1), err);
}

#[test]
fn reporter_functions_refused_until_configured() {
    let (e, _owner, _funder, _pl_usd, vault) = setup();
    let caller = Address::generate(&e);
    let err = Err(Ok(StakedPlusdError::NotConfigured.into()));

    assert_eq!(vault.try_carve_out(&caller, &0, &1), err);
    assert_eq!(vault.try_pull(&caller, &1), err);
    assert_eq!(vault.try_burn_shares(&caller, &caller, &1), err);
}

#[test]
fn set_reporters_requires_owner_auth() {
    let (e, _owner, _funder, _pl_usd, vault) = setup();
    let a = Address::generate(&e);
    e.mock_auths(&[]);
    assert!(vault.try_set_reporters(&a, &a, &a).is_err());
}
