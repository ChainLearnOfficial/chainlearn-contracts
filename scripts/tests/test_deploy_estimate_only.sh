#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TMPDIR="$(mktemp -d)"
trap 'rm -rf "$TMPDIR"' EXIT

bash -n "$SCRIPT_DIR/deploy.sh"

mkdir -p "$TMPDIR/bin" "$TMPDIR/target/wasm32-unknown-unknown/release"
printf '1234567890' > "$TMPDIR/target/wasm32-unknown-unknown/release/learn_token.optimized.wasm"
printf '1234567890' > "$TMPDIR/target/wasm32-unknown-unknown/release/credential_nft.optimized.wasm"
printf '1234567890' > "$TMPDIR/target/wasm32-unknown-unknown/release/progress_tracker.optimized.wasm"

cat > "$TMPDIR/bin/curl" << 'MOCKEOF'
#!/usr/bin/env bash
exit 0
MOCKEOF
chmod +x "$TMPDIR/bin/curl"

cat > "$TMPDIR/bin/cargo" << 'MOCKEOF'
#!/usr/bin/env bash
echo "CARGO_CALLED" > "$MOCK_CARGO_LOG"
exit 99
MOCKEOF
chmod +x "$TMPDIR/bin/cargo"

out=$(cd "$TMPDIR" && PATH="$TMPDIR/bin:$PATH" MOCK_CARGO_LOG="$TMPDIR/cargo.log"   STELLAR_SECRET_KEY="SAAA" "$SCRIPT_DIR/deploy.sh" testnet --estimate-only)

if [ -f "$TMPDIR/cargo.log" ]; then
  echo "FAIL: cargo build was invoked during --estimate-only!"
  exit 1
fi
echo "$out" | grep -q "Skipping release build and WASM optimization (--estimate-only)"
echo "$out" | grep -q "Deployment Cost Estimation"
echo "$out" | grep -q "exiting without deploying"

echo "PASS: all 2 deploy.sh --estimate-only skip-build tests passed"
