#![no_std]
use soroban_sdk::{contract, contractimpl, Address, BytesN, Env, MuxedAddress, String};
use stellar_access::ownable::{self as ownable, Ownable};
use stellar_contract_utils::upgradeable::{self as upgradeable, Upgradeable};
use stellar_macros::only_owner;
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
impl FungibleVault for StakedPipelineUSD {}

#[contractimpl(contracttrait)]
impl Ownable for StakedPipelineUSD {}

#[contractimpl]
impl Upgradeable for StakedPipelineUSD {
    #[only_owner]
    fn upgrade(e: &Env, new_wasm_hash: BytesN<32>, _operator: Address) {
        upgradeable::upgrade(e, &new_wasm_hash);
    }
}

#[cfg(test)]
mod test;
