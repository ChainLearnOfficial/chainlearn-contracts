#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
PASS=0
FAIL=0

assert_eq() {
    local desc="$1" expected="$2" actual="$3"
    if [ "$expected" = "$actual" ]; then
        echo "PASS: $desc"
        PASS=$((PASS + 1))
    else
        echo "FAIL: $desc (expected='$expected', actual='$actual')" >&2
        FAIL=$((FAIL + 1))
    fi
}

assert_contains() {
    local desc="$1" needle="$2" haystack="$3"
    if [[ "$haystack" == *"$needle"* ]]; then
        echo "PASS: $desc"
        PASS=$((PASS + 1))
    else
        echo "FAIL: $desc (missing '$needle')" >&2
        echo "  output: $haystack" >&2
        FAIL=$((FAIL + 1))
    fi
}

TMPDIR_TEST=$(mktemp -d)
trap 'rm -rf "$TMPDIR_TEST"' EXIT

# Syntax check all modified scripts
for f in verify.sh initialize.sh monitor.sh transfer-admin.sh; do
    bash -n "$REPO_ROOT/scripts/$f"
    PASS=$((PASS + 1))
    echo "PASS: bash -n scripts/$f"
done

# Setup mock binaries
MOCK_BIN="$TMPDIR_TEST/bin"
mkdir -p "$MOCK_BIN"
cat > "$MOCK_BIN/curl" << 'MOCK'
#!/usr/bin/env bash
exit 0
MOCK
chmod +x "$MOCK_BIN/curl"

cat > "$MOCK_BIN/cargo" << 'MOCK'
#!/usr/bin/env bash
exit 0
MOCK
chmod +x "$MOCK_BIN/cargo"

cat > "$MOCK_BIN/soroban" << 'MOCK'
#!/usr/bin/env bash
if [ "$1" = "config" ] && [ "$2" = "identity" ]; then
    echo "GAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAWHF"
    exit 0
fi
if [ "$1" = "contract" ] && [ "$2" = "fetch" ]; then
    echo "RPC error: connection refused to testnet" >&2
    exit 1
fi
if [ "$1" = "contract" ] && [ "$2" = "invoke" ]; then
    # Succeed on mutating calls, fail on read-only calls to simulate mid-run RPC failure
    for arg in "$@"; do
        if [ "$arg" = "initialize" ] || [ "$arg" = "transfer_admin" ]; then
            echo "ok"
            exit 0
        fi
    done
    echo "RPC timeout: simulated invoke failure" >&2
    exit 1
fi
exit 1
MOCK
chmod +x "$MOCK_BIN/soroban"

WORKDIR="$TMPDIR_TEST/work"
mkdir -p "$WORKDIR/scripts" "$WORKDIR/target/wasm32-unknown-unknown/release"
cp "$REPO_ROOT/scripts/verify.sh" "$REPO_ROOT/scripts/initialize.sh" "$REPO_ROOT/scripts/monitor.sh" "$REPO_ROOT/scripts/transfer-admin.sh" "$WORKDIR/scripts/"
cat > "$WORKDIR/scripts/optimize-wasm.sh" << 'MOCK'
#!/usr/bin/env bash
exit 0
MOCK
chmod +x "$WORKDIR/scripts/optimize-wasm.sh"

cat > "$WORKDIR/deployments-testnet.json" << 'JSON'
{
  "network": "testnet",
  "contracts": {
    "learn_token": "CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAABSC4",
    "credential_nft": "CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAD2KM",
    "progress_tracker": "CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAFCT4"
  }
}
JSON

# Test 1: verify.sh reports underlying soroban contract fetch stderr and exits 1
set +e
OUT=$(cd "$WORKDIR" && PATH="$MOCK_BIN:$PATH" ./scripts/verify.sh testnet 2>&1)
RC=$?
set -e
assert_eq "verify.sh exits 1 on fetch failure" "1" "$RC"
assert_contains "verify.sh prints underlying fetch error" "RPC error: connection refused to testnet" "$OUT"
assert_contains "verify.sh reaches final failure banner" "=== Verification Failed ===" "$OUT"

# Test 2: monitor.sh reports invoke failure, does not silently abort, exits 1 with UNHEALTHY
set +e
OUT=$(cd "$WORKDIR" && PATH="$MOCK_BIN:$PATH" ./scripts/monitor.sh testnet 2>&1)
RC=$?
set -e
assert_eq "monitor.sh exits 1 on invoke failure" "1" "$RC"
assert_contains "monitor.sh surfaces invoke stderr" "RPC timeout: simulated invoke failure" "$OUT"
assert_contains "monitor.sh reaches UNHEALTHY summary" "=== Status: UNHEALTHY ===" "$OUT"

# Test 3: initialize.sh surfaces failed admin read and reaches explicit error branch
set +e
OUT=$(cd "$WORKDIR" && PATH="$MOCK_BIN:$PATH" STELLAR_SECRET_KEY="SAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA" ./scripts/initialize.sh testnet 2>&1)
RC=$?
set -e
assert_eq "initialize.sh exits 1 on failed admin read" "1" "$RC"
assert_contains "initialize.sh surfaces invoke stderr" "RPC timeout: simulated invoke failure" "$OUT"
assert_contains "initialize.sh prints explicit did-not-initialize error" "Error: progress-tracker did not initialize." "$OUT"

# Test 4: transfer-admin.sh surfaces failed admin read and reaches explicit error branch
set +e
OUT=$(cd "$WORKDIR" && PATH="$MOCK_BIN:$PATH" STELLAR_SECRET_KEY="SAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA" ./scripts/transfer-admin.sh testnet GAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAWHF 2>&1)
RC=$?
set -e
assert_eq "transfer-admin.sh exits 1 on failed admin read" "1" "$RC"
assert_contains "transfer-admin.sh surfaces invoke stderr" "RPC timeout: simulated invoke failure" "$OUT"
assert_contains "transfer-admin.sh prints explicit transfer failure" "Error: Failed to transfer admin for progress-tracker." "$OUT"

echo ""
echo "SUMMARY: passed=$PASS failed=$FAIL"
[ "$FAIL" -eq 0 ]
