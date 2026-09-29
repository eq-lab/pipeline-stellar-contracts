#![no_std]
//! Admin of every deal's `DEBT<nnnn>` / `CARGO<nnnn>` classic asset (the loan
//! id, zero-padded to at least four digits): mirrors
//! of the loan record, never money. DEBT (1 token = 1 USD of principal
//! outstanding) is held by the loan's NFT owner, the capital wallet, frozen
//! between syncs; CARGO (1 token = 1 unit of pledged cargo) is held by this
//! contract.
//!
//! The SACs are deployed off-chain (`new-deal`), and each issuer signs
//! `set_admin(factory)` before `register_deal`.
use soroban_sdk::{
    address_payload::AddressPayload,
    contract, contractimpl, panic_with_error,
    token::{StellarAssetClient, TokenClient},
    vec, Address, Bytes, BytesN, Env, IntoVal, Symbol,
};
use stellar_access::ownable::{self as ownable, Ownable};
use stellar_contract_utils::upgradeable::{self as upgradeable, Upgradeable};
use stellar_macros::only_owner;
use ttl::extend_instance;

mod error;
mod event;
mod storage;

pub use error::DealTokenFactoryError;
pub use storage::Deal;

use storage as store;

/// Highest loan id a deal code can carry: `CARGO` plus seven digits fills the
/// 12-character classic asset code.
pub const MAX_LOAN_ID: u32 = 9_999_999;
/// Loan ids are zero-padded to at least this many digits (`DEBT0042`).
const MIN_DIGITS: usize = 4;

/// Classic `AssetType::CreditAlphanum12` discriminant (XDR union tag).
const ASSET_TYPE_CREDIT_ALPHANUM12: u32 = 2;
/// Classic `PublicKeyType::PublicKeyTypeEd25519` discriminant (XDR union tag).
const PUBLIC_KEY_TYPE_ED25519: u32 = 0;

/// XDR of the classic asset `<prefix><loan_id>` issued by `issuer`, the id
/// zero-padded to at least four digits (as `printf %04d` does), as
/// `deployer().with_stellar_asset` takes it.
pub fn asset_xdr(e: &Env, prefix: &[u8], issuer: &Address, loan_id: u32) -> Bytes {
    if loan_id > MAX_LOAN_ID {
        panic_with_error!(e, DealTokenFactoryError::LoanIdTooLarge);
    }
    let mut digits = 1;
    while loan_id / 10u32.pow(digits as u32) > 0 {
        digits += 1;
    }
    let digits = digits.max(MIN_DIGITS);
    if prefix.len() + digits > 12 {
        panic_with_error!(e, DealTokenFactoryError::LoanIdTooLarge);
    }
    let issuer_key = match issuer.to_payload() {
        Some(AddressPayload::AccountIdPublicKeyEd25519(key)) => key,
        _ => panic_with_error!(e, DealTokenFactoryError::IssuerMustBeAccount),
    };

    let mut code = [0u8; 12];
    code[..prefix.len()].copy_from_slice(prefix);
    let mut n = loan_id;
    for i in (0..digits).rev() {
        code[prefix.len() + i] = b'0' + (n % 10) as u8;
        n /= 10;
    }

    let mut xdr = [0u8; 52];
    xdr[0..4].copy_from_slice(&ASSET_TYPE_CREDIT_ALPHANUM12.to_be_bytes());
    xdr[4..16].copy_from_slice(&code);
    xdr[16..20].copy_from_slice(&PUBLIC_KEY_TYPE_ED25519.to_be_bytes());
    xdr[20..52].copy_from_slice(&issuer_key.to_array());
    Bytes::from_array(e, &xdr)
}

fn to_i128(e: &Env, amount: u128) -> i128 {
    i128::try_from(amount)
        .unwrap_or_else(|_| panic_with_error!(e, DealTokenFactoryError::AmountOverflow))
}

