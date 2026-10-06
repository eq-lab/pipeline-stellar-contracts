# Shared helpers for the deployment recipes. Sourced by justfile recipes.
#
# Everything is scoped to a network selected by the NETWORK env var (default
# futurenet). Per-network inputs live in   networks/<network>/config.json   and
# deployed addresses are read/written in   networks/<network>/addresses.json .
# Requires: jq.

LIB_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
NETWORK="${NETWORK:-futurenet}"
NET_DIR="$LIB_DIR/networks/$NETWORK"
CONFIG="$NET_DIR/config.json"
ADDRESSES="$NET_DIR/addresses.json"

# cfg <dotted.key> [default]
# Returns config.json[key], where `key` may be a dotted path into a subconfig
# (e.g. `deposit_manager.verifier`). An env var named after the UPPERCASED key
# with dots turned into underscores overrides it (e.g. DEPOSIT_MANAGER_VERIFIER,
# or USDC). Falls back to [default] when empty/absent.
cfg() {
    local k="$1" def="${2:-}" env_k val
    env_k=$(printf '%s' "$k" | tr 'a-z.' 'A-Z_')
    if [ -n "${!env_k:-}" ]; then printf '%s' "${!env_k}"; return; fi
    val=$(jq -r --arg k "$k" 'getpath($k | split(".")) // "" | tostring' "$CONFIG" 2>/dev/null)
    [ "$val" = "null" ] && val=""
    printf '%s' "${val:-$def}"
}

# access_accounts <role>
# Prints one "address<TAB>delay" line per account configured to hold AM role
# <role>, read from the `access.<role>` config array — a JSON array of
# {address, delay} objects, since a role may be granted to more than one
# account (e.g. several trustees). An entry with an absent delay defaults to 0.
# An entry with an empty/absent address is skipped entirely — no fallback to
# any default account, so a role left unconfigured is simply never granted
# rather than silently landing on the deployer/issuer key.
access_accounts() {
    local role="$1" rows
    # Joined with "|", not a real TSV: bash's `read` treats tab as IFS-whitespace
    # and silently collapses/strips leading empty fields, which would swallow an
    # intentionally-empty address.
    rows=$(jq -r --arg r "$role" \
        '(.access[$r] // []) | .[] | (.address // "") + "|" + ((.delay // 0) | tostring)' \
        "$CONFIG" 2>/dev/null)
    [ -z "$rows" ] && return 0
    printf '%s\n' "$rows" | while IFS='|' read -r addr delay; do
        [ -n "$addr" ] && printf '%s\t%s\n' "$addr" "$delay"
    done
    return 0   # the while's last test can be false (e.g. a skipped blank address);
               # that must not read as this function's own failure under `set -e`
}

# addr <key>
# Returns a previously-saved deployed address for the active network, or empty.
addr() {
    [ -f "$ADDRESSES" ] || return 0
    jq -r --arg k "$1" '.[$k] // ""' "$ADDRESSES" 2>/dev/null
}

# save_addr <key> <value>
# Upserts key=value into the active network's addresses.json (created if absent).
save_addr() {
    local k="$1" v="$2" tmp
    mkdir -p "$NET_DIR"
    [ -f "$ADDRESSES" ] || echo '{}' > "$ADDRESSES"
    tmp=$(mktemp)
    jq --arg k "$k" --arg v "$v" '.[$k] = $v' "$ADDRESSES" > "$tmp" && mv "$tmp" "$ADDRESSES"
    echo "  saved $k = $v -> ${ADDRESSES#"$LIB_DIR/"}"
}

# latest_ledger
# Prints the current ledger sequence via soroban RPC (used for allowance expiry).
# Uses config `rpc_url` if set, else a per-network default.
latest_ledger() {
    local url
    url=$(cfg rpc_url)
    if [ -z "$url" ]; then
        case "$NETWORK" in
            testnet)        url="https://soroban-testnet.stellar.org" ;;
            futurenet)      url="https://rpc-futurenet.stellar.org" ;;
            *)              echo "set \"rpc_url\" in config.json for network '$NETWORK'" >&2; return 1 ;;
        esac
    fi
    curl -s -X POST "$url" -H 'Content-Type: application/json' \
        -d '{"jsonrpc":"2.0","id":1,"method":"getLatestLedger"}' | jq -r '.result.sequence'
}

