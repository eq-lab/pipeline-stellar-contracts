#![cfg(test)]
extern crate std;

use access_manager::AccessManager;
use soroban_sdk::{
    contract, contractimpl, testutils::Address as _, Address, BytesN, Env, MuxedAddress, String,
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
