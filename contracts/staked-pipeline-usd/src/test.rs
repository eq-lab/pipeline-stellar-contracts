#![cfg(test)]
extern crate std;

use std::collections::{BTreeMap, BTreeSet};

use access_manager::AccessManager;
use soroban_sdk::{
    contract, contractimpl, symbol_short,
    testutils::{
        Address as _, AuthorizedFunction, AuthorizedInvocation, Events as _, Ledger as _, MockAuth,
        MockAuthInvoke,
    },
    token::TokenClient,
    xdr::{LedgerEntry, LedgerKey, ScVal},
    Address, BytesN, Env, IntoVal, MuxedAddress, String, Symbol,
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

/// Stands in for the minter's `release_yield`: moves into the vault the
/// PLUSD `vest` marked as vested yield, and counts the calls. Its
/// `release_for_carve_out` also moves what `hold` marked for it (how much of
/// the held yield a carve-out takes is the minter's to test). Other PLUSD it
/// holds (e.g. from `pull`) stays put.
#[contract]
pub struct MockMinter;

#[contractimpl]
impl MockMinter {
    pub fn __constructor(e: &Env, plusd: Address, vault: Address) {
        e.storage().instance().set(&symbol_short!("plusd"), &plusd);
        e.storage().instance().set(&symbol_short!("vault"), &vault);
    }

    /// Marks `amount` of the PLUSD this contract holds as vested yield.
    pub fn vest(e: &Env, amount: i128) {
        let store = e.storage().instance();
        let due: i128 = store.get(&symbol_short!("due")).unwrap_or(0);
        store.set(&symbol_short!("due"), &(due + amount));
    }

    /// Makes `release_yield` fail as the paused minter's does.
    pub fn set_paused(e: &Env, paused: bool) {
        e.storage()
            .instance()
            .set(&symbol_short!("paused"), &paused);
    }

    pub fn release_yield(e: &Env) -> i128 {
        let store = e.storage().instance();
        if store.get(&symbol_short!("paused")).unwrap_or(false) {
            panic_with_error!(e, PausableError::EnforcedPause);
        }
        let calls: u32 = store.get(&symbol_short!("calls")).unwrap_or(0);
        store.set(&symbol_short!("calls"), &(calls + 1));

        let due: i128 = store.get(&symbol_short!("due")).unwrap_or(0);
        if due > 0 {
            let plusd: Address = store.get(&symbol_short!("plusd")).unwrap();
            let vault: Address = store.get(&symbol_short!("vault")).unwrap();
            let this = e.current_contract_address();
            TokenClient::new(e, &plusd).transfer(&this, &vault, &due);
            store.set(&symbol_short!("due"), &0i128);
        }
        due
    }

    /// What `release_yield` would move into the vault now. Works while
    /// paused, as the minter's view does.
    pub fn releasable_yield(e: &Env) -> i128 {
        e.storage()
            .instance()
            .get(&symbol_short!("due"))
            .unwrap_or(0)
    }

    pub fn calls(e: &Env) -> u32 {
        e.storage()
            .instance()
            .get(&symbol_short!("calls"))
            .unwrap_or(0)
    }

    /// Marks `amount` of the PLUSD this contract holds as yield not vested,
    /// for the next `release_for_carve_out` to move.
    pub fn hold(e: &Env, amount: i128) {
        let store = e.storage().instance();
        let held: i128 = store.get(&symbol_short!("held")).unwrap_or(0);
        store.set(&symbol_short!("held"), &(held + amount));
    }

    /// Moves the vested yield and what `hold` marked. Ignores `set_paused`,
    /// as the minter's works while paused. Records `amount`.
    pub fn release_for_carve_out(e: &Env, caller: Address, amount: i128) -> i128 {
        let store = e.storage().instance();
        let plusd: Address = store.get(&symbol_short!("plusd")).unwrap();
        let vault: Address = store.get(&symbol_short!("vault")).unwrap();
        assert_eq!(caller, vault);
        caller.require_auth();
        store.set(&symbol_short!("carve"), &amount);

        let due: i128 = store.get(&symbol_short!("due")).unwrap_or(0);
        let held: i128 = store.get(&symbol_short!("held")).unwrap_or(0);
        store.set(&symbol_short!("due"), &0i128);
        store.set(&symbol_short!("held"), &0i128);
        TokenClient::new(e, &plusd).transfer(&e.current_contract_address(), &vault, &(due + held));
        due + held
    }

    /// The `amount` of the last `release_for_carve_out`.
    pub fn carve_requested(e: &Env) -> Option<i128> {
        e.storage().instance().get(&symbol_short!("carve"))
    }
}

/// The environment, the vault's owner, the holder of the PLUSD supply, PLUSD
/// and the vault.
type Fixture<'a> = (
    Env,
    Address,
    Address,
    PLUsdMockClient<'a>,
    StakedPipelineUSDClient<'a>,
);

/// A vault with reporters set: a generated loan registry, a `MockMinter`
/// and a `MockPocket`.
fn setup<'a>() -> Fixture<'a> {
    let (e, owner, funder, pl_usd, vault) = setup_unconfigured();
    let minter = e.register(MockMinter, (pl_usd.address.clone(), vault.address.clone()));
    let pocket = e.register(MockPocket, ());
    vault.set_reporters(&Address::generate(&e), &minter, &pocket);
    (e, owner, funder, pl_usd, vault)
}

