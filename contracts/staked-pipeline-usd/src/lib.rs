#![no_std]
use soroban_sdk::{
    contract, contractimpl, panic_with_error, token::TokenClient, vec, Address, BytesN, Env,
    IntoVal, MuxedAddress, String, Symbol,
};
use stellar_access::ownable::{self as ownable, Ownable};
use stellar_contract_utils::{
    pausable::{self as pausable, Pausable},
    upgradeable::{self as upgradeable, Upgradeable},
};
use ttl::extend_instance;

use stellar_macros::{only_owner, when_not_paused};
use stellar_tokens::{
    fungible::{Base, ContractOverrides, FungibleToken},
    vault::{FungibleVault, Vault},
};

mod error;
mod event;
mod storage;

pub use error::StakedPlusdError;
pub use storage::{Checkpoint, Reporters};

use storage as store;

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

    // ################## REPORTERS ##################

    /// Moves up to `amount` of the vault's PLUSD to the pocket for a
    /// defaulted loan and opens it, owned by the share holders at the end of
    /// this ledger. Share balances are frozen for the rest of the ledger, so
    /// they are exactly the holders at the moment of the carve-out: whoever
    /// exited earlier in the ledger took pre-carve NAV and is out of the
    /// snapshot. The snapshot supply is passed to the pocket rather than read
    /// back by it (Soroban forbids re-entry). Works while paused. Returns
    /// what was moved.
    pub fn carve_out(e: &Env, caller: Address, loan_id: u32, amount: i128) -> i128 {
        let reporters = store::reporters(e);
        Self::require_reporter(e, &caller, &reporters.loan_registry);
        extend_instance(e);

        let moved = Self::send_assets(e, &reporters.pocket, amount);
        let snapshot_ledger = e.ledger().sequence();
        store::set_carve_ledger(e, snapshot_ledger);
        let supply_at_snapshot = Base::total_supply(e);
        e.invoke_contract::<()>(
            &reporters.pocket,
            &Symbol::new(e, "open"),
            vec![
                e,
                loan_id.into_val(e),
                moved.into_val(e),
                snapshot_ledger.into_val(e),
                supply_at_snapshot.into_val(e),
            ],
        );

        event::CarvedOut {
            loan_id,
            amount,
            moved,
            snapshot_ledger,
        }
        .publish(e);
        moved
    }

    /// Moves up to `amount` of the vault's PLUSD to the minter, which burns
    /// it (a loss absorbed by every share holder). Works while paused.
    /// Returns what was moved.
    pub fn pull(e: &Env, caller: Address, amount: i128) -> i128 {
        let reporters = store::reporters(e);
        Self::require_reporter(e, &caller, &reporters.minter);
        extend_instance(e);

        let pulled = Self::send_assets(e, &reporters.minter, amount);
        event::Pulled { amount, pulled }.publish(e);
        pulled
    }

    #[only_owner]
    pub fn set_reporters(e: &Env, loan_registry: Address, minter: Address, pocket: Address) {
        extend_instance(e);
        store::set_reporters(
            e,
            &Reporters {
                loan_registry: loan_registry.clone(),
                minter: minter.clone(),
                pocket: pocket.clone(),
            },
        );
        event::ReportersSet {
            loan_registry,
            minter,
            pocket,
        }
        .publish(e);
    }

    // ################## VIEWS ##################

    /// `holder`'s share balance at the end of `ledger`: the last checkpoint at
    /// or before it; 0 if none.
    pub fn balance_at(e: &Env, holder: Address, ledger: u32) -> i128 {
        let current = Base::balance(e, &holder);
        store::holder_at(e, &holder, ledger, current)
    }

    /// Total share supply at the end of `ledger`.
    pub fn total_supply_at(e: &Env, ledger: u32) -> i128 {
        store::supply_at(e, ledger, Base::total_supply(e))
    }

    pub fn reporters(e: &Env) -> Reporters {
        store::reporters(e)
    }

    // ################## INTERNAL ##################

    fn require_reporter(e: &Env, caller: &Address, expected: &Address) {
        if caller != expected {
            panic_with_error!(e, StakedPlusdError::Unauthorized);
        }
        caller.require_auth();
    }

    /// Has the minter move into the vault the yield vested since its last
    /// release, so the deposit, mint, withdraw or redeem that follows is
    /// priced with it. Otherwise anyone could enter at the lower price,
    /// release, and exit with yield vested before they held shares.
    ///
    /// Skipped when the minter is the `operator`: it released just before
    /// calling in (`stake_for`), and Soroban forbids calling back into it.
    /// Nobody else can act as that operator, since `Vault` requires the
    /// operator's authorization.
    ///
    /// Reverts while the minter is paused or before `set_reporters`, so a
    /// share is never priced without the vested yield. Runs inside `tracked`,
    /// after its carve-out-ledger check, so a refused call never reaches the
    /// minter.
    fn release_vested_yield(e: &Env, operator: &Address) {
        let minter = store::reporters(e).minter;
        if *operator != minter {
            e.invoke_contract::<i128>(&minter, &Symbol::new(e, "release_yield"), vec![e]);
        }
    }

    /// Transfers `min(amount, total_assets)` of the vault's PLUSD to `to`.
    fn send_assets(e: &Env, to: &Address, amount: i128) -> i128 {
        if amount < 0 {
            panic_with_error!(e, StakedPlusdError::InvalidAmount);
        }
        let sent = amount.min(Vault::total_assets(e));
        if sent > 0 {
            TokenClient::new(e, &Vault::query_asset(e)).transfer(
                &e.current_contract_address(),
                to,
                &sent,
            );
        }
        sent
    }

    /// Runs `op`, then checkpoints the share balances of `a` and `b` and the
    /// total supply wherever they changed. Refused in a ledger with a
    /// carve-out, whose snapshot is the end of that ledger.
    fn tracked<R>(e: &Env, a: &Address, b: Option<&Address>, op: impl FnOnce() -> R) -> R {
        if store::carve_ledger(e) == Some(e.ledger().sequence()) {
            panic_with_error!(e, StakedPlusdError::CarveOutLedger);
        }
        let a_before = Base::balance(e, a);
        let b_before = b.map(|b| Base::balance(e, b));
        let supply_before = Base::total_supply(e);

        let result = op();

        let a_after = Base::balance(e, a);
        if a_after != a_before {
            store::write_holder(e, a, a_before, a_after);
        }
        if let (Some(b), Some(b_before)) = (b, b_before) {
            let b_after = Base::balance(e, b);
            if b_after != b_before {
                store::write_holder(e, b, b_before, b_after);
            }
        }
        let supply_after = Base::total_supply(e);
        if supply_after != supply_before {
            store::write_supply(e, supply_before, supply_after);
        }
        result
    }
}

