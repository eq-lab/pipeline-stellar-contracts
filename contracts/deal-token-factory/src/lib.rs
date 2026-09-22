#![no_std]
use soroban_sdk::{
    address_payload::AddressPayload, contract, contractimpl, deploy::DeployerWithAsset,
    panic_with_error, token::StellarAssetClient, Address, Bytes, Env,
};
use stellar_access::ownable::{self as ownable, Ownable};
use stellar_macros::only_owner;
use ttl::extend_instance;

mod error;
mod event;
mod storage;

pub use error::DealTokenFactoryError;

use storage as store;

/// Classic `AssetType::CreditAlphanum12` discriminant (XDR union tag).
const ASSET_TYPE_CREDIT_ALPHANUM12: u32 = 2;
/// Classic `PublicKeyType::PublicKeyTypeEd25519` discriminant (XDR union tag).
const PUBLIC_KEY_TYPE_ED25519: u32 = 0;

#[contract]
pub struct DealTokenFactory;

#[contractimpl]
impl DealTokenFactory {
    /// * `owner` - Account granted ownership (intended to be the
    ///   access-manager). Every [`register_deal`] call must be relayed
    ///   through it, and it becomes the admin of every token deployed.
    pub fn __constructor(e: &Env, owner: Address) {
        extend_instance(e);
        ownable::set_owner(e, &owner);
    }

    /// The `counter` the next [`register_deal`] call will assign. Shared
    /// across every issuer.
    pub fn next_counter(e: &Env) -> u32 {
        store::next_counter(e)
    }

    /// The address [`register_deal`] will assign the `DEBT<counter>` token
    /// issued by `issuer`, computable (and stable) before deployment.
    pub fn deployed_debt_address(e: &Env, issuer: Address, counter: u32) -> Address {
        Self::asset_deployer(e, b"DEBT", &issuer, counter).deployed_address()
    }

    /// The address [`register_deal`] will assign the `CARGO<counter>`
    /// token issued by `issuer`, computable (and stable) before deployment.
    pub fn deployed_cargo_address(e: &Env, issuer: Address, counter: u32) -> Address {
        Self::asset_deployer(e, b"CARGO", &issuer, counter).deployed_address()
    }

    /// Registers a deal: deploys its classic Stellar Asset Contract pair
    /// `DEBT<counter>` / `CARGO<counter>`, both issued by `issuer`, at the
    /// next value of a single global counter shared by every issuer (never
    /// chosen by the caller, never scoped per issuer), and hands their admin
    /// to the contract owner (the access-manager). Returns `(debt, cargo)`.
    ///
    /// Restricted to the owner: this must be called through the
    /// access-manager's `execute`, by a caller holding the role assigned to
    /// this function — see [`Ownable`]. `issuer` is that same caller: it must
    /// independently authorize this call too, since it is the default admin
    /// of a freshly deployed Stellar Asset Contract and only the current
    /// admin may reassign it.
    ///
    /// `issuer` must already exist on the classic ledger with the
    /// `AUTH_REQUIRED`, `AUTH_REVOCABLE` and `AUTH_CLAWBACK_ENABLED` flags
    /// set (via a classic `SetOptions` operation, submitted separately —
    /// Soroban has no host function to set classic account flags, so a
    /// contract cannot do this itself) before calling this function; the
    /// deployed tokens inherit whatever flags `issuer` carries at deploy
    /// time.
    ///
    /// If either address already has a contract deployed at it (e.g. someone
    /// pre-empted us — deployment is permissionless), that one is adopted
    /// instead of redeployed; see [`Self::deploy`].
    ///
    /// # Errors
    ///
    /// * [`DealTokenFactoryError::IssuerMustBeAccount`] - `issuer` is a
    ///   contract address rather than a classic account.
    /// * [`DealTokenFactoryError::CounterTooLarge`] - the counter doesn't fit
    ///   alongside the `DEBT`/`CARGO` prefix within the 12-byte classic
    ///   asset code limit.
    #[only_owner]
    pub fn register_deal(e: &Env, issuer: Address) -> (Address, Address) {
        issuer.require_auth();
        extend_instance(e);

        let counter = store::next_counter(e);
        let debt = Self::deploy(Self::asset_deployer(e, b"DEBT", &issuer, counter));
        let cargo = Self::deploy(Self::asset_deployer(e, b"CARGO", &issuer, counter));

        // Set by `__constructor` and never cleared; `#[only_owner]` already
        // proved it's still set by succeeding above.
        let owner = ownable::get_owner(e).unwrap();
        StellarAssetClient::new(e, &debt).set_admin(&owner);
        StellarAssetClient::new(e, &cargo).set_admin(&owner);

        store::set_next_counter(e, counter + 1);

        event::DealRegistered {
            counter,
            issuer,
            debt: debt.clone(),
            cargo: cargo.clone(),
        }
        .publish(e);

        (debt, cargo)
    }

