# WASM size budget

CI runs `scripts/measure-size.sh --fail` after the normal release WASM build.
The script reports both the raw build size and the size after the same
optimization passes used by `scripts/deploy.sh`.

The optimized WASM size is the enforced budget. This matches the artifact that
is actually deployed. If any optimized contract WASM is larger than the budget,
the step fails with `WASM size budget exceeded`.

## Adjusting the budget

The budget defaults to 500 KB. Set `WASM_SIZE_LIMIT_KB` in the CI workflow or
in the local shell to change it:

```bash
WASM_SIZE_LIMIT_KB=600 ./scripts/measure-size.sh --fail
```

For a local report without failing the build, run `./scripts/measure-size.sh`
without `--fail`.
