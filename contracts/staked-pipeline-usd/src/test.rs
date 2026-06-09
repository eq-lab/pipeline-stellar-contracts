#![cfg(test)]
extern crate std;

use soroban_sdk::{
    contract, contractimpl, testutils::Address as _, Address, Env, MuxedAddress, String,
};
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
    PLUsdMockClient<'a>,
    StakedPipelineUSDClient<'a>,
) {
    let e = Env::default();
    e.mock_all_auths();

    let admin = Address::generate(&e);
    let pl_usd_addr = e.register(PLUsdMock, (admin.clone(), INITIAL_SUPPLY));
    let pl_usd = PLUsdMockClient::new(&e, &pl_usd_addr);

    let vault_addr = e.register(
        StakedPipelineUSD,
        (
            admin.clone(),
            String::from_str(&e, "sPLUSD"),
            String::from_str(&e, "PLUSD"),
            pl_usd_addr.clone(),
            DECIMALS_OFFSET,
        ),
    );
    let vault = StakedPipelineUSDClient::new(&e, &vault_addr);

    (e, admin, pl_usd, vault)
}

#[test]
fn staked_pl_usd_initialization() {
    let (_e, _admin, pl_usd, staked_pl_usd) = setup();
    assert_eq!(staked_pl_usd.query_asset(), pl_usd.address);
    assert_eq!(staked_pl_usd.decimals(), ASSET_DECIMALS + DECIMALS_OFFSET);
    assert_eq!(staked_pl_usd.total_supply(), 0);
    assert_eq!(staked_pl_usd.total_assets(), 0);
}

#[test]
fn deposit_mints_shares() {
    let (e, admin, pl_usd, staked_pl_usd) = setup();
    let user = Address::generate(&e);
    let amount: i128 = 100 * 10i128.pow(ASSET_DECIMALS);

    pl_usd.transfer(&admin, &user, &amount);
    let shares = staked_pl_usd.deposit(&amount, &user, &user, &user);

    assert_eq!(staked_pl_usd.balance(&user), shares);
    assert_eq!(staked_pl_usd.total_assets(), amount);
    assert_eq!(pl_usd.balance(&user), 0);
    assert_eq!(pl_usd.balance(&staked_pl_usd.address), amount);
}

#[test]
fn withdraw_burns_shares_and_returns_assets() {
    let (e, admin, pl_usd, staked_pl_usd) = setup();
    let user = Address::generate(&e);
    let amount: i128 = 100 * 10i128.pow(ASSET_DECIMALS);

    pl_usd.transfer(&admin, &user, &amount);
    staked_pl_usd.deposit(&amount, &user, &user, &user);

    let half = amount / 2;
    staked_pl_usd.withdraw(&half, &user, &user, &user);

    assert_eq!(pl_usd.balance(&user), half);
    assert_eq!(staked_pl_usd.total_assets(), amount - half);
}
