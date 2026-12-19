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

### Governance Flow

```mermaid
sequenceDiagram
    participant Admin as Admin
    participant Voter
    participant Token as learn-token

    Admin->>Token: record_balance_snapshot(address, ledger_height)
    Note over Admin,Token: Repeated once per eligible voter at the current ledger
    Admin->>Token: create_proposal(description, choices, start_time, end_time, snapshot_ledger)
    Token-->>Admin: return proposal_id
    Voter->>Token: vote(voter, proposal_id, choice)
    Token->>Token: balance_at(voter, snapshot_ledger)
    Note over Token: Voting power = balance recorded at snapshot_ledger
    Admin->>Token: execute_proposal(proposal_id)
    Token-->>Admin: return winning_choice
```

### Vesting Flow

```mermaid
sequenceDiagram
    participant Admin as Admin
    participant Beneficiary
    participant Token as learn-token

    Admin->>Token: create_vesting(beneficiary, total_amount, cliff_timestamp, duration_seconds)
    Note over Admin,Token: Nothing is claimable before cliff_timestamp
    Beneficiary->>Token: claim_vested(beneficiary)
    Token->>Token: compute vested amount since last claim
    Token-->>Beneficiary: transfer vested tokens
    Note over Beneficiary,Token: Repeatable; each call releases only newly-vested tokens
```

### Transfer Restriction Flow

```mermaid
sequenceDiagram
    participant Admin as Admin
    participant Token as learn-token

    Admin->>Token: propose_transfer_restriction(WhitelistOnly)
    Token-->>Admin: restriction staged, effective_at = now + 48h
    Note over Admin,Token: cancel_transfer_restriction() may be called instead, any time before the delay elapses
    Admin->>Token: accept_transfer_restriction()
    Token->>Token: verify now >= effective_at
    Token-->>Admin: restriction becomes active
```

### Snapshot Flow

```mermaid
sequenceDiagram
    participant Admin as Admin
    participant Token as learn-token

    Admin->>Token: record_balance_snapshot(address, ledger_height)
    Token->>Token: set_snapshot_balance(address, ledger_height, current_balance)
    Note over Admin,Token: Repeated once per address the snapshot should cover
    Admin->>Token: balance_at(address, ledger_height)
    Token-->>Admin: return recorded balance (0 if never snapshotted)
    Admin->>Token: prune_snapshots(older_than_ledger)
    Token-->>Admin: return count of removed entries
```

## Storage Layout

### progress-tracker Storage

| Key Pattern | Type | Description |
|-------------|------|-------------|
| `Admin` | `Address` | Contract administrator |
| `Course(course_id)` | `Course` | Course configuration |
| `Progress(learner, course_id)` | `ProgressInfo` | Learner progress aggregates |
| `ModuleCompleted(learner, course_id, module_id)` | `bool` | Module completion flag |
| `QuizResult(learner, course_id, quiz_id)` | `QuizResult` | Individual quiz scores |
| `LearnerCourses(learner)` | `Vec<Symbol>` | Index of enrolled courses |

### learn-token Storage

| Key Pattern | Type | Description |
|-------------|------|-------------|
| `Admin` | `Address` | Contract administrator |
| `Name`, `Symbol`, `Decimal` | `String`, `u32` | Token metadata |
| `TotalSupply` | `i128` | Current token supply |
| `MaxSupply` | `i128` | Maximum supply cap |
| `Balance(address)` | `i128` | Token balance |
| `Allowance(owner, spender)` | `AllowanceData` | Spending allowance |
| `RewardClaimed(learner, course_id, quiz_id)` | `bool` | Double-claim prevention |
| `SnapshotBalance(address, ledger_height)` | `i128` | Balance snapshot for governance voting |
| `ProgressTracker` | `Address` | Progress tracker address |

#### learn-token Governance Storage

| Key Pattern | Type | Description |
|-------------|------|-------------|
| `Proposal(proposal_id)` | `Proposal` | Proposal description, choices, voting window, snapshot ledger, running vote totals, and execution result |
| `ProposalCounter` | `u64` | Next proposal ID to assign |
| `Vote(proposal_id, voter)` | `u32` | The choice index a voter cast for a given proposal; presence of the key also prevents double voting |

#### learn-token Vesting Storage

| Key Pattern | Type | Description |
|-------------|------|-------------|
| `VestingSchedule(beneficiary)` | `VestingSchedule` | Total amount, cliff timestamp, vesting duration, creation time, and whether the schedule is fully claimed |
| `VestingClaimed(beneficiary)` | `i128` | Cumulative amount already claimed from vesting; defaults to 0 when unset |

#### learn-token Snapshot Storage

| Key Pattern | Type | Description |
|-------------|------|-------------|
| `SnapshotBalance(address, ledger_height)` | `i128` | Balance recorded for an address at a specific ledger height |
| `SnapshotLedgers` | `Vec<u32>` | Distinct ledger heights that have at least one recorded snapshot |
| `SnapshotAddresses(ledger_height)` | `Vec<Address>` | Addresses snapshotted at a specific ledger height |

#### learn-token Transfer Restriction Storage

| Key Pattern | Type | Description |
|-------------|------|-------------|
| `TransferRestriction` | `TransferRestriction` | Current active transfer restriction mode |
| `PendingTransferRestriction` | `PendingTransferRestriction` | A staged restriction change and when it was initiated, pending its safety delay |
| `Whitelist(address)` | `bool` | Whether an address may receive tokens under the whitelist-only restriction |

### credential-nft Storage

| Key Pattern | Type | Description |
|-------------|------|-------------|
| `Admin` | `Address` | Contract administrator |
| `ProgressTracker` | `Address` | Progress tracker address |
| `Credential(id)` | `CredentialInfo` | Credential data |
| `LearnerCredentials(learner)` | `Vec<u64>` | Learner's credential IDs |
| `CourseCredentials(course_id)` | `Vec<u64>` | Course's credential IDs |
| `CredentialCounter` | `u64` | Total credentials minted |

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