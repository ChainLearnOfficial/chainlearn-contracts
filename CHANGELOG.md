# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- Emergency pause controls (`pause`, `unpause`, and `learn-token` `is_paused`) across contracts
- Contract upgradeability (`upgrade`, `upgrade_multisig`, `wasm_hash`, `upgrade_version`) with admin/multi-sig authorization
- Role-based access control (`grant_role`, `revoke_role`, `has_role`) and multi-sig admin operations (`add_admin`, `remove_admin`, `get_admins`, `execute_multisig_op`)
- Delayed two-step admin transfer lifecycle (`transfer_admin`, `accept_admin`, `cancel_admin_transfer`, `pending_admin`, `set_admin_transfer_delay`)
- On-chain governance for `learn-token` (`create_proposal`, `vote`, `execute_proposal`, `get_proposal`, `proposal_count`)
- Token vesting schedules (`create_vesting`, `claim_vested`, `get_vesting_schedule`, `get_vesting_claimed`)
- Gasless approvals (`permit`, `permit_nonce`), transfer restrictions and allowlisting (`set_transfer_restriction`, `propose_transfer_restriction`, `add_to_whitelist`, `remove_from_whitelist`), and ledger balance snapshots (`snapshot`, `balance_at`, `prune_snapshots`)
- Progress delegation (`delegate_progress`, `revoke_delegation`, `delegated_to`, `complete_module_for`, `submit_quiz_score_for`) and learner analytics/achievements (`get_achievements`, `get_learner_stats`, `export_progress`)
- Multi-layer malware and secret-scanning CI workflow (`.github/workflows/malware-protection.yml`, `.gitleaks.toml`, `scripts/malware_scan.py`)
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
