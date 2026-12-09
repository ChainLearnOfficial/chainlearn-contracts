#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TMPDIR="$(mktemp -d)"
trap 'rm -rf "$TMPDIR"' EXIT

bash -n "$SCRIPT_DIR/deploy.sh"

eval "$(awk '/^validate_contract_id\(\)/,/^}/' "$SCRIPT_DIR/deploy.sh")"
eval "$(awk '/^save_partial_state\(\)/,/^}/' "$SCRIPT_DIR/deploy.sh")"

NETWORK="testnet"
PARTIAL_STATE_FILE="$TMPDIR/partial.json"

VALID_CID="CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
validate_contract_id "learn-token" "$VALID_CID"
LEARN_TOKEN_ID="$VALID_CID"
CREDENTIAL_NFT_ID=""
PROGRESS_TRACKER_ID=""
save_partial_state
jq -e --arg cid "$VALID_CID" '.contracts.learn_token == $cid and .network == "testnet"' "$PARTIAL_STATE_FILE" >/dev/null

if validate_contract_id "learn-token" $'warning: "bad"
CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA' 2>/dev/null; then
  echo "FAIL: expected multi-line output to be rejected"
  exit 1
fi

if validate_contract_id "learn-token" "NOT_A_CONTRACT_ID" 2>/dev/null; then
  echo "FAIL: expected invalid ID to be rejected"
  exit 1
fi

echo "PASS: all 3 deploy.sh partial-state validation tests passed"