# submit <cmd...>
# Submits a stellar-cli transaction, retrying on transient network errors —
# sequence-number races, rate limiting, and timeouts that can occur when several
# transactions are sent in quick succession from a single account. stdout is
# passed through unchanged (so `id=$(submit stellar contract deploy ... | tail -n1)`
# still works); only transient failures are retried, everything else fails fast.
#   SUBMIT_RETRIES (default 8) and SUBMIT_DELAY seconds (default 6) tune it.
submit() {
    local n=1 max="${SUBMIT_RETRIES:-8}" delay="${SUBMIT_DELAY:-6}" out err rc tmp_err
    tmp_err=$(mktemp)
    while :; do
        if out=$("$@" 2>"$tmp_err"); then
            cat "$tmp_err" >&2
            rm -f "$tmp_err"
            printf '%s\n' "$out"
            return 0
        else
            rc=$?    # capture here: $? after `fi` would be the if-compound's status (0)
        fi
        err=$(cat "$tmp_err")
        if printf '%s' "$err" | grep -qiE 'not yet|finaliz|bad.?seq|txbadseq|try.?again|try_again_later|sequence|timed out|timeout|deadline|txtoolate|rate.?limit|\b(429|502|503|504)\b|submission failed|temporarily|client error \((connect|sendrequest)\)'; then
            if [ "$n" -ge "$max" ]; then
                echo "submit: still failing after $max attempts; giving up." >&2
                printf '%s\n' "$err" >&2
                rm -f "$tmp_err"
                return "$rc"
            fi
            echo "submit: transient error (attempt $n/$max) — retrying in ${delay}s..." >&2
            sleep "$delay"
            n=$((n + 1))
            continue
        fi
        # Non-transient failure: surface it and stop.
        printf '%s\n' "$err" >&2
        rm -f "$tmp_err"
        return "$rc"
    done
}

# am_exec <target> <function> <args-json>
# Relays an owner-gated call through AM.execute, signed by `account` with the AM
# admin (config `access_manager.admin`, else issuer) as caller. `args-json` is a
# JSON array of ScVals, e.g. '[{"address":"C..."},{"u32":5}]'.
am_exec() {
    local account admin access_manager
    account=$(cfg account)
    admin=$(cfg access_manager.admin); [ -z "$admin" ] && admin=$(stellar keys address "$account")
    access_manager=$(addr access_manager); [ -z "$access_manager" ] && access_manager=access-manager
    echo "  exec $2 on $1  args=$3  via AM ($access_manager)  caller=$admin"
    submit stellar contract invoke --id "$access_manager" --source-account "$account" --network "$NETWORK" \
        -- execute --target "$1" --function "$2" --args "$3" --caller "$admin"
}

# is_account <value>
# True when <value> is a G-address rather than a local Stellar key name.
is_account() {
    [[ "$1" =~ ^G[A-Z2-7]{55}$ ]]
}

# key_address <key-name|G...address>
# Resolves a config value that may be either a local Stellar key name or a
# G-address to the G-address.
key_address() {
    if is_account "$1"; then printf '%s' "$1"; else stellar keys address "$1"; fi
}

# strkey_to_pubkey <G...address>
# Decodes a Stellar ed25519 account strkey to its raw 32-byte public key (hex).
# Used to turn the configured `verifier` (a G-address) into the BytesN<32> the
# managers expect.
strkey_to_pubkey() {
    python3 - "$1" <<'PY'
import sys, base64
s = sys.argv[1]
raw = base64.b32decode(s + "=" * ((8 - len(s) % 8) % 8))
sys.stdout.write(raw[1:33].hex())   # drop version byte, take the 32-byte pubkey
PY
}
