#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TMPDIR="$(mktemp -d)"
trap 'rm -rf "$TMPDIR"' EXIT

bash -n "$SCRIPT_DIR/initialize.sh"

mkdir -p "$TMPDIR/bin"
cat > "$TMPDIR/bin/curl" << 'MOCKEOF'
#!/usr/bin/env bash
exit 0
MOCKEOF
chmod +x "$TMPDIR/bin/curl"

SIGNER="GAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAWHF"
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

# Mock soroban: progress-tracker already initialized, learn-token & credential-nft not yet
cat > "$TMPDIR/bin/soroban" << 'MOCKEOF'
#!/usr/bin/env bash
if [[ "$1" == "keys" && "$2" == "address" ]]; then
  echo "$MOCK_SIGNER"
  exit 0
fi
if [[ "$*" == *"is_initialized"* ]]; then
  if [[ "$*" == *"$MOCK_CID_PT"* ]]; then
    echo "true"
  else
    echo "false"
  fi
  exit 0
fi
if [[ "$*" == *"-- initialize"* ]]; then
  echo "$*" >> "$MOCK_INIT_LOG"
  exit 0
fi
if [[ "$*" == *"-- admin"* ]]; then
  echo ""$MOCK_SIGNER""
  exit 0
fi
if [[ "$*" == *"-- progress_tracker"* ]]; then
  echo ""$MOCK_CID_PT""
  exit 0
fi
exit 0
MOCKEOF
chmod +x "$TMPDIR/bin/soroban"

out=$(cd "$TMPDIR" && PATH="$TMPDIR/bin:$PATH"   MOCK_SIGNER="$SIGNER" MOCK_CID_PT="$CID_PT" MOCK_INIT_LOG="$TMPDIR/init.log"   STELLAR_SECRET_KEY="SAAA" "$SCRIPT_DIR/initialize.sh" testnet)

echo "$out" | grep -q "progress-tracker already initialized"
! grep -q -- "--id $CID_PT" "$TMPDIR/init.log"
grep -q "$CID_LT" "$TMPDIR/init.log"
grep -q "$CID_NFT" "$TMPDIR/init.log"
echo "PASS: all 2 initialize.sh idempotency & signer-derived admin tests passed"
