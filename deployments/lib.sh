# Shared helpers for the deployment recipes. Sourced by justfile recipes.
# Reads inputs from config.json; reads/writes deployed addresses in <network>.json.
# Requires: jq.

LIB_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CONFIG="$LIB_DIR/config.json"

# cfg <key> [default]
# Returns config.json[key]. An env var named after the UPPERCASED key overrides it
# (e.g. `USDC=C... just deploy-deposit-manager`). Falls back to [default] when empty.
cfg() {
    local k="$1" def="${2:-}" env_k val
    env_k=$(printf '%s' "$k" | tr '[:lower:]' '[:upper:]')
    if [ -n "${!env_k:-}" ]; then printf '%s' "${!env_k}"; return; fi
    val=$(jq -r --arg k "$k" '.[$k] // ""' "$CONFIG" 2>/dev/null)
    printf '%s' "${val:-$def}"
}

# addr <network> <key>
# Returns a previously-saved deployed address, or empty string if not recorded yet.
addr() {
    local net="$1" k="$2" file
    file="$LIB_DIR/$net.json"
    [ -f "$file" ] || return 0
    jq -r --arg k "$k" '.[$k] // ""' "$file" 2>/dev/null
}

# latest_ledger <network>
# Prints the current ledger sequence via soroban RPC (used for allowance expiration).
# Uses config `rpc_url` if set, else a per-network default.
latest_ledger() {
    local net="$1" url
    url=$(cfg rpc_url)
    if [ -z "$url" ]; then
        case "$net" in
            testnet)        url="https://soroban-testnet.stellar.org" ;;
            futurenet)      url="https://rpc-futurenet.stellar.org" ;;
            mainnet|public) echo "set \"rpc_url\" in config.json for network '$net'" >&2; return 1 ;;
            *)              echo "set \"rpc_url\" in config.json for network '$net'" >&2; return 1 ;;
        esac
    fi
    curl -s -X POST "$url" -H 'Content-Type: application/json' \
        -d '{"jsonrpc":"2.0","id":1,"method":"getLatestLedger"}' | jq -r '.result.sequence'
}

# save_addr <network> <key> <value>
# Upserts key=value into <network>.json (created if absent) and echoes what it wrote.
save_addr() {
    local net="$1" k="$2" v="$3" file tmp
    file="$LIB_DIR/$net.json"
    [ -f "$file" ] || echo '{}' > "$file"
    tmp=$(mktemp)
    jq --arg k "$k" --arg v "$v" '.[$k] = $v' "$file" > "$tmp" && mv "$tmp" "$file"
    echo "  saved $k = $v -> ${file#"$LIB_DIR/"}"
}

# ── verifier signatures (deposit/withdrawal claims) ─────────────────────────
# Managers gate claim_request on an ed25519 signature over a domain-separated digest
# of (request_id, user, amount), checked against the on-chain `verifier` pubkey.
# A Stellar key IS an ed25519 keypair, so we sign with a stellar-cli identity: the
# contract computes the digest (so the encoding always matches), and we sign it with
# the identity's key. The signer's pubkey must equal the manager's `verifier` — for
# `playground` it does (its address decodes to the configured verifier).

# strkey_to_seed <S...secret>
# Decodes a Stellar ed25519 secret-seed strkey to its raw 32-byte seed (hex).
strkey_to_seed() {
    python3 - "$1" <<'PY'
import sys, base64
s = sys.argv[1]
raw = base64.b32decode(s + "=" * ((8 - len(s) % 8) % 8))
sys.stdout.write(raw[1:33].hex())   # drop version byte, take the 32-byte seed
PY
}

# strkey_to_pubkey <G...address>
# Decodes a Stellar ed25519 account strkey to its raw 32-byte public key (hex).
strkey_to_pubkey() {
    python3 - "$1" <<'PY'
import sys, base64
s = sys.argv[1]
raw = base64.b32decode(s + "=" * ((8 - len(s) % 8) % 8))
sys.stdout.write(raw[1:33].hex())   # drop version byte, take the 32-byte pubkey
PY
}

# _seed_pem <seed-hex> <out-pem>
# Writes a PKCS#8 PEM for the ed25519 key with raw 32-byte seed `seed-hex`.
# (302e0201...0420 is the fixed PKCS#8 header for an Ed25519 private key.)
_seed_pem() {
    printf '302e020100300506032b657004220420%s' "$1" | xxd -r -p | \
        { printf -- '-----BEGIN PRIVATE KEY-----\n'; base64; printf -- '-----END PRIVATE KEY-----\n'; } > "$2"
}

# ed25519_pubkey <stellar-account>
# Prints the raw 32-byte ed25519 public key (hex) of a stellar-cli identity.
ed25519_pubkey() {
    local pem; pem=$(mktemp)
    _seed_pem "$(strkey_to_seed "$(stellar keys secret "$1")")" "$pem"
    openssl pkey -in "$pem" -pubout -outform DER 2>/dev/null | tail -c 32 | xxd -p | tr -d '\n'
    rm -f "$pem"
}

# sign_digest <stellar-account> <digest-hex>
# Signs the raw 32-byte `digest` with the identity's ed25519 key using pure EdDSA
# (RFC 8032) — identical to the contract's ed25519_verify. Prints the 64-byte sig (hex).
sign_digest() {
    local pem msg; pem=$(mktemp); msg=$(mktemp)
    _seed_pem "$(strkey_to_seed "$(stellar keys secret "$1")")" "$pem"
    printf '%s' "$2" | xxd -r -p > "$msg"   # real file: Ed25519 one-shot can't read stdin
    openssl pkeyutl -sign -inkey "$pem" -rawin -in "$msg" | xxd -p | tr -d '\n'
    rm -f "$pem" "$msg"
}

# sign_claim <manager-id> <network> <request_id> <signer-account>
# Fetches the queued request, asks the manager for its claim digest, signs it with
# `signer`, and prints the signature plus a ready-to-run claim_request invocation.
# All on-chain reads are read-only (nothing is submitted).
sign_claim() {
    local id="$1" net="$2" rid="$3" signer="$4" acct req user amount claimed digest sig pubkey verifier
    acct=$(cfg account)
    req=$(stellar contract invoke --id "$id" --source-account "$acct" --network "$net" --send=no \
            -- get_request --request_id "$rid")
    user=$(printf '%s' "$req" | jq -r '.user')
    amount=$(printf '%s' "$req" | jq -r '.amount')
    claimed=$(printf '%s' "$req" | jq -r '.claimed')
    if [ "$claimed" = "true" ]; then echo "WARNING: request $rid is already claimed" >&2; fi
    digest=$(stellar contract invoke --id "$id" --source-account "$acct" --network "$net" --send=no \
            -- digest --request_id "$rid" --sender "$user" --amount "$amount" | jq -r '.')
    sig=$(sign_digest "$signer" "$digest")
    pubkey=$(ed25519_pubkey "$signer")
    verifier=$(stellar contract invoke --id "$id" --source-account "$acct" --network "$net" --send=no \
            -- verifier | jq -r '.')
    if [ "$pubkey" != "$verifier" ]; then
        echo "WARNING: signer pubkey ($pubkey) != manager verifier ($verifier) — claim will fail" >&2
    fi
    echo "request $rid  user=$user  amount=$amount  digest=$digest"
    echo "signature: $sig"
    echo "claim:  stellar contract invoke --id $id --source-account $acct --network $net \\"
    echo "            -- claim_request --request_id $rid --verifier_signature $sig"
}
