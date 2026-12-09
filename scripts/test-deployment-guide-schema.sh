#!/usr/bin/env bash
set -euo pipefail

# Unit test for #769: extract every ~~~json snippet from docs/deployment-guide.md
# and assert it parses with jq and satisfies initialize.sh / monitor.sh / upgrade.sh schema.

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
GUIDE="$REPO_ROOT/docs/deployment-guide.md"

python3 - "$GUIDE" << 'PY_EOF'
import json, re, subprocess, sys

guide_path = sys.argv[1]
text = open(guide_path, encoding="utf-8").read()
blocks = re.findall(r"~~~json\n(.*?)\n~~~", text, flags=re.S)
assert len(blocks) == 3, f"Expected 3 JSON snippets in deployment-guide.md, found {len(blocks)}"

cid_re = re.compile(r"^C[A-Z0-9]{55,62}$")
for idx, raw in enumerate(blocks, 1):
    for key in ("learn_token", "credential_nft", "progress_tracker"):
        val = subprocess.check_output(
            ["jq", "-r", f".contracts.{key}"], input=raw, text=True
        ).strip()
        assert cid_re.match(val), f"Snippet {idx}: invalid .contracts.{key} = {val!r}"
    obj = json.loads(raw)
    assert obj.get("network") in ("testnet", "mainnet"), f"Snippet {idx}: missing network"
    assert obj.get("deployed_at"), f"Snippet {idx}: missing deployed_at"

upg_obj = json.loads(blocks[1])
assert isinstance(upg_obj.get("upgrades"), list) and len(upg_obj["upgrades"]) == 1
entry = upg_obj["upgrades"][0]
for k in ("timestamp", "filter", "learn_token_hash", "credential_nft_hash", "progress_tracker_hash"):
    assert k in entry and isinstance(entry[k], str) and entry[k], f"Missing upgrade field: {k}"

print("PASS: 3/3 JSON snippets in docs/deployment-guide.md match deploy.sh / upgrade.sh / initialize.sh schema")
PY_EOF
