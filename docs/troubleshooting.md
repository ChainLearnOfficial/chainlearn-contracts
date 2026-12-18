# Troubleshooting Guide

This guide covers common local-development, build, test, deployment, and
contract-interaction problems. Start with the command output: Soroban and Cargo
errors usually identify the contract, argument, or environment that failed.

## Quick diagnostics

Run these checks from the repository root before investigating a specific issue:

```bash
rustc --version
cargo --version
rustup target list --installed
soroban --version
cargo test --workspace
```

The project requires Rust 1.81.0+, the `wasm32-unknown-unknown` target, and
Soroban CLI v21+ for deployment and network interaction. For deployed
environments, run `./scripts/monitor.sh testnet` or
`./scripts/monitor.sh mainnet` to check RPC reachability, contract
initialization, admin configuration, and learn-token supply access.

## Build and test errors

### `can't find crate for core` or missing `wasm32-unknown-unknown`

The WebAssembly target is not installed for the active Rust toolchain.

```bash
rustup target add wasm32-unknown-unknown
cargo build --release --target wasm32-unknown-unknown
```

If it still fails, confirm `rustup show active-toolchain` points to the
toolchain where you installed the target, then install it again for that
toolchain.

### Dependency, compiler, or Soroban SDK version conflict

Use the repository lockfile and the supported Rust version rather than updating
dependencies ad hoc. Check the active compiler with `rustc --version`; the
workspace declares Rust 1.81.0 as its minimum. After switching toolchains, run:

```bash
cargo clean
cargo test --workspace
```

Only change `Cargo.toml` or `Cargo.lock` as part of an intentional dependency
update, with its tests and security review.

### A test panics with a contract error

Run the smallest failing suite with output enabled:

```bash
cargo test --test <test_name> -- --nocapture
# or
cargo test -p <package_name> -- --nocapture
```

Compare the test’s setup with the entrypoint’s authorization and validation
rules. In particular, verify that test clients use the expected signer, that
contracts are initialized before use, and that any cross-contract dependency is
registered in the Soroban test environment. See the [testing guide](testing-guide.md)
for test setup and mock patterns.

### Formatting or Clippy fails

Use the same commands as CI:

```bash
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
```

Do not silence a warning without understanding its contract or security impact.
Prefer a small code correction and add a regression test if the warning exposed
incorrect behavior.

## Dependency and supply-chain checks

CI runs `cargo audit` and `cargo deny check all` (licenses, advisories, bans,
and sources). Run the same checks locally from the repository root:

```bash
cargo install cargo-audit cargo-deny --locked
cargo audit
cargo deny check all
```

`cargo deny` reads its configuration from [`deny.toml`](../deny.toml); the
advisory settings also deny yanked crates (`yanked = "deny"`).

### `cargo-deny` license check failure

`cargo deny check licenses` fails when a crate in the dependency graph uses a
license that is not listed in `[licenses].allow`, or whose detection confidence
is below `confidence-threshold`. The error names the crate and the detected
license.

1. Confirm where the crate comes from with `cargo tree -i <crate>`.
2. If the crate has a compatible alternative, switch to it or update to a
   version whose license is already allowed.
3. If the license is acceptable for this project, add its SPDX identifier to
   `[licenses].allow` in `deny.toml` and explain the decision in the pull
   request. Do not approve unknown or custom licenses without legal review.
4. Re-run `cargo deny check licenses`.

Do not set `confidence-threshold` to `0` to make a failure disappear. If license
detection is genuinely ambiguous, add an explicit per-crate exception and
document why.

### `cargo-audit` or `cargo-deny` advisory failure

`cargo audit` and `cargo deny check advisories` report vulnerabilities from the
RustSec advisory database. The output includes the advisory ID (for example
`RUSTSEC-2024-0436`), the affected crate, and the patched version when one
exists.

1. Update the dependency first: `cargo update -p <crate>` or raise the
   requirement in the relevant `Cargo.toml`, then run `cargo test --workspace`.
2. If the advisory affects a transitive dependency, update the parent crate, or
   add a `[patch.crates-io]` entry only when the patched version is compatible
   and reviewed.
3. If no fixed release exists and the crate is not exploitable in this
   contract's context, add the advisory ID to `[advisories].ignore` in
   `deny.toml` with a comment explaining the reason and linking the advisory.
   Keep ignores narrow: never ignore a whole advisory family or remove
   `yanked = "deny"`.
4. Re-run `cargo audit` and `cargo deny check advisories`.

