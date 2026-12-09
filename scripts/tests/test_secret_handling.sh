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

for f in lib/soroban-auth.sh deploy.sh upgrade.sh initialize.sh transfer-admin.sh; do
    bash -n "$REPO_ROOT/scripts/$f"
    echo "PASS: bash -n scripts/$f"
    PASS=$((PASS + 1))
done

if grep -rnE '(--source|--source-account|--secret-key)[[:space:]]+"\$STELLAR_SECRET_KEY"' "$REPO_ROOT/scripts/" "$REPO_ROOT/.github/workflows/"; then
    echo "FAIL: found STELLAR_SECRET_KEY passed in CLI arguments" >&2
    FAIL=$((FAIL + 1))
else
    echo "PASS: zero STELLAR_SECRET_KEY CLI argument usages in scripts/ and .github/workflows/"
    PASS=$((PASS + 1))
fi

TMPDIR_TEST=$(mktemp -d)
trap 'rm -rf "$TMPDIR_TEST"' EXIT

MOCK_BIN="$TMPDIR_TEST/bin"
mkdir -p "$MOCK_BIN"
ARGV_LOG="$TMPDIR_TEST/argv.log"
STDIN_LOG="$TMPDIR_TEST/stdin.log"

cat > "$MOCK_BIN/soroban" << MOCK
#!/usr/bin/env bash
printf '%s\n' "\$*" > "$ARGV_LOG"
cat > "$STDIN_LOG"
exit 0
MOCK
chmod +x "$MOCK_BIN/soroban"

FAKE_SECRET="SAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
SUB_OUT=$(PATH="$MOCK_BIN:$PATH" STELLAR_SECRET_KEY="$FAKE_SECRET" bash -c '
    set -euo pipefail
    source "'"$REPO_ROOT"'/scripts/lib/soroban-auth.sh"
    setup_soroban_identity
    echo "ID=$SOROBAN_SOURCE_IDENTITY"
    echo "DIR=$XDG_CONFIG_HOME"
    stat -c "%a" "$XDG_CONFIG_HOME"
')

ID_VAL=$(printf '%s\n' "$SUB_OUT" | sed -n '1s/^ID=//p')
DIR_VAL=$(printf '%s\n' "$SUB_OUT" | sed -n '2s/^DIR=//p')
PERM_VAL=$(printf '%s\n' "$SUB_OUT" | sed -n '3p')

assert_eq "sets ephemeral identity name" "chainlearn-ephemeral" "$ID_VAL"
assert_eq "ephemeral config dir has 0700 permissions" "700" "$PERM_VAL"
assert_eq "ephemeral config dir cleaned up on EXIT" "no" "$([ -d "$DIR_VAL" ] && echo yes || echo no)"

if grep -q "$FAKE_SECRET" "$ARGV_LOG"; then
    echo "FAIL: secret appeared in soroban argv!" >&2
    FAIL=$((FAIL + 1))
else
    echo "PASS: secret never appeared in soroban argv"
    PASS=$((PASS + 1))
fi

assert_eq "secret passed via stdin" "$FAKE_SECRET" "$(cat "$STDIN_LOG")"

ID_OUT=$(SOROBAN_IDENTITY="my-admin" bash -c '
    set -euo pipefail
    source "'"$REPO_ROOT"'/scripts/lib/soroban-auth.sh"
    setup_soroban_identity
    echo "$SOROBAN_SOURCE_IDENTITY"
')
assert_eq "SOROBAN_IDENTITY env var respected" "my-admin" "$ID_OUT"

echo ""
echo "SUMMARY: passed=$PASS failed=$FAIL"
[ "$FAIL" -eq 0 ]
