#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TMPDIR="$(mktemp -d)"
trap 'rm -rf "$TMPDIR"' EXIT

bash -n "$SCRIPT_DIR/estimate-gas.sh"

eval "$(awk '/parse_thresholds_file\(\)/,/^[[:space:]]*}/' "$SCRIPT_DIR/estimate-gas.sh")"

cat > "$TMPDIR/valid.env" << 'ENVEOF'
# comment line
DEFAULT_GAS_LIMIT=100000000
GAS_LIMIT_create_course=50000000
ENVEOF
parse_thresholds_file "$TMPDIR/valid.env"
[ "$DEFAULT_GAS_LIMIT" = "100000000" ]
[ "$GAS_LIMIT_create_course" = "50000000" ]

cat > "$TMPDIR/evil.env" << ENVEOF
GAS_LIMIT_create_course=\$(touch "$TMPDIR/pwned")
ENVEOF
if parse_thresholds_file "$TMPDIR/evil.env" 2>/dev/null; then
  echo "FAIL: expected shell injection line to be rejected"
  exit 1
fi
if [ -f "$TMPDIR/pwned" ]; then
  echo "FAIL: arbitrary shell command was executed!"
  exit 1
fi

if [ -f "$SCRIPT_DIR/gas-thresholds.env" ]; then
  parse_thresholds_file "$SCRIPT_DIR/gas-thresholds.env"
fi

echo "PASS: all 3 estimate-gas.sh safe thresholds parser tests passed"