For example, the existing `RUSTSEC-2024-0436` ignore is documented in
`deny.toml` and applies to a transitive, unmaintained dependency pulled in by
the Soroban SDK.

### Duplicate dependency warnings

`[bans].multiple-versions = "warn"` reports crates that resolve to more than one
major version. These warnings do not fail CI, but they increase WASM size and
can cause type mismatches across crate boundaries.

Inspect duplicates with:

```bash
cargo tree -d
```

Align versions by updating the direct dependency that pulls in the older
version, or add a `skip`/`skip-tree` entry in `deny.toml` only for an
intentional duplicate with justification. Re-run `cargo deny check bans`.

### Adding a new ignore to `deny.toml`

Only add an advisory or license ignore after verifying that no upgrade exists
or that the risk is not reachable from these contracts. Every entry under
`[advisories].ignore` or license exceptions must include a comment with the
advisory ID and reason, and the pull request must state which advisory was
reviewed and why it is safe to defer. Avoid wildcards, blanket `skip` entries,
and disabling checks (`yanked`, `wildcards`) to get CI green. Finish by running:

```bash
cargo audit
cargo deny check all
```

## Deployment and invocation errors

### `Deployment file ... not found`

`monitor.sh` and `initialize.sh` read `deployments-testnet.json` or
`deployments-mainnet.json`. Deploy the selected network first:

```bash
./scripts/deploy.sh testnet
./scripts/initialize.sh testnet
```

Use the same network name for deployment, initialization, monitoring, and every
manual invocation. Deployment files identify the three contracts that must be
wired together.

### RPC unreachable, timeout, or wrong network

Check your internet connection and confirm the RPC URL and network passphrase
match the target network. The monitor script performs this reachability check:

```bash
./scripts/monitor.sh testnet
```

Retry transient RPC errors. For persistent errors, verify the endpoint’s status
and avoid submitting state-changing transactions until the intended network and
contract IDs are confirmed.

### Authorization failed

State-changing methods require the relevant account’s authorization. Confirm
that `--source` references the expected account, the account has sufficient XLM
for fees, and the caller has the required role. For example, course management,
token minting, and credential revocation require admin authority; learner
actions require the learner’s authorization.

Never paste a secret key into a command history, issue, pull request, or log.
Use an environment variable such as `STELLAR_SECRET_KEY` for local scripts and
rotate a key that may have been exposed.

### Contract reports `NotInitialized` or health check reports no admin

Initialize contracts after deployment and in dependency order:

```bash
./scripts/initialize.sh testnet
./scripts/monitor.sh testnet
```

The progress tracker must be initialized before learn-token and credential-nft,
because both store and query its contract address. Do not re-run initialization
against a contract that is already initialized; initialization is one-time.

### Reward claim or credential mint is rejected

For a reward, ensure the learner submitted the referenced quiz score and has not
already claimed the reward for that quiz. For a credential, ensure the learner
completed every module, submitted every quiz, and has an average score of at
least 50. The supplied credential score must match the score verified from the
progress tracker. Review the [README](../README.md#credential-eligibility) for
the eligibility rules.

## Debugging tips

- Reproduce against testnet or the local test environment before making a
  mainnet change.
- Run a single test with `--nocapture` and minimize it to the failing contract
  call, signer, and inputs.
- Inspect generated WASM and size after a release build with
  `./scripts/measure-size.sh`; use `./scripts/estimate-gas.sh` to catch relative
  CPU-instruction regressions.
- For a deployed system, record the network, contract ID, ledger or transaction
  identifier, invoked function, sanitized arguments, and exact error. Do not
  include secret keys.
- Check on-chain read methods such as `is_initialized`, `admin`, and
  `total_supply` before assuming a deployment is healthy; `monitor.sh` invokes
  these checks for all three contracts.

## FAQ

### Which commands must pass before I open a pull request?

Run the release WASM build, workspace tests, Clippy with warnings denied, and
format check. The exact commands are in [CONTRIBUTING.md](../CONTRIBUTING.md).

### Can I deploy directly to mainnet while developing?

No. Validate changes with unit and integration tests, then use testnet and the
deployment procedures first. Mainnet deployment requires the operational and
security review appropriate for an immutable on-chain change.

### Why does `monitor.sh` require `jq`?

It reads contract IDs from the network deployment JSON file. Install `jq`, then
rerun the command. The script also requires Soroban CLI and a prior deployment.

### Where should I report a vulnerability?

Use the private reporting route described in the [security guide](security.md),
not a public issue or pull request.
