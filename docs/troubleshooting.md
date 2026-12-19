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

## High gas / CPU instruction costs

Soroban fees are derived from CPU instructions, not wall-clock time. A
function that reads or writes more storage entries, iterates a longer list,
or calls into another contract more often costs more instructions, even if
it is fast to execute locally.

### Measuring CPU instructions

Use the repository's own gas benchmarks rather than guessing from local test
timing:

```bash
cargo test -p chainlearn-contracts --test gas_benchmarks -- --nocapture
./scripts/estimate-gas.sh
```

`gas_benchmarks.rs` resets the environment's budget before each measured
call and reports `env.budget().cpu_instruction_cost()` immediately after, so
the printed number is the real Soroban host accounting for that one
operation, not an approximation. `estimate-gas.sh` runs the same suite and
compares each operation's reported cost against the thresholds in
`scripts/gas-thresholds.env`, so it is the quickest way to tell whether a
change made a specific function more expensive.

To check an operation that doesn't already have a benchmark, add one next to
the existing cases in `tests/benchmarks/gas_benchmarks.rs` using the same
`env.budget().reset_default()` / `env.budget().cpu_instruction_cost()`
pattern, rather than inferring cost from `cargo test` run time, which
includes test-harness overhead and bears no fixed relationship to the
instructions a real invocation would consume on-chain.

### Common causes of cost increases

- **Unbounded loops over caller-supplied input.** `batch_complete_module`,
  `batch_submit_quiz_score`, and their `_for` delegate-access variants
  iterate once per entry in a caller-supplied `Vec`, so their cost scales
  linearly with batch size; a cost regression there is often a sign that a
  bound on batch size was removed or an entry is now doing more storage work
  per iteration.
- **Excessive persistent storage reads inside a loop.** Each `env.storage().persistent().get(...)`
  call is a distinct host operation. Reading the same key repeatedly inside a
  loop (for example, re-fetching a `Course` or `ProgressInfo` on every
  iteration instead of loading it once before the loop) multiplies the
  instruction cost by the loop length for no added correctness.
- **Snapshot and prerequisite checks that grow with history.** Functions
  that walk every tracked snapshot ledger or every prerequisite in a list
  (see `prune_snapshots`, `set_prerequisites`) cost more as the underlying
  list grows; a cost regression here can mean a cleanup path
  (`prune_snapshots`, `cleanup_expired_allowances`) isn't being called, not
  that the per-item work itself changed.
- **Cross-contract calls.** Each call from `learn-token` or `credential-nft`
  into `progress-tracker` (and vice versa) carries its own fixed overhead on
  top of the work it performs; consolidating several related reads into one
  call is cheaper than issuing them separately when the caller controls both
  sides.

### Optimization techniques

- Load a storage value once per invocation and pass it by reference through
  helper functions, rather than calling `env.storage()....get(...)` again
  for the same key.
- Keep caller-supplied collections (batch module IDs, prerequisite lists,
  snapshot addresses) bounded; validate a maximum length up front instead of
  letting an unbounded `Vec` drive the loop.
- Prefer updating an existing storage entry over removing and re-inserting
  it when the key doesn't change; a `set` that keeps the same key avoids the
  deallocation/reallocation overhead of `remove` followed by `set`.
- Where the project already has a batch endpoint for an operation (e.g.
  `batch_complete_module`), use it from client code instead of issuing one
  transaction per item; batching amortizes the fixed per-transaction
  envelope overhead across all the items in the call.

### Reference gas benchmarks

The authoritative current numbers are whatever `./scripts/estimate-gas.sh`
reports for your checkout, since the compared-against thresholds in
`scripts/gas-thresholds.env` are kept in sync with the benchmark file. If a
PR's gas benchmark CI check regresses, re-run `estimate-gas.sh` locally with
and without the change on the same machine to isolate which operation moved
and by how much, rather than disputing the absolute instruction count, which
varies slightly between Soroban host versions.

## High WASM size

### Measuring WASM size

Run `./scripts/measure-size.sh` to build the release WASM for all three
contracts and print the raw size next to the optimized size (the one that is
actually deployed, via `scripts/optimize-wasm.sh`). CI enforces the optimized
size against a budget with `./scripts/measure-size.sh --fail`; see
[WASM size budget](wasm-size-budget.md) for how that budget is set and
changed, and [WASM size audit](wasm-size-audit.md) for a worked breakdown of
where each contract's bytes currently go, section by section.

If you only need one contract's number, build it directly and check the file
size:

```bash
cargo build --release --target wasm32-unknown-unknown -p <contract_name>
ls -la target/wasm32-unknown-unknown/release/<contract_name>.wasm
```

### Common causes of a size increase

- **New public function or type with doc comments.** `#[contractimpl]` and
  `#[contracttype]` copy every `///` doc comment on public items, arguments,
  fields, and enum variants into the contract's `contractspecv0` section
  verbatim. A thorough doc comment on a new public function can add hundreds
  of bytes; the audit above found doc comments alone responsible for 37-46%
  of one contract's optimized size. Keep public-facing doc comments
  informative but not exhaustive, and put implementation detail in `//`
  comments (which are not copied into the binary) instead of `///`.
- **An added dependency pulls in code that is not dead-code-eliminated.**
  `cargo tree -p <contract_name>` shows the dependency graph; a new crate
  (even a small one) can add a non-trivial `code` section if it is not purely
  generic/const code the optimizer can inline away. Prefer a dependency
  already used elsewhere in the workspace over adding a new one for the same
  job.
- **Debug symbols or unstripped builds.** The release profile already sets
  `strip = "symbols"`, `opt-level = "z"`, `lto = true`, and
  `codegen-units = 1`; if a size regression does not reproduce on a clean
  release build, check whether the binary you measured came from a debug
  build or a release profile that was locally overridden.
- **Large constant data or string literals.** Long `String`/`Bytes` literals,
  especially ones duplicated across functions, land in the `data` section.
  Deduplicate repeated literals into a single `const` where the SDK permits
  it.

### Optimization techniques

1. Run `scripts/optimize-wasm.sh`, which invokes `stellar contract optimize`
   (the same pass used before deployment); this alone typically cuts
   15-25% off the raw build via dead-code elimination and WASM-level
   optimization.
2. Build with `STRIP_SPEC_DOCS=1` to additionally strip doc comments from the
   contract spec. This is the largest single win on contracts with thorough
   doc comments (see the per-contract percentages in
   [WASM size audit](wasm-size-audit.md)), but it also removes the
   human-readable spec that tools like block explorers show for the
   contract's functions, so weigh that trade-off before enabling it for a
   production deployment.
3. Re-check `cargo tree -p <contract_name>` after adding a dependency, and
   prefer `no_std`-friendly or already-vendored crates over ones that pull in
   `std`-heavy transitive dependencies the contract does not otherwise need.
4. If a single function dominates the `code` section (see the "largest
   functions" table in [WASM size audit](wasm-size-audit.md)), look for
   monomorphization: a generic function instantiated for several concrete
   types compiles once per type. Consolidating to a shared non-generic helper
   can remove duplicate code the optimizer cannot merge on its own.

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
