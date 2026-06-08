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
