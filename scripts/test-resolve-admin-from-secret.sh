#!/usr/bin/env bash
set -euo pipefail

# Unit tests for #767: verify initialize.sh and upgrade.sh derive the
# admin/caller address strictly from STELLAR_SECRET_KEY and never from a
# pre-existing local `default` soroban identity.

TMP_DIR=$(mktemp -d)
trap 'rm -rf "$TMP_DIR"' EXIT

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
FAKE_BIN="$TMP_DIR/bin"
mkdir -p "$FAKE_BIN"

EXPECTED_ADDR="GAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAWHF"
WRONG_DEFAULT_ADDR="GBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBQ7V"
TEST_SECRET="SAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
CID_LT="CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
CID_CN="CBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB"
CID_PT="CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC"

# Stub curl so RPC reachability check succeeds offline
cat > "$FAKE_BIN/curl" << 'CURL_EOF'
#!/usr/bin/env bash
exit 0
CURL_EOF
chmod +x "$FAKE_BIN/curl"

# Stub soroban:
# - fails or returns WRONG_DEFAULT_ADDR if `default` identity is ever queried
# - stores ephemeral secret key inside $XDG_CONFIG_HOME and returns EXPECTED_ADDR
# - logs every `contract invoke` call so we can assert --admin
INVOCATIONS_LOG="$TMP_DIR/invocations.log"
cat > "$FAKE_BIN/soroban" << SOROBAN_EOF
#!/usr/bin/env bash
set -euo pipefail
if [[ "\$*" == *"identity address default"* || "\$*" == *"keys address default"* ]]; then
    echo "$WRONG_DEFAULT_ADDR"
    exit 0
fi
if [[ "\$1" == "keys" && "\$2" == "add" ]]; then
    read -r sk
    if [[ "\$sk" == "$TEST_SECRET" ]]; then
        mkdir -p "\${XDG_CONFIG_HOME}/soroban"
        echo "$EXPECTED_ADDR" > "\${XDG_CONFIG_HOME}/soroban/\$3"
        exit 0
    fi
    exit 1
fi
if [[ "\$1" == "keys" && "\$2" == "address" ]]; then
    cat "\${XDG_CONFIG_HOME}/soroban/\$3"
    exit 0
fi
if [[ "\$1" == "contract" && "\$2" == "invoke" ]]; then
    echo "\$*" >> "$INVOCATIONS_LOG"
    if [[ "\$*" == *"-- admin"* ]]; then
        echo "\"$EXPECTED_ADDR\""
    elif [[ "\$*" == *"-- progress_tracker"* ]]; then
        echo "\"$CID_PT\""
    fi
    exit 0
fi
exit 1
SOROBAN_EOF
chmod +x "$FAKE_BIN/soroban"

# Syntax check both scripts
bash -n "$REPO_ROOT/scripts/initialize.sh"
bash -n "$REPO_ROOT/scripts/upgrade.sh"

# Test 1: initialize.sh succeeds with only STELLAR_SECRET_KEY (no default identity)
# and passes EXPECTED_ADDR (never WRONG_DEFAULT_ADDR) to all 3 initialize calls.
WORK="$TMP_DIR/work"
mkdir -p "$WORK"
cat > "$WORK/deployments-testnet.json" << JSON_EOF
{
  "network": "testnet",
  "deployed_at": "2026-12-09T00:00:00Z",
  "contracts": {
    "learn_token": "$CID_LT",
    "credential_nft": "$CID_CN",
    "progress_tracker": "$CID_PT"
  }
}
JSON_EOF

(
    cd "$WORK"
    PATH="$FAKE_BIN:$PATH" STELLAR_SECRET_KEY="$TEST_SECRET" bash "$REPO_ROOT/scripts/initialize.sh" testnet >/dev/null
)

grep -q -- "--admin $EXPECTED_ADDR" "$INVOCATIONS_LOG"
if grep -q -- "$WRONG_DEFAULT_ADDR" "$INVOCATIONS_LOG"; then
    echo "FAIL: initialize.sh leaked default identity address!" >&2
    exit 1
fi
ADMIN_CALL_COUNT=$(grep -c -- "--admin $EXPECTED_ADDR" "$INVOCATIONS_LOG")
if [[ "$ADMIN_CALL_COUNT" -ne 3 ]]; then
    echo "FAIL: expected 3 --admin $EXPECTED_ADDR calls, got $ADMIN_CALL_COUNT" >&2
    exit 1
fi

# Test 2: Invalid STELLAR_SECRET_KEY fails with accurate error and NEVER suggests setting STELLAR_SECRET_KEY for a missing identity
set +e
ERR_OUT=$(cd "$WORK" && PATH="$FAKE_BIN:$PATH" STELLAR_SECRET_KEY="INVALID_KEY" bash "$REPO_ROOT/scripts/initialize.sh" testnet 2>&1)
ERR_RC=$?
set -e
if [[ "$ERR_RC" -eq 0 ]]; then
    echo "FAIL: expected non-zero exit for invalid STELLAR_SECRET_KEY" >&2
    exit 1
fi
if echo "$ERR_OUT" | grep -qi "or set STELLAR_SECRET_KEY"; then
    echo "FAIL: misleading error message still present: $ERR_OUT" >&2
    exit 1
fi

# Test 3: verify neither initialize.sh nor upgrade.sh queries `default` identity
if grep -q "identity address default" "$REPO_ROOT/scripts/initialize.sh" "$REPO_ROOT/scripts/upgrade.sh"; then
    echo "FAIL: default identity lookup still present" >&2
    exit 1
fi

echo "PASS: 3/3 tests passed for #767 (admin/caller derived strictly from STELLAR_SECRET_KEY)"
