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

## Gas Benchmarks

`tests/benchmarks/gas_benchmarks.rs` measures the CPU-instruction cost of the
operations that matter most for fees and UX (mint, transfer, enrollment,
credential issuance, and similar). Run it directly to see the current numbers
without the pass/fail gate:

```sh
cargo test --test gas_benchmarks -- --nocapture --test-threads=1
```

See [Gas Regression Thresholds](#gas-regression-thresholds) below for how CI
turns these measurements into a per-operation budget that a pull request must
stay under.

## Security Test Suites

Each class of contract-level attack has its own integration test file under
`tests/integration/`, separate from the unit tests for ordinary behavior:

- `security_reentrancy_tests.rs` — asserts that a cross-contract call cannot
  re-enter a contract mid-mutation and leave storage in an inconsistent state
  (for example, double-crediting a balance before the first call returns).
- `security_double_spending_tests.rs` — asserts that the same credential,
  reward, or balance cannot be consumed twice, including when two calls race
  against the same piece of state.
- `tests/unit/token_tests.rs` — covers arithmetic edge cases on `learn-token`
  balances: overflow/underflow on mint, burn, and transfer, and rejecting
  amounts that would overflow `i128`.

When adding a new state-changing entry point, add a corresponding case to
whichever of these files matches the attack class it is exposed to, rather
than only testing the happy path in a unit test. A reentrancy or
double-spending test typically:

1. Sets up two (or more) calls that touch the same storage key.
2. Mocks auths with `env.mock_all_auths()` so the focus stays on contract
   logic rather than signature checks.
3. Asserts that the second call either fails with the expected
   `ContractError`, or that the final state is identical to running the calls
   strictly one after another (no partial or doubled effect).

## Cross-Contract Test Patterns

`tests/unit/xcontract_call_tests.rs` is the reference for testing calls
between `learn-token` and `progress-tracker` (and the equivalent pattern
applies to `credential-nft`'s calls into `progress-tracker`). The pattern is:

1. **Register both contracts in the same `Env`.** Cross-contract tests do not
   mock the callee; they register the real contract and call through it, so a
   change to the callee's interface or behavior is caught by every caller's
   tests.
   ```rust
   let pt_contract_id = env.register_contract(None, ProgressTracker);
   let pt_client = ProgressTrackerClient::new(&env, &pt_contract_id);
   pt_client.initialize(&admin);

   let token_contract_id = env.register_contract(None, LearnToken);
   let token_client = LearnTokenClient::new(&env, &token_contract_id);
   token_client.initialize(&admin, /* ..., */ &pt_contract_id, /* ... */);
   ```
2. **Drive the callee into the state the call depends on** (e.g. enroll a
   learner and submit a passing quiz score in `progress-tracker`) before
   invoking the caller's entry point, so the test exercises the real
   cross-contract read instead of a stub.
3. **Cover the failure branch of the call, not just the success branch.**
   `xcontract_call_tests.rs` includes cases where the callee reports the
   learner is not eligible, and asserts the caller leaves its own state
   unchanged and returns the expected `ContractError` rather than panicking.

## Fuzzing and Property-Based Testing

The codebase does not currently depend on a fuzzing crate; there is no
`fuzz/` directory or `proptest`/`arbitrary` dependency today. For new
numeric or state-machine logic where the input space is large enough that
hand-picked edge cases may miss a bug (parsing, arithmetic on scores or
balances, batch operations), prefer a property-based test over hand-rolled
edge cases where practical:

1. Add `proptest` as a dev-dependency of the contract crate.
2. Write a property, not a single example — e.g. "for any two `u32` scores
   that sum without overflow, `combine_scores(a, b) == combine_scores(b, a)`"
   — and let `proptest` generate inputs, including the boundary values it
   automatically tries (0, `u32::MAX`, off-by-one around overflow).
3. Keep the property test alongside the existing example-based tests in the
   same file; it supplements rather than replaces targeted edge-case tests
   for known-tricky values (zero, max, one-past-max).

## Test Template

A new contract function should ship with, at minimum, a happy-path test, an
authorization-failure test, and (if the function touches shared state) a
reentrancy/double-spend consideration. Starting point for a new unit test:

```rust
#[cfg(test)]
mod my_new_feature_tests {
    use super::*;

    fn setup(env: &Env) -> (Address, Address) {
        let admin = Address::generate(env);
        let contract_id = env.register_contract(None, MyContract);
        let client = MyContractClient::new(env, &contract_id);
        client.initialize(&admin);
        (admin, contract_id)
    }

    #[test]
    fn test_my_function_happy_path() {
        let env = Env::default();
        let (admin, contract_id) = setup(&env);
        let client = MyContractClient::new(&env, &contract_id);
        env.mock_all_auths();

        let result = client.my_function(&admin, /* ... */);

        assert_eq!(result, /* expected */);
    }

    #[test]
    #[should_panic(expected = "Error(Contract, #1)")]
    fn test_my_function_rejects_unauthorized_caller() {
        let env = Env::default();
        let (_admin, contract_id) = setup(&env);
        let client = MyContractClient::new(&env, &contract_id);
        env.mock_all_auths();
        let unauthorized = Address::generate(&env);

        client.my_function(&unauthorized, /* ... */);
    }
}
```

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
