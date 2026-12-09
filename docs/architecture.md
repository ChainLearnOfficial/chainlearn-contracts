# Architecture

ChainLearn is a Soroban smart contract workspace for a Stellar-based learning platform. This document describes the contract relationships, data flow, and storage layout.

## Contract Relationships

```
┌─────────────────────────────────────────────────────────────────────────────┐
│                           ChainLearn Architecture                           │
├─────────────────────────────────────────────────────────────────────────────┤
│                                                                             │
│  ┌──────────────────┐                                                      │
│  │   progress-      │◄─────────────────────────────────────────────────┐   │
│  │   tracker        │                                                  │   │
│  │                  │  get_quiz_score()                                │   │
│  │  • enroll()      │◄────────────────────────┐                       │   │
│  │  • complete_     │                          │                       │   │
│  │    module()      │  is_eligible_for_        │                       │   │
│  │  • submit_quiz_  │    credential()          │                       │   │
│  │    score()       │◄─────────────────────┐   │                       │   │
│  │  • get_progress()│   get_course_score() │   │                       │   │
│  └──────────────────┘                      │   │                       │   │
│          ▲                                 │   │                       │   │
│          │                                 │   │                       │   │
│          │ creates                         │   │                       │   │
│          │                                 │   │                       │   │
│  ┌───────┴───────┐                         │   │                       │   │
│  │   Admin       │                         │   │                       │   │
│  │   (Stellar    │─────────────────────────┼───┼───────────────────────┘   │
│  │    Account)   │                         │   │                           │
│  └───────────────┘                         │   │                           │
│          │                                 │   │                           │
│          │ deploys & initializes           │   │                           │
│          ▼                                 ▼   ▼                           │
│  ┌──────────────────┐           ┌──────────────────┐                      │
│  │   learn-token    │           │  credential-nft  │                      │
│  │                  │           │                  │                      │
│  │  • claim_reward()│           │  • mint_         │                      │
│  │  • mint()        │           │    credential()  │                      │
│  │  • transfer()    │           │  • verify_       │                      │
│  │  • burn()        │           │    credential()  │                      │
│  └──────────────────┘           │  • revoke_       │                      │
│                                 │    credential()  │                      │
│                                 └──────────────────┘                      │
│                                                                             │
└─────────────────────────────────────────────────────────────────────────────┘
```

### Cross-Contract Dependencies

- **learn-token** calls **progress-tracker** to verify quiz scores before minting rewards
- **credential-nft** calls **progress-tracker** to verify course completion before minting credentials
- Both contracts must be initialized with the **progress-tracker** contract address

## Data Flow

### Learner Journey

```mermaid
sequenceDiagram
    participant Learner
    participant Tracker as progress-tracker
    participant Token as learn-token
    participant NFT as credential-nft

    Learner->>Tracker: Enroll in Course
    Learner->>Tracker: Complete Modules
    Learner->>Tracker: Submit Quiz Scores
    Learner->>Token: Claim Rewards
    Learner->>NFT: Receive Credential NFT
```

### Reward Claim Flow

```mermaid
sequenceDiagram
    participant Learner
    participant Token as learn-token
    participant Tracker as progress-tracker

    Learner->>Token: claim_reward(learner, course_id, quiz_id)
    Token->>Tracker: get_quiz_score(learner, course_id, quiz_id)
    Tracker-->>Token: return verified_score
    Token-->>Learner: mint(reward_amount)
```

### Credential Mint Flow

```mermaid
sequenceDiagram
    participant Admin as Admin/Caller
    participant NFT as credential-nft
    participant Tracker as progress-tracker

    Admin->>NFT: mint_credential(caller, to, course_id, score, metadata_uri)
    NFT->>Tracker: is_eligible_for_credential()
    Tracker-->>NFT: return true/false
    NFT->>Tracker: get_course_score()
    Tracker-->>NFT: return verified_score
    NFT-->>Admin: return credential_id
```

## Storage Layout

### progress-tracker Storage (`ProgressTrackerDataKey`)