    // ################## INTERNAL ##################

    /// Deploys via `deployer`, or, if its deterministic address already has a
    /// contract at it, adopts that one instead of panicking on the collision.
    ///
    /// `create_asset_contract` is permissionless — anyone can precompute a
    /// `DEBT<counter>`/`CARGO<counter>` address for our `issuer` and deploy it
    /// ahead of us. That doesn't cost us control: the SAC's admin is always
    /// initialized to `issuer` regardless of who calls deploy, so we can still
    /// `set_admin` on an address we didn't personally create. Without this,
    /// such a front-run would permanently wedge `counter`, since `deploy()`
    /// always fails on an address that already has a contract instance.
    fn deploy(deployer: DeployerWithAsset) -> Address {
        let address = deployer.deployed_address();
        if address.exists() {
            return address;
        }

        deployer.deploy()
    }

    /// Builds the deployer for the Stellar Asset Contract wrapping the
    /// classic asset `<prefix><counter>` issued by `issuer`.
    fn asset_deployer(e: &Env, prefix: &[u8], issuer: &Address, counter: u32) -> DeployerWithAsset {
        let issuer_pubkey = match issuer.to_payload() {
            Some(AddressPayload::AccountIdPublicKeyEd25519(key)) => key,
            _ => panic_with_error!(e, DealTokenFactoryError::IssuerMustBeAccount),
        };
        let code = Self::asset_code12(e, prefix, counter);

        let mut xdr = [0u8; 52];
        xdr[0..4].copy_from_slice(&ASSET_TYPE_CREDIT_ALPHANUM12.to_be_bytes());
        xdr[4..16].copy_from_slice(&code);
        xdr[16..20].copy_from_slice(&PUBLIC_KEY_TYPE_ED25519.to_be_bytes());
        xdr[20..52].copy_from_slice(&issuer_pubkey.to_array());

        e.deployer().with_stellar_asset(Bytes::from_array(e, &xdr))
    }

    /// Renders `<prefix><counter>` as a zero-padded 12-byte classic asset
    /// code (`AssetCode12`).
    fn asset_code12(e: &Env, prefix: &[u8], counter: u32) -> [u8; 12] {
        let mut digits = [0u8; 10];
        let mut ndigits = 0usize;
        let mut n = counter;
        loop {
            digits[ndigits] = b'0' + (n % 10) as u8;
            n /= 10;
            ndigits += 1;
            if n == 0 {
                break;
            }
        }

        if prefix.len() + ndigits > 12 {
            panic_with_error!(e, DealTokenFactoryError::CounterTooLarge);
        }

        let mut code = [0u8; 12];
        code[..prefix.len()].copy_from_slice(prefix);
        for (idx, i) in (prefix.len()..).zip((0..ndigits).rev()) {
            code[idx] = digits[i];
        }
        code
    }
}

// ################## ADMIN TRAITS ##################

#[contractimpl(contracttrait)]
impl Ownable for DealTokenFactory {}

#[cfg(test)]
mod test;
