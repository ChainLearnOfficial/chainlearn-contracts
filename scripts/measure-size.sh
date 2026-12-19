#!/bin/bash
set -euo pipefail

FAIL_ON_LIMIT=0
for arg in "$@"; do
    case "$arg" in
        --fail) FAIL_ON_LIMIT=1 ;;
        *)
            echo "Unknown argument: $arg" >&2
            exit 1
            ;;
    esac
done

echo "Building contracts for size measurement..."
cargo build --target wasm32-unknown-unknown --release --workspace

WASM_DIR="target/wasm32-unknown-unknown/release"
TARGET_LIMIT_KB="${WASM_SIZE_LIMIT_KB:-500}"
OPTIMIZE_SUGGESTION="Consider using 'soroban contract optimize' or reducing dependencies to lower contract size."

echo -e "\nContract\tSize (KB)\tStatus"
echo "------------------------------------------------"

if [ ! -d "$WASM_DIR" ]; then
    echo "Directory $WASM_DIR does not exist. Build may have failed."
    exit 1
fi

while IFS= read -r file; do
    size=$(du -k "$file" | cut -f1)
    filename=$(basename "$file")
    echo -e "${filename}\t${size}\tRAW"
done < <(find "$WASM_DIR" -maxdepth 1 -name "*.wasm" ! -name "*.optimized.wasm" | sort)

# Sizes after the optimization passes applied at deploy time (#344).
# See docs/wasm-size-audit.md for the full breakdown. This is the artifact
# the budget enforces, because it is what deploy.sh uploads.
echo -e "\nAfter optimize-wasm.sh (what deploy.sh uploads):"
"$(dirname "$0")/optimize-wasm.sh"

over_limit=0
while IFS= read -r file; do
    size=$(du -k "$file" | cut -f1)
    filename=$(basename "$file")
    if [ "$size" -gt "$TARGET_LIMIT_KB" ]; then
        status="OVER LIMIT"
        suggestion="$OPTIMIZE_SUGGESTION"
        over_limit=1
    else
        status="OK"
        suggestion=""
    fi
    echo -e "${filename}\t${size}\t${status}"
    if [ -n "$suggestion" ]; then
        echo "  -> $suggestion"
    fi
done < <(find "$WASM_DIR" -maxdepth 1 -name "*.optimized.wasm" | sort)

if [ "$FAIL_ON_LIMIT" -eq 1 ] && [ "$over_limit" -ne 0 ]; then
    echo "WASM size budget exceeded (limit: ${TARGET_LIMIT_KB}KB)." >&2
    exit 1
fi
echo -e "\nWith STRIP_SPEC_DOCS=1 (spec doc comments removed):"
"$(dirname "$0")/optimize-wasm.sh" --strip-docs
# Leave the default (docs kept) artifacts in place for deploy/verify.
"$(dirname "$0")/optimize-wasm.sh" >/dev/null