Source: `contracts/progress-tracker/src/types.rs`

| Key Pattern | Value Type | Description |
|-------------|------------|-------------|
| `Admin` | `Address` | Contract administrator |
| `Course(Symbol)` | `Course` | Course configuration |
| `Progress(Address, Symbol)` | `ProgressInfo` | Learner progress aggregates |
| `ModuleCompleted(Address, Symbol, Symbol)` | `bool` | Module completion flag |
| `QuizResult(Address, Symbol, Symbol)` | `QuizResult` | Individual quiz score record |
| `Metadata` | `ContractMetadata` | On-chain contract name and version set on `initialize()` |
| `Paused` | `bool` | Emergency pause state |
| `LearnerCourses(Address)` | `Vec<Symbol>` | Enrolled course IDs in enrollment order |
| `Version` | `u32` | On-chain upgrade version counter (starts at `0`) |
| `DelegatedTo(Address)` | `Address` | Address a learner delegated progress-tracking to |
| `StorageSize` | `u32` | Running count of persistent storage entries written |
| `Achievements(Address)` | `Vec<Achievement>` | Achievements earned by a learner |
| `AchievementEarned(Address, AchievementType)` | `bool` | Deduplication flag for earned achievement types |
| `WasmHash` | `BytesN<32>` | WASM hash installed via `upgrade()` |
| `PendingAdmin` | `PendingAdminTransfer` | In-flight delayed admin transfer awaiting delay |
| `AdminTransferDelay` | `u64` | Configurable admin-transfer delay in seconds |
| `TagIndex(Symbol)` | `Vec<Symbol>` | Reverse index mapping a tag to course IDs |
| `Role(RoleKey)` | `bool` | Role assignment flag per address and `AdminRole` |

### learn-token Storage (`TokenDataKey`)

Source: `contracts/learn-token/src/storage.rs`

| Key Pattern | Value Type | Description |
|-------------|------------|-------------|
| `Admin` | `Address` | Contract administrator |
| `Name` | `String` | Token display name |
| `Symbol` | `String` | Token ticker symbol |
| `Decimal` | `u32` | Token decimal precision |
| `Balance(Address)` | `i128` | Account token balance |
| `Allowance(AllowanceKey)` | `AllowanceData` | Owner-to-spender allowance and expiration ledger |
| `TotalSupply` | `i128` | Current circulating token supply |
| `RewardClaimed(RewardKey)` | `bool` | Double-claim prevention per learner/course/quiz |
| `ProgressTracker` | `Address` | Authorized progress-tracker contract address |
| `MaxSupply` | `i128` | Maximum mintable token supply cap |
| `Metadata` | `ContractMetadata` | On-chain contract name and version set on `initialize()` |
| `TransferRestriction` | `TransferRestriction` | Active transfer restriction mode |
| `PendingTransferRestriction` | `PendingTransferRestriction` | Staged whitelist-only restriction awaiting safety delay |
| `Whitelist(Address)` | `bool` | Address whitelist status for `WhitelistOnly` mode |
| `Snapshot(u32)` | `Map<Address, i128>` | Balance snapshot recorded at a ledger height |
| `SnapshotBalance(SnapshotBalanceKey)` | `i128` | Per-address balance at a snapshot ledger height |
| `SnapshotLedgers` | `Vec<u32>` | Distinct ledger heights with recorded snapshots |
| `SnapshotAddresses(u32)` | `Vec<Address>` | Addresses snapshotted at a specific ledger height |
| `AllowanceSpenders(Address)` | `Vec<Address>` | Registry of spenders approved by an owner for sweeping |
| `WasmHash` | `BytesN<32>` | WASM hash installed via `upgrade()` / `upgrade_multisig()` |
| `UpgradeVersion` | `u32` | Number of contract upgrades performed (starts at `0`) |
| `LastTransfer(Address)` | `u32` | Ledger sequence of most recent transfer for cooldowns |
| `Role(RoleKey)` | `bool` | Role assignment flag per address and `AdminRole` |
| `TotalMintedTo(Address)` | `i128` | Cumulative token amount ever minted to an address |
| `ClaimHistory(Address)` | `Vec<ClaimRecord>` | Append-only history of a learner's reward claims |
| `Paused` | `bool` | Emergency pause state |
| `VestingSchedule(Address)` | `VestingSchedule` | Token vesting schedule for a beneficiary |
| `VestingClaimed(Address)` | `i128` | Cumulative amount already claimed from a vesting schedule |
| `Proposal(u64)` | `Proposal` | Governance proposal keyed by proposal ID |
| `ProposalCounter` | `u64` | Monotonic governance proposal counter |
| `Vote(ProposalVoteKey)` | `u32` | Per-voter recorded choice for a proposal |
| `PermitNonce(Address)` | `u64` | Per-address permit nonce for replay protection |
| `StorageEntryCount` | `u32` | Count of persistent storage entries created |
| `Admins` | `Vec<AdminEntry>` | List of registered admins and assigned roles |
| `PendingAdmin` | `PendingAdminTransfer` | In-flight delayed admin transfer awaiting delay |
| `AdminTransferDelay` | `u64` | Configurable admin-transfer delay in seconds |

