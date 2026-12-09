# Deployment Guide

This document outlines the procedure for deploying ChainLearn contracts to different networks. Deploying contracts requires careful execution to ensure a secure and functional production environment.

## Prerequisites

Before deploying, ensure the following are available:

1. **Soroban CLI**: Version 21+ must be installed.
2. **jq**: Must be installed for JSON processing.
3. **Stellar Admin Secret Key**: Export your secret key:
   ```bash
   export STELLAR_SECRET_KEY="S..."
   ```
4. **Build Target**: Contracts must be compiled for WASM.
   ```bash
   cargo build --release --target wasm32-unknown-unknown
   ```

## Deployment Steps

Deployments are automated using the `scripts/deploy.sh` script.

To deploy all contracts to the testnet:
```bash
./scripts/deploy.sh testnet
```

To deploy all contracts to the mainnet:
```bash
./scripts/deploy.sh mainnet
```

### What the deploy script does:
1. Builds the WASM files for all contracts.
2. Validates network connectivity and admin credentials.
3. Deploys `learn-token`, `credential-nft`, and `progress-tracker` to the network.
4. Generates a `deployments-<network>.json` file containing the contract IDs.

### Initialization

After deployment, the contracts must be initialized and linked together using the `scripts/initialize.sh` script.

```bash
./scripts/initialize.sh testnet
```
This script configures cross-contract references (e.g., wiring the `progress-tracker` to the `learn-token`).

## Verification Steps

After initialization, verify the deployment:

1. **Check Deployment File**: Ensure `deployments-<network>.json` exists and contains valid Stellar Contract IDs starting with `C`.
2. **On-Chain Verification**: Use the Soroban CLI to invoke read functions on the deployed contracts to verify their state.
   ```bash
   soroban contract invoke \
       --id <PROGRESS_TRACKER_ID> \
       --rpc-url <RPC_URL> \
       --network-passphrase "<NETWORK_PASSPHRASE>" \
       --source <STELLAR_SECRET_KEY> \
       -- admin
   ```
3. **Cross-Contract Verification**: Ensure that the `learn-token` and `credential-nft` contracts return the correct `progress-tracker` ID.

## Troubleshooting

- **RPC Reachability Error**: Ensure the network RPC URL is correct and your internet connection is stable.
- **Insufficient Funds**: The deployment account must have enough XLM to cover transaction fees and minimum balance requirements.
- **Missing WASM Error**: Ensure you have successfully run `cargo build --release --target wasm32-unknown-unknown`.
- **Initialization Fails**: Ensure `deploy.sh` completed successfully and the `deployments-<network>.json` file is correctly formatted.
 
## Deployment JSON Format

Each deployment writes a `deployments-<network>.json` file at the repository root
(for example `deployments-testnet.json` or `deployments-mainnet.json`). The file
stores top-level network metadata and a `contracts` object mapping snake_case
contract keys to bare Stellar contract ID strings (`C...`), matching what
`scripts/deploy.sh` writes and what consumer scripts read via `jq -r '.contracts.<name>'`.

Consuming scripts:
- `scripts/initialize.sh` (`.contracts.learn_token`, `.contracts.credential_nft`, `.contracts.progress_tracker`)
- `scripts/monitor.sh` (`.contracts.learn_token`, `.contracts.credential_nft`, `.contracts.progress_tracker`)
- `scripts/verify.sh` (`.contracts.learn_token`, `.contracts.credential_nft`, `.contracts.progress_tracker`)
- `scripts/upgrade.sh` (reads `.contracts.*`, appends top-level `.upgrades[]`)
- `scripts/transfer-admin.sh` (`.contracts.learn_token`, `.contracts.credential_nft`, `.contracts.progress_tracker`)

A deployment file written by `scripts/deploy.sh` has this shape:

~~~json
{
  "network": "testnet",
  "deployed_at": "2026-10-22T12:00:00Z",
  "contracts": {
    "learn_token": "CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    "credential_nft": "CBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB",
    "progress_tracker": "CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC"
  }
}
~~~

### Fields

- `network`: the target network name (`testnet` or `mainnet`).
- `deployed_at`: the UTC ISO-8601 timestamp recorded by `scripts/deploy.sh`.
- `contracts`: object mapping each contract key (`learn_token`, `credential_nft`, `progress_tracker`) to its Stellar contract address (`C[A-Z0-9]{55,62}`). Note that `deploy.sh` stores bare contract ID strings without per-contract `wasm_hash` fields.

## Upgrade History

When `scripts/upgrade.sh` upgrades one or more contracts, it preserves the existing
top-level `network`, `deployed_at`, and `contracts` fields and appends an entry to
a top-level `upgrades` array:

~~~json
{
  "network": "testnet",
  "deployed_at": "2026-10-22T12:00:00Z",
  "contracts": {
    "learn_token": "CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    "credential_nft": "CBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB",
    "progress_tracker": "CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC"
  },
  "upgrades": [
    {
      "timestamp": "2026-10-25T12:00:00Z",
      "filter": "all",
      "learn_token_hash": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
      "credential_nft_hash": "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210",
      "progress_tracker_hash": "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789"
    }
  ]
}
~~~

Each entry in `upgrades` contains:
- `timestamp`: UTC ISO-8601 timestamp of the upgrade run.
- `filter`: contract filter passed to `scripts/upgrade.sh` (e.g. `all`, `learn-token`, `credential-nft`, `progress-tracker`).
- `learn_token_hash`, `credential_nft_hash`, `progress_tracker_hash`: uploaded WASM hashes recorded by `scripts/upgrade.sh` (empty string for contracts skipped by `filter`).

## Recovery From a Corrupted File

1. Stop deployment and initialization commands before editing the file.
2. Copy the damaged file to a separate backup for incident review.
3. Validate that the file is valid JSON (`jq empty deployments-<network>.json`) and
   that `.contracts.learn_token`, `.contracts.credential_nft`, and
   `.contracts.progress_tracker` each match the expected `C...` format.
4. Recover the last known-good file from version control or the deployment
   artifact archive.
5. Compare every contract address against on-chain verification (`./scripts/verify.sh <network>`)
   before running an upgrade or initialization.
6. If no trusted backup exists, recreate the file manually from verified
   deployment records rather than guessing an address.
7. Run `./scripts/verify.sh <network>` and `./scripts/monitor.sh <network>` after recovery.

Do not remove historical entries from the top-level `upgrades` array. Historical
records are needed to audit upgrades and trace which WASM hashes were installed.

## Manual Creation

To create a deployment file manually (for example `deployments-testnet.json`),
write a JSON object with `network`, `deployed_at`, and `contracts` using the exact
snake_case keys expected by `initialize.sh`, `monitor.sh`, `verify.sh`,
`upgrade.sh`, and `transfer-admin.sh`:

~~~json
{
  "network": "testnet",
  "deployed_at": "2026-10-22T12:00:00Z",
  "contracts": {
    "learn_token": "CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    "credential_nft": "CBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB",
    "progress_tracker": "CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC"
  }
}
~~~

Replace the placeholder `C...` values with the exact contract IDs returned by the
deployment commands. Keep the file name aligned with the network (`deployments-testnet.json`
or `deployments-mainnet.json`). Never commit secret keys, signing material, or
full transaction envelopes to the deployment file.
