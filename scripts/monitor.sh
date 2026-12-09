#!/usr/bin/env bash
set -euo pipefail

# ──────────────────────────────────────────────────────────────────────────────
# monitor.sh — Monitor ChainLearn contracts health
# ──────────────────────────────────────────────────────────────────────────────
#
# Usage:
#   ./scripts/monitor.sh testnet
#   ./scripts/monitor.sh mainnet
#
# Prerequisites:
#   - soroban CLI installed (v21+)
#   - jq installed
#   - Contract must be deployed first (run deploy.sh)
# ──────────────────────────────────────────────────────────────────────────────

if ! command -v jq &>/dev/null; then
    echo "Error: jq is required but not installed."
    exit 1
fi

NETWORK="${1:-testnet}"

if [ "$NETWORK" = "testnet" ]; then
    RPC_URL="https://soroban-testnet.stellar.org:443"
    NETWORK_PASSPHRASE="Test SDF Network ; September 2015"
elif [ "$NETWORK" = "mainnet" ]; then
    RPC_URL="https://soroban-rpc.mainnet.stellar.gateway.fm:443"
    NETWORK_PASSPHRASE="Public Global Stellar Network ; September 2015"
else
    echo "Error: Unknown network '$NETWORK'. Use 'testnet' or 'mainnet'."
    exit 1
fi

# Load deployment info
DEPLOY_FILE="deployments-${NETWORK}.json"
if [ ! -f "$DEPLOY_FILE" ]; then
    echo "Error: Deployment file '$DEPLOY_FILE' not found."
    echo "Run ./scripts/deploy.sh $NETWORK first."
    exit 1
fi

LEARN_TOKEN_ID=$(jq -r '.contracts.learn_token' "$DEPLOY_FILE")
CREDENTIAL_NFT_ID=$(jq -r '.contracts.credential_nft' "$DEPLOY_FILE")
PROGRESS_TRACKER_ID=$(jq -r '.contracts.progress_tracker' "$DEPLOY_FILE")

if [[ -z "$LEARN_TOKEN_ID" || -z "$CREDENTIAL_NFT_ID" || -z "$PROGRESS_TRACKER_ID" ]]; then
    echo "Error: One or more contract IDs are missing from $DEPLOY_FILE."
    exit 1
fi

echo "=== ChainLearn Contract Health Monitor ==="
echo "Network: $NETWORK"
echo ""

echo "Verifying RPC reachability..."
if ! curl -s --max-time 10 "$RPC_URL" > /dev/null; then
    echo "Error: RPC endpoint $RPC_URL is not reachable."
    exit 1
fi
echo "RPC reachable."
echo ""

read_contract_value() {
    local contract_id="$1"
    local function_name="$2"
    soroban contract invoke \
        --id "$contract_id" \
        --rpc-url "$RPC_URL" \
        --network-passphrase "$NETWORK_PASSPHRASE" \
        -- \
        "$function_name" 2>/dev/null | tr -d '"' || true
}

HEALTHY=true

check_health() {
    local label="$1"
    local contract_id="$2"

    echo "Checking $label ($contract_id)..."

    local initialized
    initialized=$(read_contract_value "$contract_id" "is_initialized")
    if [ "$initialized" != "true" ]; then
        echo "  [ERROR] Not initialized!"
        HEALTHY=false
    else
        echo "  [OK] Initialized"
    fi

    local admin
    admin=$(read_contract_value "$contract_id" "admin")
    if [ -z "$admin" ]; then
        echo "  [ERROR] Admin not set or unreachable!"
        HEALTHY=false
    else
        echo "  [OK] Admin: $admin"
    fi

    # Pause state check (only learn-token exports is_paused)
    if [ "$label" = "learn-token" ]; then
        local paused
        paused=$(read_contract_value "$contract_id" "is_paused")
        if [ "$paused" = "true" ]; then
            echo "  [WARN] Pause state: PAUSED (contract operations are paused)"
        elif [ "$paused" = "false" ]; then
            echo "  [OK] Pause state: Unpaused (active)"
        else
            echo "  [ERROR] Pause state unreachable!"
            HEALTHY=false
        fi
    else
        echo "  [INFO] Pause state: not exported by $label"
    fi

    # Admin transfer pending check (#605)
    local pending
    pending=$(read_contract_value "$contract_id" "pending_admin")
    if [ -n "$pending" ] && [ "$pending" != "null" ] && [ "$pending" != "None" ] && [ "$pending" != "()" ] && [ "$pending" != "void" ]; then
        echo "  [WARN] Pending admin transfer detected: $pending"
    else
        echo "  [OK] No admin transfer pending"
    fi
}