### credential-nft Storage (`CredentialDataKey`)

Source: `contracts/credential-nft/src/metadata.rs`

| Key Pattern | Value Type | Description |
|-------------|------------|-------------|
| `Admin` | `Address` | Contract administrator |
| `ProgressTracker` | `Address` | Authorized progress-tracker contract address |
| `CredentialCounter` | `u64` | Total credentials minted (next ID counter) |
| `Credential(u64)` | `CredentialInfo` | Full soulbound credential record |
| `LearnerCredentials(Address)` | `Vec<u64>` | Credential IDs owned by a learner |
| `CourseCredential(Address, Symbol)` | `u64` | Deduplication index mapping `(learner, course_id)` to credential ID |
| `CourseCredentials(Symbol)` | `Vec<u64>` | Credential IDs issued for a course |
| `Revoked(u64)` | `bool` | Fast single-bool revocation mirror for `is_credential_valid()` |
| `Metadata` | `ContractMetadata` | On-chain contract name and version set on `initialize()` |
| `RevocationReason(u64)` | `String` | Recorded reason for a credential's revocation |
| `Display(u64)` | `CredentialDisplay` | Display properties for a credential |
| `CertificateURI(Address, Symbol)` | `String` | Generated certificate URI for a learner and course |
| `Paused` | `bool` | Emergency pause state |
| `StorageSize` | `u32` | Running count of persistent storage entries written |
| `WasmHash` | `BytesN<32>` | WASM hash installed via `upgrade()` |
| `UpgradeVersion` | `u32` | Number of contract upgrades performed (starts at `0`) |
| `PendingAdmin` | `PendingAdminTransfer` | In-flight delayed admin transfer awaiting delay |
| `AdminTransferDelay` | `u64` | Configurable admin-transfer delay in seconds |
| `Role(RoleKey)` | `bool` | Role assignment flag per address and `AdminRole` |

## Shared Package

The `chainlearn-shared` package provides common types and constants:

- `MIN_CREDENTIAL_SCORE` (50): Minimum score for credential eligibility
- `MAX_QUIZ_SCORE` (100): Maximum quiz score
- `TOKEN_DECIMALS` (7): Token decimal places
- `BASE_REWARD_PER_POINT` (100): Tokens per quiz point
- `MAX_CREDENTIALS_PAGE_SIZE` (50): Pagination limit

## Security Model Summary

- All state-changing functions require authorization
- Cross-contract calls verify on-chain progress before rewards/credentials
- Double-claim prevention via per-quiz tracking
- Soulbound (non-transferable) credentials
- Admin-only operations for sensitive actions
- Emergency pause capability

## Related Documentation

- [Security Model](./security.md)
- [Upgrade Guide](./upgrade-guide.md)
- [Integration Guide](./integration-guide.md)