#[contractimpl(contracttrait)]
impl FungibleToken for StakedPipelineUSD {
    type ContractType = Vault;

    fn decimals(e: &Env) -> u32 {
        Vault::decimals(e)
    }

    fn transfer(e: &Env, from: Address, to: MuxedAddress, amount: i128) {
        let to_address = to.address();
        Self::tracked(e, &from, Some(&to_address), || {
            Vault::transfer(e, &from, &to, amount)
        });
    }

    fn transfer_from(e: &Env, spender: Address, from: Address, to: Address, amount: i128) {
        Self::tracked(e, &from, Some(&to), || {
            Vault::transfer_from(e, &spender, &from, &to, amount)
        });
    }
}

#[contractimpl(contracttrait)]
impl FungibleVault for StakedPipelineUSD {
    /// Takes `assets` PLUSD from `from` and mints the shares they buy to
    /// `receiver`. Returns the shares.
    ///
    /// Has the minter release the vested yield into the vault first, so the
    /// price includes it. Fails with `NotConfigured` before `set_reporters`,
    /// `CarveOutLedger` in a carve-out ledger, and `EnforcedPause` while this
    /// vault or the minter is paused.
    #[when_not_paused]
    fn deposit(e: &Env, assets: i128, receiver: Address, from: Address, operator: Address) -> i128 {
        extend_instance(e);
        Self::tracked(e, &receiver, None, || {
            Self::release_vested_yield(e, &operator);
            Vault::deposit(e, assets, receiver.clone(), from, operator)
        })
    }

    /// Mints `shares` to `receiver` for the PLUSD they cost, taken from
    /// `from`. Returns the PLUSD.
    ///
    /// Has the minter release the vested yield into the vault first, so the
    /// price includes it. Fails with `NotConfigured` before `set_reporters`,
    /// `CarveOutLedger` in a carve-out ledger, and `EnforcedPause` while this
    /// vault or the minter is paused.
    #[when_not_paused]
    fn mint(e: &Env, shares: i128, receiver: Address, from: Address, operator: Address) -> i128 {
        extend_instance(e);
        Self::tracked(e, &receiver, None, || {
            Self::release_vested_yield(e, &operator);
            Vault::mint(e, shares, receiver.clone(), from, operator)
        })
    }

    /// Burns as many of `owner`'s shares as `assets` PLUSD is worth and
    /// sends the PLUSD to `receiver`. Returns the shares burned.
    ///
    /// Has the minter release the vested yield into the vault first, so the
    /// price includes it. Fails with `NotConfigured` before `set_reporters`,
    /// `CarveOutLedger` in a carve-out ledger, and `EnforcedPause` while this
    /// vault or the minter is paused.
    #[when_not_paused]
    fn withdraw(
        e: &Env,
        assets: i128,
        receiver: Address,
        owner: Address,
        operator: Address,
    ) -> i128 {
        extend_instance(e);
        Self::tracked(e, &owner, None, || {
            Self::release_vested_yield(e, &operator);
            Vault::withdraw(e, assets, receiver, owner.clone(), operator)
        })
    }

    /// Burns `owner`'s `shares` and sends the PLUSD they are worth to
    /// `receiver`. Returns the PLUSD.
    ///
    /// Has the minter release the vested yield into the vault first, so the
    /// price includes it. Fails with `NotConfigured` before `set_reporters`,
    /// `CarveOutLedger` in a carve-out ledger, and `EnforcedPause` while this
    /// vault or the minter is paused.
    #[when_not_paused]
    fn redeem(e: &Env, shares: i128, receiver: Address, owner: Address, operator: Address) -> i128 {
        extend_instance(e);
        Self::tracked(e, &owner, None, || {
            Self::release_vested_yield(e, &operator);
            Vault::redeem(e, shares, receiver, owner.clone(), operator)
        })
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
