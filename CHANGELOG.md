# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Breaking Changes
- credential-nft `credential_renewed`, `credential_metadata_updated` and `credential_display_set` event data now starts with the acting `admin` address: `(admin, new_expiry)`, `(admin, new_metadata_uri)` and `(admin, image_url, description, issuer_name)`. Topics are unchanged (#747). Indexers that decoded the old data tuples must decode the new shape.
- credential-nft `update_credential_metadata` and `set_credential_display` return `CredentialRevoked` for a revoked credential, and `generate_certificate` returns `CredentialRevoked` for a learner whose credential for the course was revoked, even if the progress tracker still reports them eligible (#741).
- learn-token `restriction_updated` event data now carries the full `TransferRestriction` (for example `Cooldown(n)` or `MaxAmount(m)`) instead of a bare symbol (#725). Indexers that decoded the old symbol must decode the enum.
- credential-nft `initialize()` now requires authorization from `admin`, and rejects the
  zero address with `InvalidAddress` (#734). Deployment scripts must sign the call with the admin key.
- credential-nft `accept_admin()` revokes the outgoing admin's `Admin`, `Minter` and `Pauser`
  role entries. Integrations that relied on the previous admin keeping roles must re-grant them (#735).
- learn-token `snapshot()` and `record_balance_snapshot()` accept any ledger height that is not in
  the future, instead of only the current ledger (#732). Errors are now `InvalidSnapshot` instead of `ExpirationInPast`.
- learn-token and credential-nft now return distinct `ContractError` variants for pause, restriction, allowance, governance, admin-transfer, and mint failures that previously reused unrelated variants (#726, #743). New variants are appended at the end of each enum, so existing discriminants are unchanged, but integrations matching on the old values (for example `AlreadyInitialized` from pause/unpause, `NotFound` from mint eligibility checks, or `NotAuthorized` from zero-address checks) must be updated.

### Changed
- credential-nft count semantics are documented as one rule (#742): revoked credentials are pruned from the learner and course indexes, so `get_credential_count` and `get_credentials_by_course_count` count active credentials only, while `get_total_credentials_count` is the lifetime number of IDs issued and includes revoked ones. Revoked IDs stay readable by `verify_credential` and are discoverable through `credential_revoked` events.
- credential-nft `CredentialInfo` documents its time units (#745): `issued_at` is a Unix timestamp and `expires_at` is a ledger sequence. The stored layout is unchanged; converting either field would break existing entries, so that is deferred to a migration.
- progress-tracker `set_prerequisites` rejects updates that would create a prerequisite cycle, so no course can become permanently unenrollable (#753)
- progress-tracker `accept_admin` revokes the outgoing admin's `Admin`, `Minter` and `Pauser` role entries and emits `role_revoked` for each; role grants to other addresses survive a transfer (#752)
- progress-tracker `create_course` rejects more than `MAX_QUIZZES_PER_COURSE` (64) quizzes; `export_progress` is bounded by the same cap (#751)
- progress-tracker `write_entry` extends every persistent entry's TTL to `PERSISTENT_TTL_EXTEND_TO` once it drops below `PERSISTENT_TTL_THRESHOLD`, so learner and course state is no longer archived while in use (#750)

- progress-tracker `Course.content_hash` is now `Option<Bytes>` (1-128 bytes, `MAX_CONTENT_HASH_LEN`) instead of a 32-character `Symbol`, so a 32-byte digest, a CID or a hex SHA-256 fits. `None` replaces the `"none"` sentinel, so no hash value collides with "unset". `set_course_content_hash`, `get_course_content_hash`, `enroll_checked` and the `content_hash_set` event change accordingly. Existing courses must have their hash re-set after the upgrade (#756)
- progress-tracker `set_prerequisites` and `set_course_tags` reject more than `MAX_PREREQUISITES_PER_COURSE` / `MAX_TAGS_PER_COURSE` (16 each) entries, bounding enrollment cost and tag-index writes (#757)
- progress-tracker admin entry points share one predicate: the primary admin key. `upgrade`, `grant_role` and `revoke_role` no longer accept a delegated `AdminRole::Admin` holder; delegated roles keep `pause`/`unpause` (Pauser or Admin) and grading (Minter or Admin). The role to capability matrix is documented on the contract (#754)
- learn-token `claim_reward` returns `InvalidScore` for a quiz the tracker has no score for, `batch_claim_reward` skips such quizzes, and `estimate_claim_gas` reports `quiz not submitted`, instead of trapping (#755)

### Added
- learn-token `balance_snapshot_recorded` and `restriction_cancelled` events, emitted by `record_balance_snapshot` and `cancel_transfer_restriction` (#724).
- credential-nft `extend_contract_ttl()` and `bump_storage(credential_id)` keeper entry points. Every persistent write now extends the written entry's TTL and the instance TTL (#733).
- progress-tracker `find_quiz_score` returns `Option<u32>` without trapping, for cross-contract callers (#755)
- credential-nft `contract_initialized`, `admin_transfer_delay_set` events, and a
  `role_granted` event for the initial Admin role grant (#746)
- `.github/PULL_REQUEST_TEMPLATE.md` mirroring the `CONTRIBUTING.md` pull request
  requirements (summary, changes, testing, breaking changes, security checklist) (#565)
- Gas benchmark regression check in CI: `scripts/estimate-gas.sh` now compares
  each operation against per-operation CPU instruction thresholds from
  `scripts/gas-thresholds.env`, and CI fails when any operation exceeds its
  threshold (#562)
- Unit tests for `get_certificate_uri`: unset, generated, idempotent, learner- and
  course-scoped, and `cert_`-prefixed format coverage (#545)
- Minimum-delay validation on credential-nft `set_admin_transfer_delay`: values below the
  one-hour `MIN_ADMIN_TRANSFER_DELAY_SECONDS` are rejected, and `admin_transfer_delay` is
  clamped to that minimum (#546)
- Minimum-delay validation on progress-tracker `set_admin_transfer_delay`, matching
  credential-nft and learn-token (#547)
- progress-tracker events now index `learner`/`course_id` as topic slots
  (`[event_name, learner, course_id]`, `[event_name, course_id]`, or `[event_name, learner]`)
  so indexers can filter server-side instead of scanning every payload (#549)
- MIT `LICENSE` file, referenced from the README and declared in Cargo metadata (#341)
- `CODE_OF_CONDUCT.md` with community standards, reporting and enforcement guidelines (#342)
- GitHub issue templates for bug reports and feature requests, linked from the README (#343)
- `scripts/optimize-wasm.sh` and `docs/wasm-size-audit.md`: deploy/upgrade/verify now use wasm-opt optimized WASM (−17% to −24%), with optional spec doc stripping (up to −48%) (#344)
- `CONTRIBUTING.md` with development setup, code style, testing requirements,
  pull request process, and security-reporting guidance (#340)
- Troubleshooting guide covering setup, build/test, deployment, invocation,
  debugging, and FAQ guidance (`docs/troubleshooting.md`) (#338)
- Monitoring guide covering health checks, operational metrics, alerting rules,
  and incident response (`docs/monitoring-guide.md`) (#337)
- Rustdoc examples on all public contract functions for easier integration
- CHANGELOG.md for tracking version history and breaking changes
- `transfer()` method on credential-nft contract that explicitly rejects transfers, enforcing soulbound credentials
- Documentation improvements for soulbound credential enforcement
- `contract_metadata()` on all three contracts, returning the contract's name and version, stored on `initialize()` (#107)
- `course_exists()` on progress-tracker, letting other contracts validate a `course_id` cheaply (#108)
- Unit tests for `update_credential_metadata`: URI replacement, preservation of untouched fields, repeated updates, and rejection of unknown/short/malformed/empty URIs plus missing admin auth (#542)
- Unit tests for `verify_credential_with_display`: empty, partial, and fully-populated display properties, overwrite semantics, per-credential scoping, and survival across revocation (#543)
- Unit tests for `get_credentials_by_course`: mint-order pagination, exclusion of other courses, empty and fully-revoked course results, and read-only behaviour (#544)

### Changed
- Deploy workflow now runs `scripts/optimize-wasm.sh` before deploying and uploads
  the `.optimized.wasm` artifacts, so CI-deployed contract sizes match
  `deploy.sh` (#563); it also runs `scripts/initialize.sh` after deployment and
  verifies initialization, so contracts are usable immediately (#564)
- credential-nft: `revoke_credential` and `revoke_credential_with_reason` share a single implementation and prune indexes with host-side `first_index_of` (#344)
- credential-nft events now follow the learn-token topic convention: the event name is `topics[0]`, learner and course_id are indexed topics, and indexed fields move out of `data` instead of being duplicated. `credential_minted`/`credential_revoked` topic on `[event, learner, course_id]`; `credential_renewed`, `credential_metadata_updated`, and `credential_display_set` topic on `[event, credential_id]` (#548)
- learn-token: whitelist-only restrictions now require a 48-hour proposal period, and the configurable admin-transfer delay cannot be set below one hour (#445, #447)

### Removed
- Unused `check_allowance_expired_readonly` helper in learn-token storage (#344)

### Fixed
- learn-token: `WhitelistOnly` and `MaxAmount` transfer restrictions now also
  apply to every mint path (`mint`, `claim_reward`, `batch_claim_reward`,
  `claim_vested`), so they can no longer be bypassed by minting; `Cooldown`
  remains transfer-only (#718)
- learn-token: `estimate_claim_gas` now reports `would_succeed: false` with a
  "contract paused" reason while the contract is paused, matching
  `claim_reward` (#719)
- learn-token: `prune_snapshots` no longer removes the `SnapshotLedgers`
  entry (and decrements the storage counter) twice on a full prune, or
  rewrites it when nothing was pruned (#720)
- learn-token: `batch_claim_reward` now buffers claim-history records and
  persists them in one `ClaimHistory` write per batch instead of rewriting
  the history Vec per quiz (#721)
- credential-nft no longer declares `is_paused`/`require_not_paused`/`emergency_pause`/`unpause` twice, which broke compilation of the whole workspace (#475)
- `test_set_course_difficulty_emits_event` compares the event payload field-by-field instead of comparing `Val`s, which is not supported by the Soroban SDK
- `create_course_and_submit_quiz` test helpers now complete the course module before submitting a quiz, so credential-mint error-message tests reach the panic under test instead of failing the eligibility gate (#479)
- credential-nft: removed a duplicated Emergency Pause block (duplicate `is_paused`,
  `require_not_paused`, `emergency_pause` and `unpause` definitions) that prevented the
  crate from compiling
- learn-token governance proposal creation, voting, and execution now respect the emergency pause (#446)
- progress-tracker rejects zero-score quiz retakes before comparing them with the stored score (#444)
- `mint_credential()` now rejects `course_id`s that were never registered via `create_course`, instead of only failing indirectly through the eligibility check (#108)
- `is_credential_valid()` no longer deserializes the full `CredentialInfo` struct; it checks existence and a dedicated `revoked` flag instead (#109)
- learn-token allowances now live in temporary storage instead of persistent storage, matching their short-lived, self-expiring nature (#110)
- README progress formula documentation now accurately reflects integer division implementation (#130)
- Credential transfer mechanism now enforces non-transferability (soulbound) (#127)
- `module_completed` event now includes `overall_progress` so indexers don't have to follow up with a `get_progress` call (#123)
- README now documents the actual `claim_reward(learner, course_id, quiz_id)` signature (#124)
- README now documents the cross-contract dependency between `learn-token`/`credential-nft` and `progress-tracker` (#125)
- README now documents that `initialize.sh` passes the `progress-tracker` address to `learn-token` (#126)

### Breaking Changes
- None.

## [1.0.0] - Initial Release

### Added
- **learn-token**: SEP-41 compliant fungible token contract with quiz reward minting
  - `initialize()` - Contract setup with admin and metadata
  - `mint()` - Mint new reward tokens (admin only)
  - `transfer()`, `approve()`, `balance()` - Standard token operations
  - `claim_reward()` - Learner reward minting based on quiz scores
  - Anti-fraud: Each quiz can only be claimed once per learner

- **credential-nft**: Non-transferable credential NFT contract for course completion
  - `initialize()` - Contract setup with admin and progress-tracker reference
  - `mint_credential()` - Mint credentials for completed courses (score-gated at 50+)
  - `verify_credential()` - Retrieve full credential information
  - `get_credentials_for()` - Paginated learner credential lookup
  - `get_credential_count()` - Total credentials per learner
  - `revoke_credential()` - Admin credential revocation
  - `transfer()` - Explicitly rejects all transfers (soulbound enforcement)
  - Reverse lookup: `get_credentials_by_course()` and `get_total_credentials_count()`

- **progress-tracker**: On-chain learning progress tracking and eligibility calculation
  - `initialize()` - Contract setup with admin
  - `create_course()` - Register courses with modules and quizzes
  - `enroll()` - Learner course enrollment
  - `complete_module()` - Mark module completion (sequential enforcement)
  - `submit_quiz_score()` - Record quiz results with duplicate prevention
  - `get_progress()` - Retrieve learner progress info
  - `get_quiz_score()` - Verify individual quiz results
  - `is_eligible_for_credential()` - Check credential eligibility
  - Weighted progress calculation: 70% modules + 30% quizzes
  - Credential eligibility event: `credential_eligible` emitted on false → true flip

- **shared**: Utility package with contract-wide constants
  - `MIN_CREDENTIAL_SCORE` (50) - Minimum passing score
  - `MAX_QUIZ_SCORE` (100) - Quiz score ceiling
  - `TOKEN_DECIMALS` (7) - Token decimal places
  - `BASE_REWARD_PER_POINT` (100) - Reward tokens per quiz point
  - `MAX_CREDENTIALS_PAGE_SIZE` (50) - Pagination limit

### Features
- Comprehensive test coverage for all contracts
- Event emission for indexing and off-chain tracking
- Admin authorization on state-changing operations
- Completion-gated credential minting with progress-tracker verification
- Soulbound (non-transferable) credentials permanently bound to earners
- Efficient storage: single reads, no duplicate data structures
- Sequential module ordering enforcement
- Double-claim prevention on token rewards and quiz submissions