#[contract]
pub struct DealTokenFactory;

#[contractimpl]
impl DealTokenFactory {
    /// * `owner` - The access-manager.
    /// * `loan_registry` - Source of DEBT: `outstanding` and the NFT owner.
    /// * `collateral_registry` - Source of CARGO: `cargo_quantity`.
    /// * `debt_issuer` / `cargo_issuer` - Classic accounts issuing every
    ///   `DEBT<nnnn>` / `CARGO<nnnn>`.
    pub fn __constructor(
        e: &Env,
        owner: Address,
        loan_registry: Address,
        collateral_registry: Address,
        debt_issuer: Address,
        cargo_issuer: Address,
    ) {
        extend_instance(e);
        ownable::set_owner(e, &owner);
        store::set_registries(e, &loan_registry, &collateral_registry);
        store::set_issuers(e, &debt_issuer, &cargo_issuer);
    }

    /// Registers the deal for `loan_id`: its `DEBT<nnnn>` / `CARGO<nnnn>`
    /// SACs must already be deployed with this contract as admin. Lets this
    /// contract hold its own CARGO. The loan must exist. The capital wallet's
    /// DEBT trustline is not needed yet (`sync_debt` fails until it exists).
    #[only_owner]
    pub fn register_deal(e: &Env, loan_id: u32) -> Deal {
        extend_instance(e);
        // The registry rejects a loan id it never drew.
        Self::outstanding(e, loan_id);
        if store::has_deal(e, loan_id) {
            panic_with_error!(e, DealTokenFactoryError::AlreadyRegistered);
        }
        let deal = Deal {
            debt: Self::debt_address(e, loan_id),
            cargo: Self::cargo_address(e, loan_id),
        };
        let this = e.current_contract_address();
        for sac in [&deal.debt, &deal.cargo] {
            if StellarAssetClient::new(e, sac).admin() != this {
                panic_with_error!(e, DealTokenFactoryError::AdminNotFactory);
            }
        }
        StellarAssetClient::new(e, &deal.cargo).set_authorized(&this, &true);
        store::set_deal(e, loan_id, &deal);

        event::DealRegistered {
            loan_id,
            debt: deal.debt.clone(),
            cargo: deal.cargo.clone(),
        }
        .publish(e);
        deal
    }

    /// Brings the loan NFT owner's DEBT balance to the loan's outstanding:
    /// unfreezes it, mints or claws back the difference, freezes it again.
    /// Callable by anyone.
    pub fn sync_debt(e: &Env, loan_id: u32) {
        extend_instance(e);
        let debt = store::deal(e, loan_id).debt;
        let target = Self::outstanding(e, loan_id);
        let holder: Address = e.invoke_contract(
            &store::loan_registry(e),
            &Symbol::new(e, "owner_of"),
            vec![e, loan_id.into_val(e)],
        );

        let previous = TokenClient::new(e, &debt).balance(&holder);
        let (minted, clawed) = if target > previous {
            (target - previous, 0)
        } else {
            (0, previous - target)
        };
        if minted > 0 || clawed > 0 {
            let sac = StellarAssetClient::new(e, &debt);
            sac.set_authorized(&holder, &true);
            if minted > 0 {
                sac.mint(&holder, &minted);
            } else {
                sac.clawback(&holder, &clawed);
            }
            sac.set_authorized(&holder, &false);
        }

        event::DebtSynced {
            loan_id,
            target,
            previous,
            minted,
            clawed,
        }
        .publish(e);
    }

