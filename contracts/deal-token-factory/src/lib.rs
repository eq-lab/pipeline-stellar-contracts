#![no_std]
//! Admin of every deal's `DEBT<nnnn>` classic asset (the loan id, zero-padded
//! to at least four digits): a mirror of the loan record, never money. DEBT
//! (1 token = 1 USD of principal outstanding) is held by the loan's NFT owner,
//! the capital wallet, frozen between syncs.
//!
//! `register_deal` deploys the SAC (or adopts it: deployment is
//! permissionless) and takes its admin from the issuer, who authorizes that
//! `set_admin` as the access-manager caller.
use soroban_sdk::{
    address_payload::AddressPayload,
    contract, contractimpl,
    deploy::DeployerWithAsset,
    panic_with_error,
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

/// Highest loan id a deal code can carry: seven digits, as deployed (`DEBT`
/// plus eight would still fit the 12-character classic asset code).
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
    /// * `debt_issuer` - Classic account issuing every `DEBT<nnnn>`.
    pub fn __constructor(e: &Env, owner: Address, loan_registry: Address, debt_issuer: Address) {
        extend_instance(e);
        ownable::set_owner(e, &owner);
        store::set_loan_registry(e, &loan_registry);
        store::set_debt_issuer(e, &debt_issuer);
    }

    /// Registers the deal for `loan_id`. The loan must exist. Deploys its
    /// `DEBT<nnnn>` SAC, or adopts it if already deployed (anyone can deploy
    /// it first), and takes its admin from the issuer: the issuer authorizes
    /// that `set_admin`, so it must be the access-manager caller. A SAC
    /// already handed to this contract needs no issuer signature. The capital
    /// wallet's DEBT trustline is not needed yet (`sync_debt` fails until it
    /// exists).
    #[only_owner]
    pub fn register_deal(e: &Env, loan_id: u32) -> Deal {
        extend_instance(e);
        // The registry rejects a loan id it never drew.
        Self::outstanding(e, loan_id);
        if store::has_deal(e, loan_id) {
            panic_with_error!(e, DealTokenFactoryError::AlreadyRegistered);
        }
        let issuer = store::debt_issuer(e);
        let deployer = Self::debt_deployer(e, &issuer, loan_id);
        let deal = Deal {
            debt: deployer.deployed_address(),
        };
        if !deal.debt.exists() {
            deployer.deploy();
        }
        let sac = StellarAssetClient::new(e, &deal.debt);
        let this = e.current_contract_address();
        let admin = sac.admin();
        if admin == issuer {
            sac.set_admin(&this);
        } else if admin != this {
            panic_with_error!(e, DealTokenFactoryError::AdminNotFactory);
        }
        store::set_deal(e, loan_id, &deal);

        event::DealRegistered {
            loan_id,
            debt: deal.debt.clone(),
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

    // ################## ADMIN ##################

    #[only_owner]
    pub fn set_loan_registry(e: &Env, loan_registry: Address) {
        extend_instance(e);
        store::set_loan_registry(e, &loan_registry);
        event::LoanRegistrySet { loan_registry }.publish(e);
    }

    /// Applies to deals registered from now on; registered deals keep their
    /// tokens.
    #[only_owner]
    pub fn set_debt_issuer(e: &Env, debt_issuer: Address) {
        extend_instance(e);
        store::set_debt_issuer(e, &debt_issuer);
        event::DebtIssuerSet { debt_issuer }.publish(e);
    }

    // ################## VIEWS ##################

    /// The `DEBT<nnnn>` SAC address for `loan_id` under the current issuer,
    /// computable before it is deployed.
    pub fn debt_address(e: &Env, loan_id: u32) -> Address {
        Self::debt_deployer(e, &store::debt_issuer(e), loan_id).deployed_address()
    }

    pub fn deal(e: &Env, loan_id: u32) -> Deal {
        store::deal(e, loan_id)
    }

    pub fn loan_registry(e: &Env) -> Address {
        store::loan_registry(e)
    }

    pub fn debt_issuer(e: &Env) -> Address {
        store::debt_issuer(e)
    }

    // ################## INTERNAL ##################

    /// The `DEBT<nnnn>` SAC deployer for `loan_id` under `issuer`.
    fn debt_deployer(e: &Env, issuer: &Address, loan_id: u32) -> DeployerWithAsset {
        e.deployer()
            .with_stellar_asset(asset_xdr(e, b"DEBT", issuer, loan_id))
    }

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
