#![no_std]
use soroban_sdk::{contract, contractimpl, Address, BytesN, Env, MuxedAddress, String};
use stellar_access::ownable::{self as ownable, Ownable};
use stellar_contract_utils::{
    pausable::{self as pausable, Pausable},
    upgradeable::{self as upgradeable, Upgradeable},
};
use ttl::extend_instance;

use stellar_macros::{only_owner, when_not_paused};
use stellar_tokens::{
    fungible::{Base, FungibleToken},
    vault::{FungibleVault, Vault},
};

#[contract]
pub struct StakedPipelineUSD;

#[contractimpl]
impl StakedPipelineUSD {
    pub fn __constructor(
        e: &Env,
        access_manager: Address,
        name: String,
        symbol: String,
        asset: Address,
        decimals_offset: u32,
    ) {
        extend_instance(e);
        Vault::set_asset(e, asset);
        Vault::set_decimals_offset(e, decimals_offset);
        Base::set_metadata(e, Self::decimals(e), name, symbol);
        ownable::set_owner(e, &access_manager);
    }
}

#[contractimpl(contracttrait)]
impl FungibleToken for StakedPipelineUSD {
    type ContractType = Vault;

    fn decimals(e: &Env) -> u32 {
        Vault::decimals(e)
    }
}

#[contractimpl(contracttrait)]
impl FungibleVault for StakedPipelineUSD {
    #[when_not_paused]
    fn deposit(e: &Env, assets: i128, receiver: Address, from: Address, operator: Address) -> i128 {
        extend_instance(e);
        Vault::deposit(e, assets, receiver, from, operator)
    }

    #[when_not_paused]
    fn mint(e: &Env, shares: i128, receiver: Address, from: Address, operator: Address) -> i128 {
        extend_instance(e);
        Vault::mint(e, shares, receiver, from, operator)
    }

    #[when_not_paused]
    fn withdraw(
        e: &Env,
        assets: i128,
        receiver: Address,
        owner: Address,
        operator: Address,
    ) -> i128 {
        extend_instance(e);
        Vault::withdraw(e, assets, receiver, owner, operator)
    }

    #[when_not_paused]
    fn redeem(e: &Env, shares: i128, receiver: Address, owner: Address, operator: Address) -> i128 {
        extend_instance(e);
        Vault::redeem(e, shares, receiver, owner, operator)
    }
}

#[contractimpl(contracttrait)]
impl Ownable for StakedPipelineUSD {}

#[contractimpl(contracttrait)]
impl Pausable for StakedPipelineUSD {
    #[only_owner]
    fn pause(e: &Env, _caller: Address) {
        extend_instance(e);
        pausable::pause(e);
    }

    #[only_owner]
    fn unpause(e: &Env, _caller: Address) {
        extend_instance(e);
        pausable::unpause(e);
    }
}

#[contractimpl]
impl Upgradeable for StakedPipelineUSD {
    #[only_owner]
    fn upgrade(e: &Env, new_wasm_hash: BytesN<32>, _operator: Address) {
        extend_instance(e);
        upgradeable::upgrade(e, &new_wasm_hash);
    }
}

#[cfg(test)]
mod test;
