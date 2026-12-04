# Credential NFT Contract (`credential-nft`)

Soulbound Soroban NFT contract for verified ChainLearn course credentials.

## Operational TTL Model

Soroban persistent storage entries and contract instances expire into archival if their time-to-live (TTL) is not explicitly extended via `extend_ttl`.

`credential-nft` uses the shared protocol TTL constants from `chainlearn-shared` (`packages/shared/src/constants.rs`), matching `learn-token`:
- **Threshold (`PERSISTENT_TTL_THRESHOLD` / `INSTANCE_TTL_THRESHOLD`):** `518,400` ledgers (~30 days at 5s/ledger).
- **Extend-to (`PERSISTENT_TTL_EXTEND_TO` / `INSTANCE_TTL_EXTEND_TO`):** `1,555,200` ledgers (~90 days at 5s/ledger).

### Who bumps TTLs and when
1. **Automatic on every write path:** All persistent writes routed through `metadata::write_entry` (minting, revocation, display/URI updates, roles, admin transfers, upgrades, pause state) and `StorageSize` updates automatically extend both the touched persistent key's TTL and the contract instance TTL.
2. **Permissionless keeper / caller maintenance:** Any account or off-chain keeper can invoke:
   - `extend_contract_ttl()` to refresh the contract instance and core singleton keys (`Admin`, `ProgressTracker`, `CredentialCounter`, `Metadata`, `Paused`, `StorageSize`, `WasmHash`, `UpgradeVersion`, `PendingAdmin`, `AdminTransferDelay`).
   - `bump_storage(credential_id)` to refresh the contract instance, core singleton keys, and all persistent entries associated with a specific credential (`Credential`, `Revoked`, `RevocationReason`, `Display`, `LearnerCredentials`, `CourseCredential`, `CourseCredentials`, `CertificateURI`).
