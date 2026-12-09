#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TMPDIR="$(mktemp -d)"
trap 'rm -rf "$TMPDIR"' EXIT

bash -n "$SCRIPT_DIR/upgrade.sh"

eval "$(awk '/^verify_caller_is_admin\(\)/,/^}/' "$SCRIPT_DIR/upgrade.sh")"

mkdir -p "$TMPDIR/bin"
cat > "$TMPDIR/bin/soroban" << 'MOCKEOF'
#!/usr/bin/env bash
if [[ "$*" == *"install"* ]]; then
  echo "INSTALL_CALLED" > "$MOCK_LOG"
fi
if [[ "$*" == *"admin"* ]]; then
  echo ""$MOCK_ADMIN""
  exit 0
fi
exit 0
MOCKEOF
chmod +x "$TMPDIR/bin/soroban"

RPC_URL="https://example.invalid"
NETWORK_PASSPHRASE="Test"
CID="CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
ADMIN_A="GAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAWHF"
ADMIN_B="GBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB"

PATH="$TMPDIR/bin:$PATH" MOCK_ADMIN="$ADMIN_A" MOCK_LOG="$TMPDIR/log"   CALLER_ADDRESS="$ADMIN_A" verify_caller_is_admin "$CID" "learn-token" >/dev/null

if (PATH="$TMPDIR/bin:$PATH" MOCK_ADMIN="$ADMIN_A" MOCK_LOG="$TMPDIR/log"   CALLER_ADDRESS="$ADMIN_B" verify_caller_is_admin "$CID" "learn-token" 2>/dev/null); then
  echo "FAIL: expected admin mismatch to abort"
  exit 1
fi
if [ -f "$TMPDIR/log" ]; then
  echo "FAIL: soroban contract install was invoked despite admin mismatch"
  exit 1
fi

echo "PASS: all 2 upgrade.sh admin verification tests passed"