fn setup_unconfigured<'a>() -> Fixture<'a> {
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
        staked_pl_usd.try_mint_with_max(&shares, &amount, &user, &user, &user),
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

// ################## SNAPSHOTS / REPORTERS ##################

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
    let reporters = vault.reporters();
    let pocket = MockPocketClient::new(&e, &reporters.pocket);
    e.ledger().set_sequence_number(100);
    Reported {
        e,
        owner,
        funder,
        pl_usd,
        vault,
        loan_registry: reporters.loan_registry,
        minter: reporters.minter,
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

/// The shares `plusd` PLUSD buys at a price of 1: 10^offset per unit.
fn shares_at_par(plusd: i128) -> i128 {
    plusd * 10i128.pow(DECIMALS_OFFSET)
}

/// Carves out an empty pocket for `loan_id` at `ledger`.
fn carve_at(r: &Reported, ledger: u32, loan_id: u32) {
    r.e.ledger().set_sequence_number(ledger);
    r.vault.carve_out(&r.loan_registry, &loan_id, &0);
}

/// `holder`'s stored snapshots, as `(carve, balance)`.
fn snapshots_of(r: &Reported, holder: &Address) -> std::vec::Vec<(u32, i128)> {
    r.e.as_contract(&r.vault.address, || {
        r.e.storage()
            .persistent()
            .get::<_, soroban_sdk::Vec<storage::Snapshot>>(&storage::DataKey::HolderSnapshots(
                holder.clone(),
            ))
            .map(|v| v.iter().map(|s| (s.carve_out, s.balance)).collect())
            .unwrap_or_default()
    })
}

#[test]
fn balance_at_reads_the_balance_at_each_carve_out() {
    let r = setup_reported();
    let lp = staker(&r, 100 * UNIT); // ledger 100
    let shares = r.vault.balance(&lp);
    let other = Address::generate(&r.e);

    carve_at(&r, 110, 1);
    r.e.ledger().set_sequence_number(120);
    r.vault
        .transfer(&lp, MuxedAddress::from(other.clone()), &(shares / 4));
    carve_at(&r, 130, 2);
    r.e.ledger().set_sequence_number(140);
    r.vault.redeem(&(shares / 4), &lp, &lp, &lp);
    carve_at(&r, 150, 3);
    // `other` moves next only after carve-out 3.
    r.e.ledger().set_sequence_number(160);
    r.vault
        .transfer(&other, MuxedAddress::from(lp.clone()), &(shares / 8));

    assert_eq!(r.vault.balance_at(&lp, &110), shares);
    assert_eq!(r.vault.balance_at(&lp, &130), shares - shares / 4);
    assert_eq!(r.vault.balance_at(&lp, &150), shares / 2);
    assert_eq!(r.vault.balance_at(&other, &110), 0);
    // Unchanged from carve-out 2 to 3: read from carve-out 3's snapshot.
    assert_eq!(r.vault.balance_at(&other, &130), shares / 4);
    assert_eq!(r.vault.balance_at(&other, &150), shares / 4);
}

#[test]
fn only_the_first_change_after_a_carve_out_is_snapshotted() {
    let r = setup_reported();
    let lp = staker(&r, 100 * UNIT);
    let at_carve = r.vault.balance(&lp);
    carve_at(&r, 110, 1);

    r.e.ledger().set_sequence_number(120);
    r.pl_usd.transfer(&r.funder, &lp, &(50 * UNIT));
    r.vault.deposit(&(50 * UNIT), &lp, &lp, &lp);
    r.e.ledger().set_sequence_number(125);
    r.vault.redeem(&UNIT, &lp, &lp, &lp);

    assert_eq!(snapshots_of(&r, &lp), std::vec![(1, at_carve)]);
    assert_eq!(r.vault.balance_at(&lp, &110), at_carve);
}

#[test]
fn nothing_is_snapshotted_before_the_first_carve_out() {
    let r = setup_reported();
    let lp = staker(&r, 100 * UNIT);
    let other = Address::generate(&r.e);
    r.e.ledger().set_sequence_number(110);
    r.vault
        .transfer(&lp, MuxedAddress::from(other.clone()), &UNIT);

    assert_eq!(snapshots_of(&r, &lp), std::vec![]);
    assert_eq!(snapshots_of(&r, &other), std::vec![]);
}

#[test]
fn a_holder_that_has_not_moved_since_a_carve_out_reads_its_current_balance() {
    let r = setup_reported();
    // Shares minted outside `tracked`, as by a build before snapshots.
    let mover = Address::generate(&r.e);
    let receiver = Address::generate(&r.e);
    let dormant = Address::generate(&r.e);
    r.e.as_contract(&r.vault.address, || {
        Base::mint(&r.e, &mover, 1_000);
        Base::mint(&r.e, &receiver, 500);
        Base::mint(&r.e, &dormant, 77);
    });
    carve_at(&r, 150, 1);
    assert_eq!(r.vault.balance_at(&mover, &150), 1_000);

    r.e.ledger().set_sequence_number(200);
    r.vault
        .transfer(&mover, MuxedAddress::from(receiver.clone()), &400);

    assert_eq!(r.vault.balance_at(&mover, &150), 1_000);
    assert_eq!(r.vault.balance_at(&receiver, &150), 500);
    assert_eq!(r.vault.balance_at(&dormant, &150), 77);
}

#[test]
fn balance_at_refuses_a_ledger_without_a_carve_out() {
    let r = setup_reported();
    let lp = staker(&r, 100 * UNIT);
    let err = Err(Ok(StakedPlusdError::NotCarveOutLedger.into()));
    assert_eq!(r.vault.try_balance_at(&lp, &100), err);

    carve_at(&r, 110, 1);
    assert_eq!(r.vault.try_balance_at(&lp, &109), err);
    assert_eq!(r.vault.try_balance_at(&lp, &111), err);
    assert_eq!(r.vault.balance_at(&lp, &110), r.vault.balance(&lp));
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
fn carve_out_with_no_shares_moves_nothing() {
    // Every LP has left, but the vault still holds PLUSD (here a transfer;
    // in practice dust, or yield vesting in after the last exit). Nobody
    // would own the pocket: the PLUSD stays and the pocket opens empty.
    let r = setup_reported();
    let lp = staker(&r, 10 * UNIT);
    r.vault.redeem(&r.vault.balance(&lp), &lp, &lp, &lp);
    r.pl_usd.transfer(&r.funder, &r.vault.address, &(3 * UNIT));
    assert_eq!(r.vault.total_supply(), 0);

    // Nor is the minter asked to release: with nobody to own it, the
    // yield it holds would go to whoever stakes next.
    hold(&r, 5 * UNIT);
    assert_eq!(r.vault.carve_out(&r.loan_registry, &7, &(25 * UNIT)), 0);
    assert_eq!(r.pl_usd.balance(&r.pocket.address), 0);
    assert_eq!(r.vault.total_assets(), 3 * UNIT);
    assert_eq!(r.pocket.opened(), Some((7, 0, 100, 0)));
    let minter = MockMinterClient::new(&r.e, &r.minter);
    assert_eq!(minter.carve_requested(), None);
    assert_eq!(r.pl_usd.balance(&r.minter), 5 * UNIT);
}

/// The minter is asked for the carve-out's `amount` before the vault
/// moves anything: the 14 is more than the 10 staked, and all of it moves.
#[test]
fn carve_out_moves_what_the_minter_releases_for_it() {
    let r = setup_reported();
    staker(&r, 10 * UNIT);
    vest(&r, 2 * UNIT);
    hold(&r, 3 * UNIT);

    let moved = r.vault.carve_out(&r.loan_registry, &7, &(14 * UNIT));

    let minter = MockMinterClient::new(&r.e, &r.minter);
    assert_eq!(minter.carve_requested(), Some(14 * UNIT));
    assert_eq!(moved, 14 * UNIT);
    assert_eq!(r.pl_usd.balance(&r.pocket.address), 14 * UNIT);
    assert_eq!(r.vault.total_assets(), UNIT);
    assert_eq!(r.pl_usd.balance(&r.minter), 0);
}

#[test]
fn carve_out_has_the_yield_released_with_the_minter_paused() {
    let r = setup_reported();
    staker(&r, 10 * UNIT);
    vest(&r, 2 * UNIT);
    hold(&r, 5 * UNIT);
    MockMinterClient::new(&r.e, &r.minter).set_paused(&true);

    let moved = r.vault.carve_out(&r.loan_registry, &7, &(25 * UNIT));

    assert_eq!(moved, 17 * UNIT);
    assert_eq!(r.pl_usd.balance(&r.pocket.address), 17 * UNIT);
    assert_eq!(r.vault.total_assets(), 0);
    assert_eq!(r.pl_usd.balance(&r.minter), 0);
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

    // Refused before the minter is reached: even a paused minter, whose
    // release would fail, doesn't change the error.
    let minter = MockMinterClient::new(&r.e, &r.minter);
    minter.set_paused(&true);
    let frozen = Some(Ok(StakedPlusdError::CarveOutLedger.into()));
    assert_eq!(r.vault.try_redeem(&UNIT, &lp, &lp, &lp).err(), frozen);
    assert_eq!(r.vault.try_withdraw(&UNIT, &lp, &lp, &lp).err(), frozen);
    assert_eq!(
        r.vault
            .try_transfer(&lp, MuxedAddress::from(other.clone()), &UNIT)
            .err(),
        frozen
    );
    r.pl_usd.transfer(&r.funder, &other, &UNIT);
    assert_eq!(
        r.vault.try_deposit(&UNIT, &other, &other, &other).err(),
        frozen
    );
    assert_eq!(
        r.vault
            .try_mint_with_max(&UNIT, &UNIT, &other, &other, &other)
            .err(),
        frozen
    );
    // Another loan can still default in the same ledger, with the minter
    // paused.
    r.vault.carve_out(&r.loan_registry, &8, &UNIT);

    minter.set_paused(&false);
    r.e.ledger().set_sequence_number(151);
    r.vault.redeem(&UNIT, &lp, &lp, &lp);
    assert_eq!(r.vault.balance_at(&lp, &150), at_snapshot);
    assert_eq!(r.vault.balance(&lp), at_snapshot - UNIT);
}

/// Every ledger entry, by key.
fn ledger_entries(e: &Env) -> BTreeMap<LedgerKey, LedgerEntry> {
    e.to_ledger_snapshot()
        .ledger_entries
        .into_iter()
        .map(|(key, (entry, _))| (*key, *entry))
        .collect()
}

/// Whether `key` is an auth nonce (random per signature).
fn is_nonce(key: &LedgerKey) -> bool {
    matches!(key, LedgerKey::ContractData(data) if matches!(data.key, ScVal::LedgerKeyNonce(_)))
}

/// The keys whose entry `after` adds or changes relative to `before`, less
/// auth nonces.
fn written_keys(
    before: &BTreeMap<LedgerKey, LedgerEntry>,
    after: &BTreeMap<LedgerKey, LedgerEntry>,
) -> BTreeSet<LedgerKey> {
    after
        .iter()
        .filter(|(key, entry)| before.get(*key) != Some(*entry) && !is_nonce(key))
        .map(|(key, _)| key.clone())
        .collect()
}

#[derive(Clone, Copy, Debug)]
enum Payment {
    /// `transfer(w, a)`.
    Transfer,
    /// `redeem` of `w`'s shares, paying `a` the PLUSD.
    Redeem,
}

/// What a payment from `w` at ledger 113 does after a carve-out at ledger
/// 105: the keys whose value it changes, and its footprint as recorded by
/// the host, `(entries, entries written)`, where a write of an unchanged
/// value counts. With `other_moves_first`, someone sends one share at ledger
/// 111, between the payment's simulation and its apply, to a holder whose
/// shares the payment moves: the recipient `a` for a transfer, `w` for a
/// redeem.
fn payment_effects(payment: Payment, other_moves_first: bool) -> (BTreeSet<LedgerKey>, (u32, u32)) {
    let r = setup_reported();
    let w = staker(&r, 1_000 * UNIT);
    let a = staker(&r, 10 * UNIT);
    let other = staker(&r, UNIT);
    carve_at(&r, 105, 1);

    if other_moves_first {
        r.e.ledger().set_sequence_number(111);
        let target = match payment {
            Payment::Transfer => &a,
            Payment::Redeem => &w,
        };
        r.vault
            .transfer(&other, MuxedAddress::from(target.clone()), &1);
    }

    r.e.ledger().set_sequence_number(113);
    let amount = r.vault.balance(&w) * 2 / 5;
    let before = ledger_entries(&r.e);
    match payment {
        Payment::Transfer => r.vault.transfer(&w, MuxedAddress::from(a.clone()), &amount),
        Payment::Redeem => {
            r.vault.redeem(&amount, &a, &w, &w);
        }
    }
    let used = r.e.cost_estimate().resources();
    (
        written_keys(&before, &ledger_entries(&r.e)),
        (
            used.memory_read_entries + used.disk_read_entries,
            used.write_entries,
        ),
    )
}

/// A prepared transaction can touch only the keys its simulation found. A
/// share move by anyone between the simulation and the apply must not make
/// the payment write a key, or touch more keys, than it would without it,
/// or the payment fails, and its signed auth entry can be run again later.
#[test]
fn a_share_move_by_someone_else_adds_no_key_to_a_payment() {
    for payment in [Payment::Transfer, Payment::Redeem] {
        let (keys, footprint) = payment_effects(payment, false);
        let (keys_after_move, footprint_after_move) = payment_effects(payment, true);
        let new_keys: std::vec::Vec<_> = keys_after_move.difference(&keys).collect();
        assert!(new_keys.is_empty(), "{payment:?}: new keys {new_keys:?}");
        assert!(
            footprint_after_move.0 <= footprint.0 && footprint_after_move.1 <= footprint.1,
            "{payment:?}: footprint {footprint_after_move:?} exceeds {footprint:?}"
        );
    }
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
fn reporter_functions_reject_other_callers() {
    let r = setup_reported();
    let err = Err(Ok(StakedPlusdError::Unauthorized.into()));

    assert_eq!(r.vault.try_carve_out(&r.minter, &0, &1), err);
    assert_eq!(r.vault.try_pull(&r.loan_registry, &1), err);
}

#[test]
fn reporter_functions_and_vault_entries_refused_until_configured() {
    let (e, _owner, _funder, _pl_usd, vault) = setup_unconfigured();
    let caller = Address::generate(&e);
    let err = Err(Ok(StakedPlusdError::NotConfigured.into()));

    assert_eq!(vault.try_carve_out(&caller, &0, &1), err);
    assert_eq!(vault.try_pull(&caller, &1), err);
    // No minter to release the vested yield through: no price.
    assert_eq!(vault.try_deposit(&1, &caller, &caller, &caller), err);
    assert_eq!(vault.try_mint(&1, &caller, &caller, &caller), err);
    assert_eq!(
        vault.try_mint_with_max(&1, &1, &caller, &caller, &caller),
        err
    );
    assert_eq!(vault.try_withdraw(&1, &caller, &caller, &caller), err);
    assert_eq!(vault.try_redeem(&1, &caller, &caller, &caller), err);
}

#[test]
fn set_reporters_requires_owner_auth() {
    let (e, _owner, _funder, _pl_usd, vault) = setup_unconfigured();
    let a = Address::generate(&e);
    e.mock_auths(&[]);
    assert!(vault.try_set_reporters(&a, &a, &a).is_err());
}

// ################## VESTED YIELD ##################

/// Gives the minter `amount` of PLUSD vested and not released yet.
fn vest(r: &Reported, amount: i128) {
    r.pl_usd.transfer(&r.funder, &r.minter, &amount);
    MockMinterClient::new(&r.e, &r.minter).vest(&amount);
}

/// Gives the minter `amount` of PLUSD held for the vault, not vested yet.
fn hold(r: &Reported, amount: i128) {
    r.pl_usd.transfer(&r.funder, &r.minter, &amount);
    MockMinterClient::new(&r.e, &r.minter).hold(&amount);
}

/// `actual` is `expected` rounded down by at most one unit (the vault's
/// virtual offset rounds payouts down).
fn assert_rounded_down(actual: i128, expected: i128) {
    assert!(
        (0..=1).contains(&(expected - actual)),
        "{actual} is not {expected} rounded down"
    );
}

#[test]
fn the_first_deposit_into_a_vault_with_no_shares_takes_what_it_holds() {
    // Every LP left, then yield vested in: nobody owns it. The next deposit
    // is priced at 10^offset shares per unit, so it takes it, instead of the
    // virtual shares keeping it and inflating the share price.
    let r = setup_reported();
    let lp = staker(&r, 10 * UNIT);
    r.vault.redeem(&r.vault.balance(&lp), &lp, &lp, &lp);
    vest(&r, 4 * UNIT);
    MockMinterClient::new(&r.e, &r.minter).release_yield();
    assert_eq!(
        (r.vault.total_supply(), r.vault.total_assets()),
        (0, 4 * UNIT)
    );

    let per_unit = 10i128.pow(DECIMALS_OFFSET);
    assert_eq!(
        r.vault.preview_deposit(&(100 * UNIT)),
        100 * UNIT * per_unit
    );
    assert_eq!(r.vault.convert_to_shares(&UNIT), UNIT * per_unit);
    assert_eq!(r.vault.convert_to_assets(&(UNIT * per_unit + 1)), UNIT);
    assert_eq!(r.vault.preview_mint(&(UNIT * per_unit + 1)), UNIT + 1);
    // Negative amounts fail with OZ's errors, as they do with shares out.
    assert_eq!(
        r.vault.try_preview_deposit(&-1),
        Err(Ok(VaultTokenError::VaultInvalidAssetsAmount.into()))
    );
    assert_eq!(
        r.vault.try_preview_mint(&-1),
        Err(Ok(VaultTokenError::VaultInvalidSharesAmount.into()))
    );

    let b = staker(&r, 100 * UNIT);
    assert_eq!(r.vault.balance(&b), 100 * UNIT * per_unit);
    assert_rounded_down(r.vault.convert_to_assets(&r.vault.balance(&b)), 104 * UNIT);
    // Later deposits are priced as usual.
    let c = staker(&r, 5 * UNIT);
    assert_rounded_down(r.vault.convert_to_assets(&r.vault.balance(&c)), 5 * UNIT);
}

#[test]
fn mint_into_a_vault_with_no_shares_takes_what_it_holds() {
    let r = setup_reported();
    r.pl_usd.transfer(&r.funder, &r.vault.address, &(4 * UNIT));
    let per_unit = 10i128.pow(DECIMALS_OFFSET);

    let lp = Address::generate(&r.e);
    r.pl_usd.transfer(&r.funder, &lp, &(10 * UNIT));
    assert_eq!(
        r.vault.mint(&(10 * UNIT * per_unit), &lp, &lp, &lp),
        10 * UNIT
    );
    assert_rounded_down(r.vault.convert_to_assets(&r.vault.balance(&lp)), 14 * UNIT);
}

#[test]
fn a_deposit_too_small_for_a_share_is_refused() {
    let r = setup_reported();
    let err = Err(Ok(StakedPlusdError::ZeroShares.into()));
    let lp = Address::generate(&r.e);
    r.pl_usd.transfer(&r.funder, &lp, &UNIT);
    assert_eq!(r.vault.try_deposit(&0, &lp, &lp, &lp), err);

    // One unit staked, then 10 PLUSD sent in: a share costs ~50 units.
    r.vault.deposit(&1, &lp, &lp, &lp);
    r.pl_usd.transfer(&r.funder, &r.vault.address, &(10 * UNIT));
    assert_eq!(r.vault.preview_deposit(&1), 0);
    assert_eq!(r.vault.try_deposit(&1, &lp, &lp, &lp), err);
    assert!(r.vault.deposit(&100, &lp, &lp, &lp) > 0);
}

#[test]
fn a_mint_of_no_shares_is_refused() {
    let r = setup_reported();
    let lp = Address::generate(&r.e);
    assert_eq!(
        r.vault.try_mint(&0, &lp, &lp, &lp),
        Err(Ok(StakedPlusdError::ZeroShares.into()))
    );
    assert_eq!(
        r.vault.try_mint_with_max(&0, &0, &lp, &lp, &lp),
        Err(Ok(StakedPlusdError::ZeroShares.into()))
    );
}

#[test]
fn deposit_release_redeem_takes_no_vested_yield() {
    let r = setup_reported();
    let minter = MockMinterClient::new(&r.e, &r.minter);
    let holder = staker(&r, 1_000 * UNIT);
    vest(&r, 6 * UNIT);

    let lp = Address::generate(&r.e);
    r.pl_usd.transfer(&r.funder, &lp, &(1_000 * UNIT));
    let shares = r.vault.deposit(&(1_000 * UNIT), &lp, &lp, &lp);
    // The deposit released first, so it was priced with the vested yield.
    assert_eq!(r.vault.total_assets(), 2_006 * UNIT);
    assert_eq!(minter.release_yield(), 0);
    let out = r.vault.redeem(&shares, &lp, &lp, &lp);

    assert_rounded_down(out, 1_000 * UNIT);
    let holder_value = r.vault.convert_to_assets(&r.vault.balance(&holder));
    assert_rounded_down(holder_value, 1_006 * UNIT);
}

#[test]
fn exit_without_a_release_still_gets_the_vested_yield() {
    let r = setup_reported();
    let a = staker(&r, 500 * UNIT);
    staker(&r, 500 * UNIT);
    vest(&r, 87 * UNIT);

    let out = r.vault.redeem(&r.vault.balance(&a), &a, &a, &a);

    assert_rounded_down(out, 500 * UNIT + 87 * UNIT / 2);
}

#[test]
fn every_entry_and_exit_releases_first() {
    let r = setup_reported();
    let minter = MockMinterClient::new(&r.e, &r.minter);
    let lp = staker(&r, 100 * UNIT);
    r.pl_usd.transfer(&r.funder, &lp, &(100 * UNIT));
    assert_eq!(minter.calls(), 1);

    vest(&r, UNIT);
    r.vault.mint(&UNIT, &lp, &lp, &lp);
    assert_eq!((minter.calls(), r.pl_usd.balance(&r.minter)), (2, 0));

    vest(&r, UNIT);
    r.vault.withdraw(&UNIT, &lp, &lp, &lp);
    assert_eq!((minter.calls(), r.pl_usd.balance(&r.minter)), (3, 0));

    vest(&r, UNIT);
    r.vault.redeem(&UNIT, &lp, &lp, &lp);
    assert_eq!((minter.calls(), r.pl_usd.balance(&r.minter)), (4, 0));

    vest(&r, UNIT);
    r.vault.deposit(&UNIT, &lp, &lp, &lp);
    assert_eq!((minter.calls(), r.pl_usd.balance(&r.minter)), (5, 0));
}

#[test]
fn the_minter_staking_is_not_called_back() {
    let r = setup_reported();
    let minter = MockMinterClient::new(&r.e, &r.minter);
    let lp = Address::generate(&r.e);
    r.pl_usd.transfer(&r.funder, &r.minter, &(10 * UNIT));

    // As `stake_for` does: the minter is `from` and `operator`.
    let shares = r.vault.deposit(&(10 * UNIT), &lp, &r.minter, &r.minter);

    assert_eq!(minter.calls(), 0);
    assert_eq!(r.vault.balance(&lp), shares);
    assert_eq!(r.vault.total_assets(), 10 * UNIT);
}

/// The attacker signs the call, naming the minter as `operator` (and `from`)
/// to skip the release; `deposit` refuses without the minter's own auth. With
/// it, the same call goes through: see `the_minter_staking_is_not_called_back`.
///
/// Asserted through the panic rather than `try_deposit`: across the call
/// boundary `try_` reports the auth failure as `Error(Context,
/// InvalidAction)`, the same code a re-entry gives.
#[test]
#[should_panic(expected = "Error(Auth, InvalidAction)")]
fn skipping_the_release_as_the_minter_needs_the_minter_s_auth() {
    let r = setup_reported();
    let attacker = Address::generate(&r.e);
    let amount = 10 * UNIT;
    r.pl_usd.transfer(&r.funder, &r.minter, &amount);

    r.e.mock_auths(&[MockAuth {
        address: &attacker,
        invoke: &MockAuthInvoke {
            contract: &r.vault.address,
            fn_name: "deposit",
            args: (amount, attacker.clone(), r.minter.clone(), r.minter.clone()).into_val(&r.e),
            sub_invokes: &[],
        },
    }]);
    r.vault.deposit(&amount, &attacker, &r.minter, &r.minter);
}

// ################## VIEWS WITH UNRELEASED YIELD ##################

/// `holder` staked 1,000 PLUSD, and 30 PLUSD vested in the minter since,
/// not released yet. `lp` holds 2,000 PLUSD.
fn with_unreleased_yield<'a>() -> (Reported<'a>, Address, Address) {
    let r = setup_reported();
    let holder = staker(&r, 1_000 * UNIT);
    vest(&r, 30 * UNIT);
    let lp = Address::generate(&r.e);
    r.pl_usd.transfer(&r.funder, &lp, &(2_000 * UNIT));
    (r, holder, lp)
}

#[test]
fn views_price_with_the_yield_the_call_would_release() {
    let (r, holder, _) = with_unreleased_yield();
    let minter = MockMinterClient::new(&r.e, &r.minter);
    let shares = r.vault.balance(&holder);

    assert_eq!(r.pl_usd.balance(&r.vault.address), 1_000 * UNIT);
    assert_eq!(r.vault.total_assets(), 1_030 * UNIT);
    assert_rounded_down(r.vault.convert_to_assets(&shares), 1_030 * UNIT);
    assert_rounded_down(r.vault.max_withdraw(&holder), 1_030 * UNIT);
    assert_eq!(
        r.vault.preview_redeem(&shares),
        r.vault.convert_to_assets(&shares)
    );
    assert_eq!(
        r.vault.preview_deposit(&(103 * UNIT)),
        r.vault.convert_to_shares(&(103 * UNIT))
    );
    // Reading them released nothing.
    assert_eq!((minter.calls(), minter.releasable_yield()), (1, 30 * UNIT));
}

#[test]
fn preview_deposit_and_preview_mint_match_the_call() {
    let (r, _, lp) = with_unreleased_yield();

    let quoted = r.vault.preview_deposit(&(100 * UNIT));
    assert_eq!(r.vault.deposit(&(100 * UNIT), &lp, &lp, &lp), quoted);

    vest(&r, 30 * UNIT);
    let shares = shares_at_par(100 * UNIT);
    let cost = r.vault.preview_mint(&shares);
    let before = r.pl_usd.balance(&lp);
    assert_eq!(r.vault.mint(&shares, &lp, &lp, &lp), cost);
    assert_eq!(r.pl_usd.balance(&lp), before - cost);
}

#[test]
fn preview_redeem_preview_withdraw_and_max_withdraw_match_the_call() {
    let (r, holder, _) = with_unreleased_yield();

    let half = r.vault.balance(&holder) / 2;
    let quoted = r.vault.preview_redeem(&half);
    assert_eq!(r.vault.redeem(&half, &holder, &holder, &holder), quoted);

    vest(&r, 30 * UNIT);
    let quoted = r.vault.preview_withdraw(&(100 * UNIT));
    assert_eq!(
        r.vault.withdraw(&(100 * UNIT), &holder, &holder, &holder),
        quoted
    );

    vest(&r, 30 * UNIT);
    let max = r.vault.max_withdraw(&holder);
    let before = r.pl_usd.balance(&holder);
    r.vault.withdraw(&max, &holder, &holder, &holder);
    assert_eq!(r.pl_usd.balance(&holder), before + max);
    assert_eq!(
        r.vault.try_withdraw(&1, &holder, &holder, &holder),
        Err(Ok(VaultTokenError::VaultExceededMaxWithdraw.into()))
    );
}

#[test]
fn views_price_with_what_the_vault_holds_before_set_reporters() {
    let (_e, _owner, funder, pl_usd, vault) = setup_unconfigured();
    pl_usd.transfer(&funder, &vault.address, &(5 * UNIT));
    let per_unit = 10i128.pow(DECIMALS_OFFSET);

    assert_eq!(vault.total_assets(), 5 * UNIT);
    assert_eq!(vault.preview_deposit(&UNIT), UNIT * per_unit);
    assert_eq!(vault.preview_mint(&(UNIT * per_unit)), UNIT);
}

// ################## MINT WITH MAX ##################

/// The tree a signer authorizes for `mint_with_max(call)`: the call itself,
/// and the PLUSD `payment` (function and arguments) the vault makes for it.
fn mint_with_max_auth(
    r: &Reported,
    call: impl IntoVal<Env, soroban_sdk::Vec<soroban_sdk::Val>>,
    payment: (&str, impl IntoVal<Env, soroban_sdk::Vec<soroban_sdk::Val>>),
) -> AuthorizedInvocation {
    let contract_call =
        |contract: &Address, name: &str, args: soroban_sdk::Vec<soroban_sdk::Val>| {
            AuthorizedFunction::Contract((contract.clone(), Symbol::new(&r.e, name), args))
        };
    AuthorizedInvocation {
        function: contract_call(&r.vault.address, "mint_with_max", call.into_val(&r.e)),
        sub_invocations: std::vec![AuthorizedInvocation {
            function: contract_call(&r.pl_usd.address, payment.0, payment.1.into_val(&r.e)),
            sub_invocations: std::vec![],
        }],
    }
}

#[test]
fn mint_with_max_takes_the_cost_and_sends_the_rest_back() {
    let (r, _, lp) = with_unreleased_yield();
    let shares = shares_at_par(100 * UNIT);
    let cost = r.vault.preview_mint(&shares);
    assert!(cost > 100 * UNIT, "priced with the unreleased yield");

    let max = cost + 5 * UNIT;

    let paid = r.vault.mint_with_max(&shares, &max, &lp, &lp, &lp);

    // `lp` signs the call and a PLUSD payment of `max`, its own input.
    let call = (shares, max, lp.clone(), lp.clone(), lp.clone());
    let payment = ("transfer", (lp.clone(), r.vault.address.clone(), max));
    assert_eq!(
        r.e.auths(),
        std::vec![(lp.clone(), mint_with_max_auth(&r, call, payment))]
    );
    assert_eq!(paid, cost);
    assert_eq!(r.vault.balance(&lp), shares);
    assert_eq!(r.pl_usd.balance(&lp), 2_000 * UNIT - cost);
    assert_eq!(r.pl_usd.balance(&r.vault.address), 1_030 * UNIT + cost);
}

#[test]
fn mint_with_max_refuses_a_cost_above_max() {
    let (r, _, lp) = with_unreleased_yield();
    let shares = shares_at_par(100 * UNIT);
    let cost = r.vault.preview_mint(&shares);

    assert_eq!(
        r.vault
            .try_mint_with_max(&shares, &(cost - 1), &lp, &lp, &lp),
        Err(Ok(StakedPlusdError::MaxAssetsExceeded.into()))
    );
    assert_eq!(r.vault.balance(&lp), 0);
    assert_eq!(r.pl_usd.balance(&lp), 2_000 * UNIT);

    assert_eq!(r.vault.mint_with_max(&shares, &cost, &lp, &lp, &lp), cost);
    assert_eq!(r.pl_usd.balance(&lp), 2_000 * UNIT - cost);
}

#[test]
fn mint_with_max_through_an_operator_spends_max_of_the_allowance() {
    let (r, _, lp) = with_unreleased_yield();
    let operator = Address::generate(&r.e);
    r.pl_usd.approve(&lp, &operator, &(500 * UNIT), &1_000);
    let shares = shares_at_par(100 * UNIT);
    let cost = r.vault.preview_mint(&shares);
    let max = cost + 5 * UNIT;

    assert_eq!(
        r.vault.mint_with_max(&shares, &max, &lp, &lp, &operator),
        cost
    );

    // The operator signs the call and a `transfer_from` of `max`.
    let call = (shares, max, lp.clone(), lp.clone(), operator.clone());
    let payment = (
        "transfer_from",
        (operator.clone(), lp.clone(), r.vault.address.clone(), max),
    );
    assert_eq!(
        r.e.auths(),
        std::vec![(operator.clone(), mint_with_max_auth(&r, call, payment))]
    );
    assert_eq!(r.vault.balance(&lp), shares);
    assert_eq!(r.pl_usd.balance(&lp), 2_000 * UNIT - cost);
    assert_eq!(r.pl_usd.balance(&operator), 0);
    assert_eq!(r.pl_usd.allowance(&lp, &operator), 500 * UNIT - max);
}

/// The refund is sent even when it is 0, so the transaction's keys and
/// events don't depend on the cost at apply (a transaction may touch only
/// the keys its simulation found, and its event fee is bounded by it).
#[test]
fn mint_with_max_emits_the_same_events_with_nothing_to_send_back() {
    let (r, _, lp) = with_unreleased_yield();
    let shares = shares_at_par(10 * UNIT);

    let cost = r.vault.preview_mint(&shares);
    r.vault
        .mint_with_max(&shares, &(cost + 3 * UNIT), &lp, &lp, &lp);
    let with_refund = r.e.events().all().events().len();

    // Something to release again, so only the refund differs.
    vest(&r, UNIT);
    let cost = r.vault.preview_mint(&shares);
    r.vault.mint_with_max(&shares, &cost, &lp, &lp, &lp);
    let without_refund = r.e.events().all().events().len();

    assert_eq!(with_refund, without_refund);
}

// ################## IMPAIRED VAULT ##################

/// `lp` staked 1,000 PLUSD, then a loss pulled `loss` of it. `newcomer`
/// holds 2,000 PLUSD outside the vault.
fn after_loss<'a>(loss: i128) -> (Reported<'a>, Address, Address) {
    let r = setup_reported();
    let lp = staker(&r, 1_000 * UNIT);
    r.vault.pull(&r.minter, &loss);
    let newcomer = Address::generate(&r.e);
    r.pl_usd.transfer(&r.funder, &newcomer, &(2_000 * UNIT));
    (r, lp, newcomer)
}

/// `max_deposit` and `max_mint` are 0, and every entry by `who`, dust or
/// not, fails with `VaultImpaired`.
fn assert_entries_refused(r: &Reported, who: &Address) {
    let err = Err(Ok(StakedPlusdError::VaultImpaired.into()));
    assert_eq!((r.vault.max_deposit(who), r.vault.max_mint(who)), (0, 0));
    assert_eq!(r.vault.try_deposit(&100, who, who, who), err);
    assert_eq!(r.vault.try_deposit(&(1_000 * UNIT), who, who, who), err);
    let shares = shares_at_par(UNIT);
    assert_eq!(r.vault.try_mint(&shares, who, who, who), err);
    assert_eq!(
        r.vault
            .try_mint_with_max(&shares, &(2 * UNIT), who, who, who),
        err
    );
    assert_eq!(r.vault.balance(who), 0);
}

#[test]
fn a_loss_that_empties_the_vault_refuses_entries() {
    // Certora's case: the stake would buy almost all of the supply, and the
    // income that vests in next.
    let (r, lp, x) = after_loss(1_000 * UNIT);
    assert_eq!(r.vault.total_assets(), 0);
    assert!(r.vault.balance(&lp) > 0);

    assert_entries_refused(&r, &x);
    // The minter's `stake_for` too (a wire-in or a fee for the treasury).
    r.pl_usd.transfer(&r.funder, &r.minter, &(10 * UNIT));
    assert_eq!(
        r.vault.try_deposit(&(10 * UNIT), &x, &r.minter, &r.minter),
        Err(Ok(StakedPlusdError::VaultImpaired.into()))
    );
}

#[test]
fn a_default_that_empties_the_vault_refuses_entries_after_its_ledger() {
    let r = setup_reported();
    staker(&r, 1_000 * UNIT);
    let x = Address::generate(&r.e);
    r.pl_usd.transfer(&r.funder, &x, &(2_000 * UNIT));
    r.e.ledger().set_sequence_number(150);
    assert_eq!(
        r.vault.carve_out(&r.loan_registry, &1, &(1_000 * UNIT)),
        1_000 * UNIT
    );

    r.e.ledger().set_sequence_number(151);
    assert_entries_refused(&r, &x);
}

#[test]
fn the_floor_is_one_percent_of_par() {
    // One unit below 1% of the 1,000 staked at par: impaired.
    let (r, _lp, x) = after_loss(990 * UNIT + 1);
    assert_eq!(r.vault.total_assets(), 10 * UNIT - 1);
    assert_entries_refused(&r, &x);

    // PLUSD sent to the vault lifts it to the floor (also the way out when
    // no income is coming): entries reopen.
    r.pl_usd.transfer(&r.funder, &r.vault.address, &1);
    assert_eq!(r.vault.max_deposit(&x), i128::MAX);
    assert_eq!(r.vault.max_mint(&x), i128::MAX);
    // At the floor, 99% of the supply costs 99% of par.
    r.vault.deposit(&(990 * UNIT), &x, &x, &x);
    assert_rounded_down(r.vault.convert_to_assets(&r.vault.balance(&x)), 990 * UNIT);
    let pct = r.vault.balance(&x) * 100 / r.vault.total_supply();
    assert_eq!(pct, 98); // 98.99...%
}

#[test]
fn yield_the_entry_would_release_counts_towards_the_floor() {
    let (r, _lp, x) = after_loss(1_000 * UNIT);
    vest(&r, 10 * UNIT - 1);
    // The entry releases first and is still below the floor.
    assert_entries_refused(&r, &x);

    vest(&r, 1);
    // Nothing released yet, but the views count it, as the entry would.
    assert_eq!(r.pl_usd.balance(&r.vault.address), 0);
    assert_eq!(r.vault.max_deposit(&x), i128::MAX);
    assert_eq!(r.vault.max_mint(&x), i128::MAX);
    r.vault.deposit(&(100 * UNIT), &x, &x, &x);
    assert_eq!(r.pl_usd.balance(&r.vault.address), 110 * UNIT);
}

#[test]
fn exits_stay_open_while_impaired() {
    let r = setup_reported();
    let a = staker(&r, 500 * UNIT);
    let b = staker(&r, 500 * UNIT);
    r.vault.pull(&r.minter, &(995 * UNIT));
    assert_eq!(r.vault.max_deposit(&a), 0);

    let out = r.vault.redeem(&r.vault.balance(&a), &a, &a, &a);
    assert_rounded_down(out, 5 * UNIT / 2);
    let max = r.vault.max_withdraw(&b);
    assert_rounded_down(max, 5 * UNIT / 2);
    r.vault.withdraw(&max, &b, &b, &b);
}

#[test]
fn an_empty_vault_with_no_shares_is_not_impaired() {
    let r = setup_reported();
    let x = Address::generate(&r.e);
    assert_eq!(r.vault.max_deposit(&x), i128::MAX);
    assert_eq!(r.vault.max_mint(&x), i128::MAX);
    staker(&r, 100);
}

/// `supply` shares minted at par, then a loss took all of the vault's
/// PLUSD. Returns `x`, holding 2,000 PLUSD outside the vault.
fn emptied_with_supply<'a>(supply: i128) -> (Reported<'a>, Address) {
    let r = setup_reported();
    let lp = Address::generate(&r.e);
    r.pl_usd.transfer(&r.funder, &lp, &UNIT);
    r.vault.mint(&supply, &lp, &lp, &lp);
    r.vault.pull(&r.minter, &UNIT);
    assert_eq!(
        (r.vault.total_supply(), r.vault.total_assets()),
        (supply, 0)
    );
    let x = Address::generate(&r.e);
    r.pl_usd.transfer(&r.funder, &x, &(2_000 * UNIT));
    (r, x)
}

#[test]
fn the_floor_applies_from_one_plusd_unit() {
    // Shares worth 100 units at par: a floor of one unit. Empty, the vault
    // is impaired, and one unit sent to it reopens it.
    let unit_floor = shares_at_par(IMPAIRED_FLOOR_DIVISOR);
    let (r, x) = emptied_with_supply(unit_floor);
    assert_entries_refused(&r, &x);
    r.pl_usd.transfer(&r.funder, &r.vault.address, &1);
    assert_eq!(r.vault.max_deposit(&x), i128::MAX);
    r.vault.deposit(&100, &x, &x, &x);

    // One share fewer: the floor is under a unit. Open with nothing in it.
    let (r, x) = emptied_with_supply(unit_floor - 1);
    assert_eq!(r.vault.max_deposit(&x), i128::MAX);
    assert_eq!(r.vault.max_mint(&x), i128::MAX);
    r.vault.deposit(&100, &x, &x, &x);
}

#[test]
fn exits_below_par_that_leave_a_few_shares_and_no_plusd_keep_it_open() {
    // Below par each exit is paid a fraction of a unit over its share, so
    // the last exits take the last units and leave B's share with nothing.
    let r = setup_reported();
    let a = staker(&r, 500 * UNIT);
    let b = staker(&r, 500 * UNIT);
    r.vault.pull(&r.minter, &(500 * UNIT));
    r.vault.redeem(&r.vault.balance(&a), &a, &a, &a);
    r.vault.redeem(&(r.vault.balance(&b) - 1), &b, &b, &b);
    assert_eq!((r.vault.total_supply(), r.vault.total_assets()), (1, 0));

    assert_eq!(r.vault.max_deposit(&b), i128::MAX);
    assert_eq!(r.vault.max_mint(&b), i128::MAX);
    let x = staker(&r, 1_000 * UNIT);
    assert_rounded_down(
        r.vault.convert_to_assets(&r.vault.balance(&x)),
        1_000 * UNIT,
    );
}