echo "=== Contract Health & State Checks ==="
check_health "progress-tracker" "$PROGRESS_TRACKER_ID"
check_health "learn-token" "$LEARN_TOKEN_ID"
check_health "credential-nft" "$CREDENTIAL_NFT_ID"
echo ""

echo "=== Verifying Cross-Contract Wiring ==="
# Verify learn-token points to progress-tracker (#605)
LT_TRACKER=$(read_contract_value "$LEARN_TOKEN_ID" "progress_tracker")
if [ "$LT_TRACKER" = "$PROGRESS_TRACKER_ID" ]; then
    echo "  [OK] learn-token wired to progress-tracker ($PROGRESS_TRACKER_ID)"
elif [ -z "$LT_TRACKER" ]; then
    echo "  [ERROR] learn-token progress_tracker address unreachable!"
    HEALTHY=false
else
    echo "  [ERROR] learn-token progress_tracker mismatch! Expected: $PROGRESS_TRACKER_ID, Got: $LT_TRACKER"
    HEALTHY=false
fi

# Verify credential-nft points to progress-tracker (#605)
NFT_TRACKER=$(read_contract_value "$CREDENTIAL_NFT_ID" "progress_tracker")
if [ "$NFT_TRACKER" = "$PROGRESS_TRACKER_ID" ]; then
    echo "  [OK] credential-nft wired to progress-tracker ($PROGRESS_TRACKER_ID)"
elif [ -z "$NFT_TRACKER" ]; then
    echo "  [ERROR] credential-nft progress_tracker address unreachable!"
    HEALTHY=false
else
    echo "  [ERROR] credential-nft progress_tracker mismatch! Expected: $PROGRESS_TRACKER_ID, Got: $NFT_TRACKER"
    HEALTHY=false
fi
echo ""

echo "=== Contract Specific Metrics ==="
# 1. learn-token metrics
echo "learn-token metrics:"
TOTAL_SUPPLY=$(read_contract_value "$LEARN_TOKEN_ID" "total_supply")
if [ -z "$TOTAL_SUPPLY" ]; then
    echo "  [ERROR] learn-token total_supply is unreachable!"
    HEALTHY=false
else
    echo "  [OK] total_supply: $TOTAL_SUPPLY"
fi

ADMIN_ADDR=$(read_contract_value "$LEARN_TOKEN_ID" "admin")
if [ -n "$ADMIN_ADDR" ]; then
    ADMIN_BALANCE=$(soroban contract invoke \
        --id "$LEARN_TOKEN_ID" \
        --rpc-url "$RPC_URL" \
        --network-passphrase "$NETWORK_PASSPHRASE" \
        -- \
        balance --address "$ADMIN_ADDR" 2>/dev/null | tr -d '"' || true)
    
    if [ -z "$ADMIN_BALANCE" ]; then
        echo "  [ERROR] admin balance is unreachable!"
        HEALTHY=false
    else
        echo "  [OK] admin balance: $ADMIN_BALANCE"
    fi
fi

# 2. credential-nft metrics
echo "credential-nft metrics:"
TOTAL_CREDS=$(read_contract_value "$CREDENTIAL_NFT_ID" "get_total_credentials_count")
if [ -n "$TOTAL_CREDS" ] && [ "$TOTAL_CREDS" != "null" ]; then
    echo "  [OK] total credentials: $TOTAL_CREDS"
else
    echo "  [ERROR] credential-nft get_total_credentials_count is unreachable!"
    HEALTHY=false
fi

NFT_STORAGE=$(read_contract_value "$CREDENTIAL_NFT_ID" "get_storage_size")
if [ -n "$NFT_STORAGE" ] && [ "$NFT_STORAGE" != "null" ]; then
    echo "  [OK] storage size: $NFT_STORAGE"
else
    echo "  [ERROR] credential-nft get_storage_size is unreachable!"
    HEALTHY=false
fi

# 3. progress-tracker metrics
echo "progress-tracker metrics:"
PT_VERSION=$(read_contract_value "$PROGRESS_TRACKER_ID" "contract_version")
if [ -n "$PT_VERSION" ] && [ "$PT_VERSION" != "null" ]; then
    echo "  [OK] contract_version: $PT_VERSION"
else
    echo "  [ERROR] progress-tracker contract_version is unreachable!"
    HEALTHY=false
fi

PT_STORAGE=$(read_contract_value "$PROGRESS_TRACKER_ID" "get_storage_size")
if [ -n "$PT_STORAGE" ] && [ "$PT_STORAGE" != "null" ]; then
    echo "  [OK] storage size: $PT_STORAGE"
else
    echo "  [ERROR] progress-tracker get_storage_size is unreachable!"
    HEALTHY=false
fi

echo ""
if [ "$HEALTHY" = true ]; then
    echo "=== Status: HEALTHY ==="
    exit 0
else
    echo "=== Status: UNHEALTHY ==="
    exit 1
fi
