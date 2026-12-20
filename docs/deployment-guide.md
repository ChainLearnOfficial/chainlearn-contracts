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

## Mainnet-Specific Safety Considerations

A testnet deployment is cheap to redo; a mainnet deployment is not. The
checks below are in addition to, not instead of, the testnet procedure
above, and a mainnet deployment should not be attempted until the same
contract revision has already been through it.

### Pre-deployment checklist

- [ ] The exact contract revision (commit hash) has been deployed to testnet,
  initialized, and exercised end-to-end, including the specific flows the
  deployment is for.
- [ ] `./scripts/measure-size.sh --fail` passes for every contract being
  deployed — see [WASM size budget](wasm-size-budget.md).
- [ ] `./scripts/estimate-gas.sh` has been run on this revision and any gas
  regression has been reviewed, not just silenced by raising a threshold.
- [ ] The admin key that will sign the deployment and initialization
  transactions is a key whose custody and backup the team has already
  agreed on; it is not a developer's local throwaway key. If the admin role
  will later move to a multisig or a different operator, confirm that plan
  now rather than deploying a key you intend to immediately replace.
- [ ] `deployments-mainnet.json` does not already exist for this set of
  contracts (re-deploying instead of upgrading a live mainnet contract
  creates a second, disconnected set of contract IDs).
- [ ] Everyone who needs to know the deployment is happening (see
  "Communication and coordination" below) has been notified of the planned
  window.

### Cost estimation

Every deployment and initialization transaction costs real XLM in fees plus
the one-time cost of writing the contract's code ledger entry, which is
charged per byte and sized by the *optimized* WASM (see
[WASM size audit](wasm-size-audit.md) for current per-contract byte counts).
Before deploying to mainnet:

1. Run `./scripts/measure-size.sh` and note the optimized size for each
   contract; larger contracts cost more to install and carry more ongoing
   rent.
2. Simulate the deployment and initialization transactions on testnet first
   (the normal testnet flow above already does this) and read back the
   reported resource fees, since mainnet fees track the same resource
   model.
3. Ensure the deployment account's balance covers the summed fees for every
   contract being deployed in this batch, plus the Stellar minimum balance
   requirement for the account itself, with headroom — a deployment that
   runs out of funds partway through leaves `deployments-mainnet.json`
   half-written (see "Recovery From a Corrupted File" below).

### Rollback planning

Soroban contracts cannot be un-deployed, so "rollback" on mainnet means
having a tested path to stop using a bad deployment, not undoing it:

- Decide, before deploying, whether a serious issue found after mainnet
  deployment would be handled by pausing (invoking the contract's `pause()`
  entry point directly via the Soroban CLI, the same way the "On-Chain
  Verification" step above invokes a read function, if the issue is
  isolated to one contract and halting state-changing calls is enough) or
  by an upgrade (`scripts/upgrade.sh`, if the fix requires new code).
- Confirm who holds the Pauser role and the Admin role for each deployed
  contract *before* an incident, not during one; pausing requires the
  caller to already have that role.
- If a fix needs `scripts/upgrade.sh`, know in advance that it writes a
  scheduled upgrade (`upgrade_scheduled` event) that becomes effective only
  after the admin-transfer-style delay configured for the contract — budget
  that delay into your incident-response timeline rather than assuming an
  upgrade is instant.
- Keep the previous `deployments-mainnet.json` entry (and any backup made
  per "Recovery From a Corrupted File") so that monitoring and client
  configuration can be pointed back at a known-good contract ID if the
  incident turns out to require abandoning the new deployment rather than
  fixing it in place.

### Communication and coordination

- Announce the deployment window to the team in advance, including which
  contracts are affected and whether any existing integration (indexers,
  frontends, other contracts that hold these contract IDs) needs to be
  updated afterward.
- After `scripts/deploy.sh mainnet` and `scripts/initialize.sh mainnet`
  complete, post the resulting `deployments-mainnet.json` contract IDs
  where downstream consumers can find them, and confirm each consumer has
  picked up the new IDs before considering the deployment finished.
- For a multi-operator deployment (more than one person able to run
  `deploy.sh`, `upgrade.sh`, or `transfer-admin.sh` against mainnet), agree
  beforehand on who is deploying this specific revision, so two operators do
  not race to deploy the same contract set independently. Record who ran
  the deployment and when in the team's incident/change log, alongside the
  `deployed_at` timestamp already captured in the deployment JSON.
- If admin control is meant to be shared rather than held by one key,
  complete the transfer with `scripts/transfer-admin.sh` as a deliberate,
  announced step after initialization — do not treat the deploying key as
  a permanent arrangement by default.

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

## CI Deployment Record

Tag deployments run through the `Deploy Contracts` workflow (`.github/workflows/deploy.yml`). After a run, the deployed contract IDs are recoverable without re-querying the chain from three places:

1. **Workflow artifact**: each run uploads `deployments-<network>.json` as an artifact named `deployments-<network>`. Download it from the run's summary page.
2. **Release asset**: the same file is attached to the GitHub release for the deployed tag.
3. **Step summary**: the deploy job's summary lists every contract ID and the full JSON record.

