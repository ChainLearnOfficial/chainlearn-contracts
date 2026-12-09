#!/bin/bash
set -euo pipefail

# Checks compiled contract .wasm sizes against WASM_SIZE_LIMIT_KB.
# Usage: ./scripts/check-wasm-size.sh [--thresholds <file>] [--wasm-dir <dir>]

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
THRESHOLDS_FILE="${SCRIPT_DIR}/wasm-size-thresholds.env"
WASM_DIR="target/wasm32-unknown-unknown/release"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --thresholds)
      THRESHOLDS_FILE="$2"
      shift 2
      ;;
    --wasm-dir)
      WASM_DIR="$2"
      shift 2
      ;;
    *)
      echo "Unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

if [ -f "$THRESHOLDS_FILE" ]; then
  # shellcheck disable=SC1090
  source "$THRESHOLDS_FILE"
fi

LIMIT_KB="${WASM_SIZE_LIMIT_KB:-500}"

if [ ! -d "$WASM_DIR" ]; then
  echo "::error::WASM directory does not exist: $WASM_DIR" >&2
  exit 1
fi

echo -e "Contract\tSize (KB)\tLimit (KB)\tStatus"
echo "--------------------------------------------------------"

found=0
failed=0
while IFS= read -r file; do
  found=$((found + 1))
  size_bytes=$(stat -c%s "$file")
  size_kb=$(( (size_bytes + 1023) / 1024 ))
  filename=$(basename "$file")
  if [ "$size_kb" -gt "$LIMIT_KB" ]; then
    status="OVER LIMIT"
    failed=1
    echo "::error::WASM size regression: $filename is ${size_kb}KB (limit: ${LIMIT_KB}KB)"
  else
    status="OK"
  fi
  echo -e "${filename}\t${size_kb}\t${LIMIT_KB}\t${status}"
done < <(find "$WASM_DIR" -maxdepth 1 -name "*.wasm" ! -name "*.optimized.wasm" | sort)

if [ "$found" -eq 0 ]; then
  echo "::error::No .wasm artifacts found in $WASM_DIR" >&2
  exit 1
fi

if [ "$failed" -ne 0 ]; then
  echo "WASM size regression check FAILED (limit: ${LIMIT_KB}KB). See docs/wasm-size-audit.md to optimize or adjust scripts/wasm-size-thresholds.env." >&2
  exit 1
fi

echo "WASM size regression check PASSED (${found} contract(s) within ${LIMIT_KB}KB limit)."
