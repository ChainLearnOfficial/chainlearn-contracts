#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
PASS=0
FAIL=0

assert_contains() {
    local desc="$1" needle="$2" haystack="$3"
    if [[ "$haystack" == *"$needle"* ]]; then
        echo "PASS: $desc"
        PASS=$((PASS + 1))
    else
        echo "FAIL: $desc (missing '$needle')" >&2
        FAIL=$((FAIL + 1))
    fi
}

assert_not_contains() {
    local desc="$1" needle="$2" haystack="$3"
    if [[ "$haystack" != *"$needle"* ]]; then
        echo "PASS: $desc"
        PASS=$((PASS + 1))
    else
        echo "FAIL: $desc (unexpected '$needle')" >&2
        FAIL=$((FAIL + 1))
    fi
}

# 1. Syntax check
bash -n "$REPO_ROOT/scripts/upgrade.sh"
echo "PASS: bash -n scripts/upgrade.sh"
PASS=$((PASS + 1))

# 2. Extract and run upgrade_contract against a mock soroban CLI
TMPDIR_TEST=$(mktemp -d)
trap 'rm -rf "$TMPDIR_TEST"' EXIT

MOCK_BIN="$TMPDIR_TEST/bin"
mkdir -p "$MOCK_BIN"
CALL_LOG="$TMPDIR_TEST/calls.log"
: > "$CALL_LOG"

cat > "$MOCK_BIN/soroban" << MOCK
#!/usr/bin/env bash
echo "\$*" >> "$CALL_LOG"
if [ "\$1" = "keys" ] && [ "\$2" = "address" ]; then
    echo "GAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAWHF"
    exit 0
fi
echo "1"
exit 0
MOCK
chmod +x "$MOCK_BIN/soroban"

# Extract upgrade_contract function body and exercise all 3 contract labels
FUNC_FILE="$TMPDIR_TEST/func.sh"
sed -n '/^upgrade_contract() {/,/^}/p' "$REPO_ROOT/scripts/upgrade.sh" > "$FUNC_FILE"

PATH="$MOCK_BIN:$PATH" \
STELLAR_SECRET_KEY="SAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA" \
RPC_URL="https://soroban-testnet.stellar.org:443" \
NETWORK_PASSPHRASE="Test SDF Network ; September 2015" \
bash -c '
    set -euo pipefail
    source "'"$FUNC_FILE"'"
    upgrade_contract "CCREDID" "deadbeef" "credential-nft"
    upgrade_contract "CPROGID" "cafebabe" "progress-tracker"
    upgrade_contract "CTOKENID" "feedface" "learn-token"
' >/dev/null

CRED_LINE=$(grep "CCREDID.*upgrade " "$CALL_LOG" | grep "new_wasm_hash")
PROG_LINE=$(grep "CPROGID.*upgrade " "$CALL_LOG" | grep "new_wasm_hash")
TOKEN_LINE=$(grep "CTOKENID.*upgrade " "$CALL_LOG" | grep "new_wasm_hash")

assert_contains "credential-nft upgrade passes --caller" "--caller GAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAWHF" "$CRED_LINE"
assert_contains "progress-tracker upgrade passes --caller" "--caller GAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAWHF" "$PROG_LINE"
assert_not_contains "learn-token upgrade omits --caller" "--caller" "$TOKEN_LINE"

# 3. Verify docs/upgrade-guide.md includes --caller on pause, unpause, and upgrade snippets
GUIDE="$(cat "$REPO_ROOT/docs/upgrade-guide.md")"
assert_contains "upgrade-guide pause includes --caller" $'pause \\\n    --caller <ADMIN_ADDRESS>' "$GUIDE"
assert_contains "upgrade-guide unpause includes --caller" $'unpause \\\n    --caller <ADMIN_ADDRESS>' "$GUIDE"
assert_contains "upgrade-guide Option A upgrade includes --caller" $'upgrade \\\n    --caller <ADMIN_ADDRESS> \\\n    --new_wasm_hash "$NEW_WASM_HASH"' "$GUIDE"
assert_contains "upgrade-guide rollback upgrade includes --caller" $'upgrade \\\n    --caller <ADMIN_ADDRESS> \\\n    --new_wasm_hash "$OLD_WASM_HASH"' "$GUIDE"

echo ""
echo "SUMMARY: passed=$PASS failed=$FAIL"
[ "$FAIL" -eq 0 ]