    /// Brings this contract's CARGO balance to the loan's pledged cargo
    /// quantity. Callable by anyone.
    pub fn sync_cargo(e: &Env, loan_id: u32) {
        extend_instance(e);
        let cargo = store::deal(e, loan_id).cargo;
        let target: i128 = e.invoke_contract(
            &store::collateral_registry(e),
            &Symbol::new(e, "cargo_quantity"),
            vec![e, loan_id.into_val(e)],
        );

        let this = e.current_contract_address();
        let previous = TokenClient::new(e, &cargo).balance(&this);
        let (minted, burned) = if target > previous {
            (target - previous, 0)
        } else {
            (0, previous - target)
        };
        if minted > 0 {
            StellarAssetClient::new(e, &cargo).mint(&this, &minted);
        } else if burned > 0 {
            TokenClient::new(e, &cargo).burn(&this, &burned);
        }

        event::CargoSynced {
            loan_id,
            target,
            previous,
            minted,
            burned,
        }
        .publish(e);
    }

    // ################## ADMIN ##################

    #[only_owner]
    pub fn set_loan_registry(e: &Env, loan_registry: Address) {
        extend_instance(e);
        Self::set_registries(e, loan_registry, store::collateral_registry(e));
    }

    #[only_owner]
    pub fn set_collateral_registry(e: &Env, collateral_registry: Address) {
        extend_instance(e);
        Self::set_registries(e, store::loan_registry(e), collateral_registry);
    }

    /// Applies to deals registered from now on; registered deals keep their
    /// tokens.
    #[only_owner]
    pub fn set_issuers(e: &Env, debt_issuer: Address, cargo_issuer: Address) {
        extend_instance(e);
        store::set_issuers(e, &debt_issuer, &cargo_issuer);
        event::IssuersSet {
            debt_issuer,
            cargo_issuer,
        }
        .publish(e);
    }

    // ################## VIEWS ##################

    /// The `DEBT<nnnn>` SAC address for `loan_id` under the current issuer,
    /// computable before it is deployed.
    pub fn debt_address(e: &Env, loan_id: u32) -> Address {
        Self::sac_address(e, b"DEBT", &store::debt_issuer(e), loan_id)
    }

    /// The `CARGO<nnnn>` SAC address for `loan_id` under the current issuer.
    pub fn cargo_address(e: &Env, loan_id: u32) -> Address {
        Self::sac_address(e, b"CARGO", &store::cargo_issuer(e), loan_id)
    }

    pub fn deal(e: &Env, loan_id: u32) -> Deal {
        store::deal(e, loan_id)
    }

    pub fn loan_registry(e: &Env) -> Address {
        store::loan_registry(e)
    }

    pub fn collateral_registry(e: &Env) -> Address {
        store::collateral_registry(e)
    }

    pub fn debt_issuer(e: &Env) -> Address {
        store::debt_issuer(e)
    }

    pub fn cargo_issuer(e: &Env) -> Address {
        store::cargo_issuer(e)
    }

    // ################## INTERNAL ##################

    /// The loan's outstanding, per the registry (which rejects unknown loans).
    fn outstanding(e: &Env, loan_id: u32) -> i128 {
        to_i128(
            e,
            e.invoke_contract(
                &store::loan_registry(e),
                &Symbol::new(e, "outstanding"),
                vec![e, loan_id.into_val(e)],
            ),
        )
    }

    fn sac_address(e: &Env, prefix: &[u8], issuer: &Address, loan_id: u32) -> Address {
        e.deployer()
            .with_stellar_asset(asset_xdr(e, prefix, issuer, loan_id))
            .deployed_address()
    }

    fn set_registries(e: &Env, loan_registry: Address, collateral_registry: Address) {
        store::set_registries(e, &loan_registry, &collateral_registry);
        event::RegistriesSet {
            loan_registry,
            collateral_registry,
        }
        .publish(e);
    }
}

#[contractimpl(contracttrait)]
impl Ownable for DealTokenFactory {}

#[contractimpl]
impl Upgradeable for DealTokenFactory {
    #[only_owner]
    fn upgrade(e: &Env, new_wasm_hash: BytesN<32>, _operator: Address) {
        extend_instance(e);
        upgradeable::upgrade(e, &new_wasm_hash);
    }
}

#[cfg(test)]
mod test;