Concurrent tag deployments are serialized by the workflow's `deploy-${{ github.ref }}` concurrency group, so two runs for the same tag cannot interleave their deployments.

Local deployment state (`deployments-<network>.json` written by `scripts/deploy.sh`, its `.backup.` files, and `.env` secret files) is untracked by design — see `.gitignore`. For CI deploys, treat the workflow artifact and release asset as the source of truth for contract IDs.

## Deployment Environment Controls

CI deploys run in a protected GitHub environment named `testnet` (see `environment: testnet` on the deploy job in `.github/workflows/deploy.yml`). Repository admins are expected to configure that environment with:

1. **Required reviewers**: at least one approval before any deploy job that consumes the deploy secrets may start.
2. **Environment-scoped secrets**: `SOROBAN_RPC_URL`, `SOROBAN_NETWORK_PASSPHRASE`, and `STELLAR_SECRET_KEY` should be defined on the `testnet` environment rather than at the repository level, so they are only exposed to deploy runs after the approval gate.

The deploy workflow also installs the Soroban CLI at the version pinned in the `SOROBAN_CLI_VERSION` workflow variable (`21.0.0`), matching the install commands documented in `CONTRIBUTING.md` and `docs/upgrade-guide.md`. Bump the CLI by updating all three places together.

## Troubleshooting

- **RPC Reachability Error**: Ensure the network RPC URL is correct and your internet connection is stable.
- **Insufficient Funds**: The deployment account must have enough XLM to cover transaction fees and minimum balance requirements.
- **Missing WASM Error**: Ensure you have successfully run `cargo build --release --target wasm32-unknown-unknown`.
- **Initialization Fails**: Ensure `deploy.sh` completed successfully and the `deployments-<network>.json` file is correctly formatted.
 
## Deployment JSON Format

Each deployment writes a deployments-<network>.json file at the repository root.
`scripts/deploy.sh` writes top-level `network`/`deployed_at` plus a `contracts`
map of names to bare contract IDs. Every consumer script reads that map via
`jq -r '.contracts.<name>'` (`initialize.sh`, `monitor.sh`, `verify.sh`,
`upgrade.sh`, `transfer-admin.sh`).

A file has this shape:

~~~json
{
  "network": "testnet",
  "deployed_at": "2026-10-22T12:00:00Z",
  "contracts": {
    "learn_token": "C...",
    "credential_nft": "C...",
    "progress_tracker": "C..."
  }
}
~~~

### Fields

- network: the target network name, such as testnet or mainnet.
- deployed_at: the UTC timestamp recorded after deployment.
- contracts.learn_token / contracts.credential_nft / contracts.progress_tracker:
  the Stellar contract addresses beginning with C. Keys use underscores
  (`learn_token`), not hyphens.

The exact set of contract names can grow as new protocol modules are added, but
keep each value a bare contract ID string so the scripts can resolve addresses
consistently.

## Upgrade History

When a contract is upgraded, `scripts/upgrade.sh` appends an entry to a
top-level `upgrades` array (it creates the array if missing):

~~~json
{
  "network": "testnet",
  "deployed_at": "2026-10-22T12:00:00Z",
  "contracts": {
    "learn_token": "C...",
    "credential_nft": "C...",
    "progress_tracker": "C..."
  },
  "upgrades": [
    {
      "timestamp": "2026-11-01T12:00:00Z",
      "filter": "all",
      "learn_token_hash": "new-hash",
      "credential_nft_hash": "new-hash",
      "progress_tracker_hash": "new-hash"
    }
  ]
}
~~~

Each history entry records the UTC timestamp, the `upgrade.sh` filter used
(`all`, `learn-token`, `credential-nft`, or `progress-tracker`), and the
installed WASM hash for each contract (empty string when that contract was
filtered out). Newest entries are appended at the end of the array.

## Recovery From a Corrupted File

1. Stop deployment and initialization commands before editing the file.
2. Copy the damaged file to a separate backup for incident review.
3. Validate that the file is valid JSON and that every value under `contracts`
   has the expected C... format.
4. Recover the last known-good file from version control or the deployment
   artifact archive.
5. Compare every contract address and WASM hash against on-chain verification
   before running an upgrade or initialization.
6. If no trusted backup exists, recreate the file manually from verified
   deployment records rather than guessing an address.
7. Run the normal verification step for the target network after recovery.

Do not delete a deployment record merely because a contract is not currently
used by the initialization script. Historical records are needed to audit
upgrades and to prevent a later deployment from being mistaken for the original.

## Manual Creation

To create a deployment file manually, write the same schema `deploy.sh`
produces so the consumer scripts can read it:

~~~json
{
  "network": "testnet",
  "deployed_at": "2026-10-22T12:00:00Z",
  "contracts": {
    "learn_token": "C...",
    "credential_nft": "C...",
    "progress_tracker": "C..."
  }
}
~~~

Use the exact contract IDs returned by the deployment commands. Keys under
`contracts` must be `learn_token`, `credential_nft`, and `progress_tracker`.
Keep the file name aligned with the network: for example,
deployments-testnet.json and deployments-mainnet.json. Never commit secret
keys, signing material, or full transaction envelopes to the deployment file.