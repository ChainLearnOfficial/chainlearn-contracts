#!/usr/bin/env bash
set -euo pipefail

# Unit test for #777: validate deny.toml structure, multiple-versions = "deny",
# exact Cargo.lock duplicate coverage, and structured advisory ignore metadata.

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
python3 - "$REPO_ROOT/deny.toml" "$REPO_ROOT/Cargo.lock" << 'PY_EOF'
import re, sys, tomllib

deny_path, lock_path = sys.argv[1], sys.argv[2]
deny = tomllib.load(open(deny_path, "rb"))
lock = tomllib.load(open(lock_path, "rb"))

# 1. bans.multiple-versions must be "deny"
assert deny["bans"]["multiple-versions"] == "deny", "bans.multiple-versions must be 'deny'"

# 2. Every advisory ignore must be a structured table with id, reason, and ISO expires date
ignores = deny["advisories"]["ignore"]
assert len(ignores) >= 1
iso_re = re.compile(r"^\d{4}-\d{2}-\d{2}$")
for item in ignores:
    assert isinstance(item, dict), f"Advisory ignore must be a table, got {type(item)}"
    assert item.get("id"), "Missing advisory id"
    assert item.get("reason") and len(item["reason"]) > 10, "Missing descriptive reason"
    assert iso_re.match(str(item.get("expires", ""))), f"Invalid expires date: {item.get('expires')}"

# 3. Every older duplicate crate version in Cargo.lock must be explicitly documented in bans.skip
by_name = {}
for pkg in lock.get("package", []):
    by_name.setdefault(pkg["name"], set()).add(pkg["version"])
dups = {k: sorted(v) for k, v in by_name.items() if len(v) > 1}

skip_pairs = {(s["name"], s["version"].lstrip("=")) for s in deny["bans"]["skip"] if isinstance(s, dict)}
for name, versions in dups.items():
    for older in versions[:-1]:
        assert (name, older) in skip_pairs, f"Uncovered duplicate crate {name} {older}"
for s in deny["bans"]["skip"]:
    assert s.get("reason"), f"Skip entry missing reason: {s}"

print(f"PASS: deny.toml valid (multiple-versions=deny, {len(ignores)} expiring advisory ignore(s), {len(skip_pairs)} documented duplicate skip(s))")
PY_EOF
