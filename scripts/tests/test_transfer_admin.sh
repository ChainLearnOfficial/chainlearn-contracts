#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TMPDIR="$(mktemp -d)"
trap 'rm -rf "$TMPDIR"' EXIT

bash -n "$SCRIPT_DIR/transfer-admin.sh"

mkdir -p "$TMPDIR/bin"
cat > "$TMPDIR/bin/curl" << 'MOCKEOF'
#!/usr/bin/env bash
exit 0
MOCKEOF
chmod +x "$TMPDIR/bin/curl"

NEW_ADMIN="GAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAWHF"
CID_LT="CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
CID_NFT="CBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB"
CID_PT="CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC"

cat > "$TMPDIR/deployments-testnet.json" << JSONEOF
{
  "network": "testnet",
  "contracts": {
    "learn_token": "$CID_LT",
    "credential_nft": "$CID_NFT",
    "progress_tracker": "$CID_PT"
  }
}
JSONEOF

cat > "$TMPDIR/bin/soroban" << 'MOCKEOF'
#!/usr/bin/env bash
if [[ "$*" == *"pending_admin"* ]]; then
  if [[ "${MOCK_MISMATCH:-0}" == "1" ]]; then
    echo '""'
  else
    echo ""$MOCK_NEW_ADMIN""
  fi
  exit 0
fi
exit 0
MOCKEOF
chmod +x "$TMPDIR/bin/soroban"

out=$(cd "$TMPDIR" && PATH="$TMPDIR/bin:$PATH" MOCK_NEW_ADMIN="$NEW_ADMIN" STELLAR_SECRET_KEY="SAAA"   "$SCRIPT_DIR/transfer-admin.sh" testnet "$NEW_ADMIN")
echo "$out" | grep -q "progress-tracker two-step admin transfer initiated"
echo "$out" | grep -q "learn-token two-step admin transfer initiated"
echo "$out" | grep -q "credential-nft two-step admin transfer initiated"
echo "$out" | grep -q "accept_admin"
echo "$out" | grep -q "delay"

if (cd "$TMPDIR" && PATH="$TMPDIR/bin:$PATH" MOCK_NEW_ADMIN="$NEW_ADMIN" MOCK_MISMATCH=1 STELLAR_SECRET_KEY="SAAA"   "$SCRIPT_DIR/transfer-admin.sh" testnet "$NEW_ADMIN" >/dev/null 2>&1); then
  echo "FAIL: expected failure on mismatched pending_admin"
  exit 1
fi

echo "PASS: all 2 transfer-admin.sh tests passed"
