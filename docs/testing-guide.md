# Testing Guide

This guide outlines the conventions and procedures for testing ChainLearn contracts. Testing is critical for maintaining the security and reliability of the platform.

## Test Setup

ChainLearn uses the standard Rust testing framework along with `soroban-sdk`'s test utilities.

1. **Prerequisites**: Ensure you have Rust installed with the appropriate targets.
2. **Running Tests**:
   - To run all tests: `cargo test`
   - To run tests for a specific contract: `cargo test -p <contract_name>`
   - Example: `cargo test -p learn-token`

## Mocking Patterns

When testing contracts that interact with other contracts (cross-contract calls), use the `soroban-sdk` environment to register contracts and mock their behavior.

### Registering Contracts in Tests
```rust
#![cfg(test)]
use soroban_sdk::{Env, Address};
use crate::{LearnTokenClient, LearnToken};

fn setup_test() -> (Env, LearnTokenClient<'static>, Address) {
    let env = Env::default();
    let contract_id = env.register_contract(None, LearnToken);
    let client = LearnTokenClient::new(&env, &contract_id);
    let admin = Address::generate(&env);
    (env, client, admin)
}
```

### Mocking External Calls
If you need to mock an external contract, define a dummy contract with the same interface and register it in the test environment in place of the real contract.

## Assertion Patterns

Use standard Rust assertions along with expected state checks.

- `assert_eq!(client.balance(&user), expected_balance);`
- `assert!(client.is_enrolled(&user));`

When testing for expected panics (e.g., unauthorized access), use the `#[should_panic(expected = "...")]` attribute.

```rust
#[test]
#[should_panic(expected = "Error(Contract, #1)")]
fn test_unauthorized_access() {
    let (env, client, _admin) = setup_test();
    let unauthorized_user = Address::generate(&env);
    // This should panic
    client.admin_function(&unauthorized_user);
}
```

## Coverage Requirements

To ensure robustness, the following coverage requirements must be met:

1. **High Coverage (90%+)**: All core contracts must have at least 90% instruction coverage.
2. **Edge Cases**: Explicit tests must be written for boundary conditions, authorization failures, and arithmetic overflows.
3. **Integration Tests**: Tests verifying the interactions between `learn-token`, `credential-nft`, and `progress-tracker` must be included.

Run coverage tools (e.g., `tarpaulin`) locally before submitting a pull request to verify requirements are met.

## Gas Regression Thresholds

Execution cost is guarded by `./scripts/estimate-gas.sh`, which runs the
benchmarks in `tests/benchmarks/gas_benchmarks.rs` and compares each operation's
CPU instruction count against a per-operation threshold. CI runs this script on
every pull request and fails if any operation exceeds its threshold.

Thresholds are defined in `scripts/gas-thresholds.env`. To update one:

1. Run `./scripts/estimate-gas.sh` and note the reported `CPU INSNS` for the
   operation.
2. Set `GAS_LIMIT_<operation>` with headroom above the observed cost (the
   in-test baselines use roughly 2x the observed cost).
3. Commit the changed threshold together with the change that moved the cost,
   and explain the increase in the pull request.

## Gas Benchmarks (`tests/benchmarks/`)

Performance and Soroban budget regressions are tracked in `tests/benchmarks/`:

- `tests/benchmarks/gas_benchmarks.rs` — single-contract CPU instruction and memory metering for `learn-token`, `credential-nft`, and `progress-tracker`.
- `tests/benchmarks/xcontract_calls.rs` — cross-contract invocation overhead benchmarks.

Run benchmarks locally with:

```bash
./scripts/estimate-gas.sh --thresholds scripts/gas-thresholds.env
```

## Security Test Suites

Security-critical invariants are verified across dedicated test suites and audit checklists:

- **Reentrancy protection:** Verify state transitions occur before external contract calls (checks-effects-interactions) and review [docs/reentrancy-protection-audit.md](reentrancy-protection-audit.md).
- **Arithmetic & overflow safety:** Test boundary inputs (`0`, `1`, `i128::MAX`, `u64::MAX`) to confirm checked arithmetic rejects overflow/underflow rather than wrapping (see [docs/overflow-protection-audit.md](overflow-protection-audit.md)).
- **Double-spending & authorization:** Verify `require_auth()` enforcement for every privileged/mutating entrypoint, replay prevention on course completion rewards, and rejection of unauthorized callers via `#[should_panic]` or `try_*` client methods.

## Cross-Contract Test Patterns

Integration tests under `tests/integration/` deploy multiple contracts in a single `soroban_sdk::Env` and wire their contract IDs together:

1. Create a shared `Env::default()` and enable `env.mock_all_auths()` for happy-path flows (or mock targeted auths with `env.mock_auths(&[...])` for authorization tests).
2. Register each contract (`learn-token`, `credential-nft`, `progress-tracker`) using `env.register(ContractType, ())` and construct typed clients.
3. Initialize each contract with the peer contract IDs so `progress-tracker` can mint rewards via `learn-token` and issue credentials via `credential-nft`.
4. Assert post-conditions across **all** participating contracts (token balances, NFT ownership/metadata, and completion state).

Run integration tests with:

```bash
cargo test --test '*'
```

## Fuzzing & Property-Based Testing

For state-heavy or arithmetic-sensitive functions (token transfers, reward calculations, progress thresholds):

- **Property-based testing:** Test invariants across randomized input sequences (e.g. total supply conservation after arbitrary mint/transfer/burn sequences, monotonic progress updates, and idempotency of repeated queries).
- **Edge-case sweeps:** Always pair property tests with deterministic boundary tests (`0`, `1`, max bounds, duplicate IDs, and unauthorized addresses) so failures remain reproducible in CI.

## Complete Test Template for a New Contract Function

Use this template when adding a new contract entrypoint:

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::{testutils::Address as _, Address, Env};

    #[test]
    fn test_new_function_happy_path() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register(MyContract, ());
        let client = MyContractClient::new(&env, &contract_id);
        let admin = Address::generate(&env);
        let user = Address::generate(&env);

        client.initialize(&admin);
        let result = client.new_function(&user, &100_i128);

        assert_eq!(result, 100_i128);
    }

    #[test]
    fn test_new_function_rejects_invalid_input() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register(MyContract, ());
        let client = MyContractClient::new(&env, &contract_id);
        let admin = Address::generate(&env);
        let user = Address::generate(&env);

        client.initialize(&admin);
        let err = client.try_new_function(&user, &-1_i128);
        assert!(err.is_err());
    }
}
```
