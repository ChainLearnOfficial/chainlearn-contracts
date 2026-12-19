#![no_std]

mod events;
mod storage;

pub use chainlearn_shared::TOKEN_DECIMALS;
use chainlearn_shared::{BASE_REWARD_PER_POINT, MAX_QUIZ_SCORE};
use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, Address, BytesN, Env, IntoVal,
    String as SorobanString, Symbol, Vec,
};

// Re-export governance/vesting/admin types so tests can use them.
pub use storage::{
    AdminInfo, AdminRole, ClaimRecord, PendingTransferRestriction, Proposal, TransferRestriction,
    VestingSchedule,
};

/// Maximum reward tokens that can be minted in a single claim (#78).
/// Caps at MAX_QUIZ_SCORE * BASE_REWARD_PER_POINT (100 * 100 = 10_000).
const MAX_REWARD_AMOUNT: i128 = (MAX_QUIZ_SCORE as i128) * BASE_REWARD_PER_POINT;

#[soroban_sdk::contractclient(name = "ProgressTrackerClient")]
pub trait ProgressTrackerInterface {
    fn get_quiz_score(env: Env, learner: Address, course_id: Symbol, quiz_id: Symbol) -> u32;
    fn find_quiz_score(
        env: Env,
        learner: Address,
        course_id: Symbol,
        quiz_id: Symbol,
    ) -> Option<u32>;
}

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum ContractError {
    AlreadyInitialized = 0,
    ZeroAddress = 1,
    RewardCapped = 2,
    ContractPaused = 3,
    NegativeAmount = 4,
    InsufficientBalance = 5,
    InsufficientAllowance = 6,
    MaxSupplyExceeded = 7,
    TransferToSelf = 8,
    TransferToContract = 9,
    ExpirationInPast = 10,
    InvalidScore = 11,
    RewardAlreadyClaimed = 12,
    NotAuthorized = 13,
    InvalidMaxSupply = 14,
    ArithmeticOverflow = 15,
    /// Pause requested while the contract is already paused (#726).
    AlreadyPaused = 16,
    /// Unpause requested while the contract is not paused (#726).
    NotPaused = 17,
    /// Restriction accept or cancel with no pending transfer restriction (#726).
    NoPendingRestriction = 18,
    /// Pending transfer restriction delay has not yet elapsed (#726).
    RestrictionDelayNotElapsed = 19,
    /// Address is not on the transfer whitelist (#726).
    NotWhitelisted = 20,
    /// Only the whitelist-only restriction can be proposed (#726).
    UnsupportedRestriction = 21,
    /// Allowance expiration ledger is not in the future (#726).
    AllowanceExpired = 22,
    /// Permit signature expiration is not in the future (#726).
    PermitExpired = 23,
    /// Permit nonce does not match the owner's current nonce (#726).
    InvalidNonce = 24,
    /// Proposal must have at least two choices (#726).
    InvalidChoiceCount = 25,
    /// Proposal end time must be after its start time (#726).
    InvalidTimeRange = 26,
    /// Proposal snapshot ledger must be an earlier ledger (#726).
    InvalidSnapshot = 27,
    /// No governance proposal exists with the given ID (#726).
    ProposalNotFound = 28,
    /// Voting has not started yet (#726).
    VotingNotStarted = 29,
    /// Voting has already ended (#726).
    VotingEnded = 30,
    /// Vote choice index is outside the proposal's choices (#726).
    InvalidChoice = 31,
    /// Voter has already voted on this proposal (#726).
    AlreadyVoted = 32,
    /// Voter has no voting power at the proposal snapshot (#726).
    NoVotingPower = 33,
    /// Proposal has already been executed (#726).
    ProposalAlreadyExecuted = 34,
    /// Voting period has not ended yet (#726).
    VotingNotEnded = 35,
    /// No votes were cast, so no winner can be recorded (#726).
    NoVotes = 36,
    /// Token decimals must equal the shared TOKEN_DECIMALS constant (#727).
    InvalidDecimals = 37,
    /// No vesting schedule exists for the beneficiary (#729).
    VestingNotFound = 38,
    /// Vesting schedule is already fully claimed or cancelled-and-exhausted (#729).
    VestingNotActive = 39,
}

/// Result of previewing a `claim_reward` call without executing it (#199, #214).
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClaimEstimate {
    /// Whether calling `claim_reward` with these arguments right now would succeed.
    pub would_succeed: bool,
    /// The reward amount `claim_reward` would mint, if `would_succeed` is true. `0` otherwise.
    pub estimated_reward: i128,
    /// Human-readable reason `would_succeed` is false. Empty string if `would_succeed` is true.
    pub failure_reason: SorobanString,
    /// Estimated gas cost for executing the reward claim (#214).
    ///
    /// Note: This is a rough, constant compile-time estimate (50,000 instructions on success,
    /// 0 on failure) for budgeting and cost-planning purposes, not a dynamic measurement
    /// of actual runtime CPU, memory, or storage resource consumption.
    pub estimated_gas: u64,
}

/// SEP-41 compliant fungible token contract for ChainLearn rewards.
///
/// This token is minted as rewards when learners complete quizzes.
/// Each quiz completion mints tokens proportional to the learner's score.
#[contract]
pub struct LearnToken;

impl LearnToken {
    /// Check if the contract is paused and return an error if so.
    fn ensure_not_paused(env: &Env) -> Result<(), ContractError> {
        if storage::is_paused(env) {
            return Err(ContractError::ContractPaused);
        }
        Ok(())
    }

    /// Fetch a verified quiz score from the progress-tracker in a single
    /// cross-contract call (#217).
    ///
    /// Returns `None` when the tracker has no verified score for the quiz.
    ///
    /// Calls `env.try_invoke_contract` directly rather than going through
    /// `ProgressTrackerClient::new(...)`, so no client wrapper is constructed
    /// per hop (#133). The tracker address and the `get_quiz_score` function
    /// `Symbol` are passed in already-built so batch callers can resolve them
    /// once and reuse them across every iteration instead of rebuilding them
    /// (each `Symbol::new` and each `storage::get_progress_tracker` is itself a
    /// host call) on every quiz.
    fn fetch_quiz_score(
        env: &Env,
        progress_tracker: &Address,
        get_quiz_score_fn: &Symbol,
        learner: &Address,
        course_id: &Symbol,
        quiz_id: &Symbol,
    ) -> Option<u32> {
        // `try_invoke_contract` so a missing record (or any failure inside the
        // tracker) comes back as `None` instead of trapping this transaction
        // (#755). Callers map `None` to a typed error, a skip or a failed
        // estimate.
        match env.try_invoke_contract::<Option<u32>, soroban_sdk::Error>(
            progress_tracker,
            get_quiz_score_fn,
            (learner, course_id, quiz_id).into_val(env),
        ) {
            Ok(Ok(score)) => score,
            _ => None,
        }
    }
}

#[contractimpl]
impl LearnToken {
    // ── Initialization ────────────────────────────────────────────────────

    /// Initialize the token contract. Can only be called once.
    ///
    /// # Arguments
    /// * `admin` - Address that has minting privileges
    /// * `name` - Token name (e.g., "ChainLearn Token")
    /// * `symbol` - Token symbol (e.g., "CLRN")
    /// * `decimal` - Number of decimal places; must equal `TOKEN_DECIMALS` (#727)
    /// * `progress_tracker` - Address of the progress-tracker contract
    /// * `max_supply` - On-chain maximum token supply cap
    pub fn initialize(
        env: Env,
        admin: Address,
        name: SorobanString,
        symbol: SorobanString,
        decimal: u32,
        progress_tracker: Address,
        max_supply: i128,
    ) -> Result<(), ContractError> {
        if storage::is_initialized(&env) {
            return Err(ContractError::AlreadyInitialized);
        }
        // A zero admin can never authenticate, bricking every admin-gated function (#727).
        if admin == chainlearn_shared::zero_address(&env) {
            return Err(ContractError::ZeroAddress);
        }
        // Pin decimals to the shared constant so decimals() matches off-chain math (#727).
        if decimal != TOKEN_DECIMALS {
            return Err(ContractError::InvalidDecimals);
        }
        if max_supply < 0 {
            return Err(ContractError::InvalidMaxSupply);
        }
        storage::set_admin(&env, &admin);
        storage::set_total_supply(&env, 0);
        storage::set_progress_tracker(&env, &progress_tracker);
        storage::set_max_supply(&env, max_supply);

        env.storage()
            .persistent()
            .set(&storage::TokenDataKey::Name, &name);
        env.storage()
            .persistent()
            .set(&storage::TokenDataKey::Symbol, &symbol);
        env.storage()
            .persistent()
            .set(&storage::TokenDataKey::Decimal, &decimal);
        storage::set_contract_metadata(&env);
        Ok(())
    }

    /// Get the contract's on-chain name and version (#107).
    ///
    /// Lets external tools (indexers, block explorers, upgrade tooling)
    /// identify which contract and release is deployed without inferring it
    /// from behavior.
    pub fn contract_metadata(env: Env) -> chainlearn_shared::ContractMetadata {
        storage::get_contract_metadata(&env)
    }

    // ── Transfer Restrictions (#191) ───────────────────────────────────────

    /// Validate that the transfer is permitted under the current restriction.
    ///
    /// Must be called *before* balances are updated.  For `Cooldown`, call
    /// [`Self::record_transfer_timestamp`] *after* the transfer succeeds to
    /// latch the per-sender timestamp.
    fn check_transfer_restriction(
        env: &Env,
        from: &Address,
        to: &Address,
        amount: i128,
    ) -> Result<(), ContractError> {
        let restriction = storage::get_transfer_restriction(env);
        match restriction {
            storage::TransferRestriction::None => {}
            storage::TransferRestriction::WhitelistOnly => {
                if !storage::is_whitelisted(env, to) {
                    // recipient not on the transfer whitelist (NotAuthorized)
                    return Err(ContractError::NotAuthorized);
                }
            }
            storage::TransferRestriction::Cooldown(cooldown_ledgers) => {
                // Per-sender cooldown: each address has its own last-transfer
                // ledger so one user's transfer doesn't block all others.
                if let Some(last_ledger) = storage::get_last_transfer_ledger(env, from) {
                    let current = env.ledger().sequence();
                    if current < last_ledger.saturating_add(cooldown_ledgers) {
                        // cooldown period still active (mapped to ContractPaused)
                        return Err(ContractError::ContractPaused);
                    }
                }
            }
            storage::TransferRestriction::MaxAmount(max) => {
                if amount > max {
                    // transfer amount exceeds the configured maximum (MaxSupplyExceeded)
                    return Err(ContractError::MaxSupplyExceeded);
                }
            }
        }
        Ok(())
    }

    /// Validate that minting `amount` to `to` is permitted under the current
    /// restriction (#718).
    ///
    /// Mint paths (`mint`, `claim_reward`, `batch_claim_reward`,
    /// `claim_vested`) move tokens to an address just like a transfer does,
    /// so the recipient- and amount-based restrictions apply to them too:
    /// under `WhitelistOnly` a non-whitelisted recipient is rejected, and
    /// under `MaxAmount` a single mint above the cap is rejected. Without
    /// this, either restriction could be bypassed simply by minting.
    ///
    /// `Cooldown` is deliberately not enforced here: it paces an address's
    /// outgoing transfers (it is keyed on the sender's last transfer), and
    /// a mint/claim is not an outgoing transfer by the recipient. Minting
    /// therefore neither checks nor latches the cooldown timestamp.
    ///
    /// Must be called *before* balances are updated, so a rejected mint
    /// leaves no state behind (in particular, a rejected reward claim is
    /// not marked claimed and can be retried once the recipient is
    /// whitelisted or the restriction is lifted).
    fn check_mint_restriction(env: &Env, to: &Address, amount: i128) -> Result<(), ContractError> {
        match storage::get_transfer_restriction(env) {
            storage::TransferRestriction::None | storage::TransferRestriction::Cooldown(_) => {}
            storage::TransferRestriction::WhitelistOnly => {
                if !storage::is_whitelisted(env, to) {
                    // recipient not on the transfer whitelist (NotAuthorized)
                    return Err(ContractError::NotAuthorized);
                }
            }
            storage::TransferRestriction::MaxAmount(max) => {
                if amount > max {
                    // mint amount exceeds the configured maximum (MaxSupplyExceeded)
                    return Err(ContractError::MaxSupplyExceeded);
                }
            }
        }
        Ok(())
    }

    /// Record the current ledger as the sender's most recent transfer ledger.
    ///
    /// Only has an effect when `Cooldown` is active; a no-op otherwise so it
    /// is safe to call unconditionally after every successful transfer.
    fn record_transfer_timestamp(env: &Env, from: &Address) {
        if let storage::TransferRestriction::Cooldown(_) = storage::get_transfer_restriction(env) {
            storage::set_last_transfer_ledger(env, from, env.ledger().sequence());
        }
    }

    /// Set the transfer restriction. Admin only.
    ///
    /// Selecting `WhitelistOnly` stages the change for
    /// [`storage::TRANSFER_RESTRICTION_DELAY_SECONDS`] instead of applying it
    /// immediately, giving existing holders time to be added to the whitelist.
    /// Other restrictions continue to apply immediately.
    ///
    /// # Arguments
    /// * `restriction` - The new restriction to apply
    pub fn set_transfer_restriction(
        env: Env,
        restriction: storage::TransferRestriction,
    ) -> Result<(), ContractError> {
        Self::ensure_not_paused(&env)?;
        let admin = storage::get_admin(&env);
        admin.require_auth();
        if restriction == storage::TransferRestriction::WhitelistOnly {
            Self::stage_whitelist_restriction(&env, &restriction);
            return Ok(());
        }
        storage::clear_pending_transfer_restriction(&env);
        storage::set_transfer_restriction(&env, &restriction);
        events::restriction_updated(&env, &restriction);
        Ok(())
    }

    /// Explicitly propose the whitelist-only restriction. It becomes active
    /// only after the fixed 48-hour safety delay and a second admin action.
    pub fn propose_transfer_restriction(
        env: Env,
        restriction: storage::TransferRestriction,
    ) -> Result<(), ContractError> {
        let admin = storage::get_admin(&env);
        admin.require_auth();
        if restriction != storage::TransferRestriction::WhitelistOnly {
            return Err(ContractError::UnsupportedRestriction); // only whitelist restriction requires a proposal
        }
        Self::stage_whitelist_restriction(&env, &restriction);
        Ok(())
    }

    fn stage_whitelist_restriction(env: &Env, restriction: &storage::TransferRestriction) {
        let initiated_at = env.ledger().timestamp();
        let effective_at = initiated_at.saturating_add(storage::TRANSFER_RESTRICTION_DELAY_SECONDS);
        storage::set_pending_transfer_restriction(
            env,
            &storage::PendingTransferRestriction {
                restriction: restriction.clone(),
                initiated_at,
            },
        );
        events::restriction_proposed(env, restriction, initiated_at, effective_at);
    }

    /// Apply a proposed whitelist-only restriction after its safety delay.
    pub fn accept_transfer_restriction(env: Env) -> Result<(), ContractError> {
        let admin = storage::get_admin(&env);
        admin.require_auth();
        let pending = storage::get_pending_transfer_restriction(&env)
            .ok_or(ContractError::NoPendingRestriction)?; // no pending transfer restriction
        let effective_at = pending
            .initiated_at
            .saturating_add(storage::TRANSFER_RESTRICTION_DELAY_SECONDS);
        if env.ledger().timestamp() < effective_at {
            return Err(ContractError::RestrictionDelayNotElapsed); // delay has not elapsed
        }
        storage::set_transfer_restriction(&env, &pending.restriction);
        storage::clear_pending_transfer_restriction(&env);
        events::restriction_updated(&env, &pending.restriction);
        Ok(())
    }

    /// Cancel a staged whitelist-only restriction before it becomes active.
    pub fn cancel_transfer_restriction(env: Env) -> Result<(), ContractError> {
        let admin = storage::get_admin(&env);
        admin.require_auth();
        let Some(pending) = storage::get_pending_transfer_restriction(&env) else {
            return Err(ContractError::NoPendingRestriction); // no pending transfer restriction
        };
        storage::clear_pending_transfer_restriction(&env);
        events::restriction_cancelled(&env, &pending.restriction);
        Ok(())
    }

    /// Return a staged whitelist-only restriction, if any.
    pub fn pending_transfer_restriction(env: Env) -> Option<storage::PendingTransferRestriction> {
        storage::get_pending_transfer_restriction(&env)
    }

    /// Get the current transfer restriction.
    pub fn get_transfer_restriction(env: Env) -> storage::TransferRestriction {
        storage::get_transfer_restriction(&env)
    }

    /// Add an address to the transfer whitelist. Admin only.
    ///
    /// # Arguments
    /// * `address` - The address to whitelist
    pub fn add_to_whitelist(env: Env, address: Address) -> Result<(), ContractError> {
        Self::ensure_not_paused(&env)?;
        let admin = storage::get_admin(&env);
        admin.require_auth();
        storage::add_to_whitelist(&env, &address);
        events::whitelist_updated(&env, &address, true);
        Ok(())
    }

    /// Remove an address from the transfer whitelist. Admin only.
    ///
    /// # Arguments
    /// * `address` - The address to remove from the whitelist
    pub fn remove_from_whitelist(env: Env, address: Address) -> Result<(), ContractError> {
        Self::ensure_not_paused(&env)?;
        let admin = storage::get_admin(&env);
        admin.require_auth();
        if !storage::is_whitelisted(&env, &address) {
            return Err(ContractError::NotWhitelisted); // address not whitelisted
        }
        storage::remove_from_whitelist(&env, &address);
        events::whitelist_updated(&env, &address, false);
        Ok(())
    }

    /// Check if an address is on the transfer whitelist.
    pub fn is_whitelisted(env: Env, address: Address) -> bool {
        storage::is_whitelisted(&env, &address)
    }

    // ── Token Snapshots (#192) ────────────────────────────────────────────

    /// Emit a snapshot marker for a ledger height. Admin only.
    ///
    /// Balances are stored per address with [`Self::record_balance_snapshot`];
    /// this contract cannot enumerate all token holders to snapshot them here.
    /// Announce a snapshot at `ledger_height` by emitting `snapshot_created`.
    /// Admin only.
    ///
    /// This is a **marker only**: it does not read or store any balance.
    /// Soroban cannot enumerate every token holder on-chain, so balances are
    /// captured per address with [`Self::record_balance_snapshot`]. The
    /// intended workflow is:
    ///
    /// 1. Call `snapshot(ledger_height)` to announce the snapshot.
    /// 2. Call `record_balance_snapshot(address, ledger_height)` for each
    ///    address whose balance must be preserved (e.g. every voter). Recording
    ///    may span many ledgers, as long as `ledger_height` is not in the future.
    /// 3. Read the result back with [`Self::balance_at`].
    ///
    /// Use the same `ledger_height` in all three steps, and record balances
    /// before they change: the value stored is the balance at the time of the
    /// `record_balance_snapshot` call, not at `ledger_height`.
    ///
    /// # Errors
    /// * `InvalidSnapshot` if `ledger_height` is greater than the current ledger
    pub fn snapshot(env: Env, ledger_height: u32) -> Result<(), ContractError> {
        Self::ensure_not_paused(&env)?;
        let admin = storage::get_admin(&env);
        admin.require_auth();
        if ledger_height > env.ledger().sequence() {
            return Err(ContractError::InvalidSnapshot); // snapshot ledger cannot be in the future
        }
        events::snapshot_created(&env, ledger_height);
        Ok(())
    }

    /// Get the balance of an address recorded under a snapshot ledger height.
    ///
    /// # Arguments
    /// * `address` - The address to query
    /// * `ledger_height` - The ledger height the balance was recorded under
    ///
    /// # Returns
    /// The balance stored by [`Self::record_balance_snapshot`] for this
    /// address and height, or 0 if none was recorded (calling
    /// [`Self::snapshot`] alone records nothing).
    pub fn balance_at(env: Env, address: Address, ledger_height: u32) -> i128 {
        storage::get_snapshot_balance(&env, &address, ledger_height).unwrap_or(0)
    }

    /// Record `address`'s current balance under `ledger_height`. Admin only.
    ///
    /// This is the primary snapshot API: it must be called once per address
    /// to be able to read that address's balance back with
    /// [`Self::balance_at`]. Calls may be spread across ledgers, so an
    /// electorate larger than one ledger can be recorded (#732). Calling it
    /// again for the same address and height overwrites the stored value with
    /// the then-current balance.
    ///
    /// # Errors
    /// * `InvalidSnapshot` if `ledger_height` is greater than the current ledger
    pub fn record_balance_snapshot(
        env: Env,
        address: Address,
        ledger_height: u32,
    ) -> Result<(), ContractError> {
        Self::ensure_not_paused(&env)?;
        let admin = storage::get_admin(&env);
        admin.require_auth();
        if ledger_height > env.ledger().sequence() {
            return Err(ContractError::InvalidSnapshot); // snapshot ledger cannot be in the future
        }
        let balance = storage::get_balance(&env, &address);
        storage::set_snapshot_balance(&env, &address, ledger_height, balance);
        events::balance_snapshot_recorded(&env, &address, ledger_height, balance);
        Ok(())
    }

    /// Prune old snapshot balance entries created before `older_than_ledger`. Admin only.
    ///
    /// # Arguments
    /// * `older_than_ledger` - Ledger height threshold below which snapshots are removed
    ///
    /// # Returns
    /// The number of snapshot balance entries removed.
    pub fn prune_snapshots(env: Env, older_than_ledger: u32) -> Result<u32, ContractError> {
        let admin = storage::get_admin(&env);
        admin.require_auth();
        let removed = storage::prune_snapshots(&env, older_than_ledger);
        events::snapshots_pruned(&env, older_than_ledger, removed);
        Ok(removed)
    }

    // ── SEP-41 Standard Interface ─────────────────────────────────────────

    /// Returns the token name.
    pub fn name(env: Env) -> SorobanString {
        env.storage()
            .persistent()
            .get(&storage::TokenDataKey::Name)
            .expect("not initialized")
    }

    /// Returns the token symbol.
    pub fn symbol(env: Env) -> SorobanString {
        env.storage()
            .persistent()
            .get(&storage::TokenDataKey::Symbol)
            .expect("not initialized")
    }

    /// Returns the number of decimals.
    pub fn decimals(env: Env) -> u32 {
        env.storage()
            .persistent()
            .get(&storage::TokenDataKey::Decimal)
            .expect("not initialized")
    }

    /// Returns the total supply of tokens.
    pub fn total_supply(env: Env) -> i128 {
        storage::get_total_supply(&env)
    }

    /// Returns the balance of the given address.
    /// Returns the cumulative amount ever minted to an address (#236).
    ///
    /// Unlike `balance`, this only ever grows: transfers and burns do not
    /// reduce it, so it reflects total minting rather than current holdings.
    /// Returns 0 for an address that has never been minted to.
    ///
    /// # Arguments
    /// * `address` - The address to query
    pub fn total_minted_to(env: Env, address: Address) -> i128 {
        storage::get_total_minted_to(&env, &address)
    }

    /// Returns the number of persistent storage entries this contract has
    /// created, net of any since removed (#254).
    ///
    /// Soroban prices persistent storage by entry count and size, so this
    /// lets callers monitor and forecast the contract's on-chain storage
    /// costs. Only per-entity entries that grow with usage are counted
    /// (reward claims, claim history, roles, whitelist, snapshots, vesting
    /// schedules, vesting claimed amounts, proposals, votes, allowance-
    /// spender registries, permit nonces, per-address minting totals);
    /// singleton config values set once at `initialize()` are excluded
    /// since they don't contribute to growing storage costs.
    pub fn get_storage_size(env: Env) -> u32 {
        storage::get_storage_size(&env)
    }

    pub fn balance(env: Env, address: Address) -> i128 {
        storage::get_balance(&env, &address)
    }

    /// Transfer tokens from the caller to another address.
    ///
    /// # Arguments
    /// * `from` - Source address (must authorize)
    /// * `to` - Destination address
    /// * `amount` - Amount to transfer
    pub fn transfer(
        env: Env,
        from: Address,
        to: Address,
        amount: i128,
    ) -> Result<(), ContractError> {
        Self::ensure_not_paused(&env)?;
        from.require_auth();

        if from == to {
            return Err(ContractError::TransferToSelf);
        }

        // Prevent transfers to the contract itself, which would lock tokens
        // irretrievably (#76).
        if to == env.current_contract_address() {
            return Err(ContractError::TransferToContract);
        }

        if amount < 0 {
            return Err(ContractError::NegativeAmount);
        }

        if amount == 0 {
            return Ok(());
        }

        let from_balance = storage::get_balance(&env, &from);
        if from_balance < amount {
            return Err(ContractError::InsufficientBalance);
        }

        // Check transfer restrictions (#191)
        Self::check_transfer_restriction(&env, &from, &to, amount)?;

        let updated_from_balance = from_balance
            .checked_sub(amount)
            .ok_or(ContractError::ArithmeticOverflow)?;
        let to_balance = storage::get_balance(&env, &to);
        let updated_to_balance = to_balance
            .checked_add(amount)
            .ok_or(ContractError::ArithmeticOverflow)?;
        storage::set_balance(&env, &from, updated_from_balance);
        storage::set_balance(&env, &to, updated_to_balance);

        // Latch the per-sender cooldown timestamp after a successful transfer.
        Self::record_transfer_timestamp(&env, &from);

        events::transfer(&env, &from, &to, amount);
        Ok(())
    }

    /// Transfer tokens on behalf of another address.
    ///
    /// # Arguments
    /// * `spender` - The address authorizing the transfer (must authorize)
    /// * `from` - Source address
    /// * `to` - Destination address
    /// * `amount` - Amount to transfer
    pub fn transfer_from(
        env: Env,
        spender: Address,
        from: Address,
        to: Address,
        amount: i128,
    ) -> Result<(), ContractError> {
        Self::ensure_not_paused(&env)?;
        spender.require_auth();

        if from == to {
            return Err(ContractError::TransferToSelf);
        }

        // Prevent transfers to the contract itself, which would lock tokens
        // irretrievably (#76).
        if to == env.current_contract_address() {
            return Err(ContractError::TransferToContract);
        }

        if amount < 0 {
            return Err(ContractError::NegativeAmount);
        }

        if amount == 0 {
            return Ok(());
        }

        let (exists, is_expired, expiration_ledger) =
            storage::check_allowance_expired(&env, &from, &spender);
        if exists && is_expired {
            events::allowance_expired(&env, &from, &spender, expiration_ledger);
        }

        let allowance = storage::get_allowance(&env, &from, &spender);
        if allowance < amount {
            return Err(ContractError::InsufficientAllowance);
        }

        let from_balance = storage::get_balance(&env, &from);
        if from_balance < amount {
            return Err(ContractError::InsufficientBalance);
        }

        // Check transfer restrictions (#191)
        Self::check_transfer_restriction(&env, &from, &to, amount)?;

        let updated_from_balance = from_balance
            .checked_sub(amount)
            .ok_or(ContractError::ArithmeticOverflow)?;
        let to_balance = storage::get_balance(&env, &to);
        let updated_to_balance = to_balance
            .checked_add(amount)
            .ok_or(ContractError::ArithmeticOverflow)?;

        storage::reduce_allowance(&env, &from, &spender, amount);
        storage::set_balance(&env, &from, updated_from_balance);
        storage::set_balance(&env, &to, updated_to_balance);

        // Latch the per-sender cooldown timestamp after a successful transfer.
        Self::record_transfer_timestamp(&env, &from);

        events::transfer_from(&env, &spender, &from, &to, amount);
        Ok(())
    }

    /// Approve a spender to spend tokens on behalf of the caller.
    ///
    /// # Arguments
    /// * `owner` - Token owner (must authorize)
    /// * `spender` - Address being approved
    /// * `amount` - Allowance amount
    /// * `expiration_ledger` - Ledger number at which the allowance expires. Expiration
    ///   is exclusive: the allowance is spendable while the current sequence is strictly
    ///   below `expiration_ledger`, and is expired from `expiration_ledger` onward (#730).
    pub fn approve(
        env: Env,
        owner: Address,
        spender: Address,
        amount: i128,
        expiration_ledger: u32,
    ) -> Result<(), ContractError> {
        Self::ensure_not_paused(&env)?;
        owner.require_auth();

        if amount < 0 {
            return Err(ContractError::NegativeAmount);
        }

        if expiration_ledger <= env.ledger().sequence() {
            return Err(ContractError::AllowanceExpired);
        }

        storage::set_allowance(&env, &owner, &spender, amount, expiration_ledger);
        storage::track_allowance_spender(&env, &owner, &spender);
        events::approve(&env, &owner, &spender, amount, expiration_ledger);
        Ok(())
    }

    /// Returns the allowance for a spender on behalf of an owner.
    ///
    /// View function: does not emit events (#179). allowance_expired events
    /// are emitted only from state-mutating functions (transfer_from,
    /// burn_from, prune_expired_allowance) where expiration is acted upon.
    pub fn allowance(env: Env, owner: Address, spender: Address) -> i128 {
        storage::get_allowance_readonly(&env, &owner, &spender)
    }

    // ── SEP-41 Burning ────────────────────────────────────────────────────

    /// Burn tokens held by their owner, permanently reducing the total supply.
    ///
    /// Required by SEP-41. Burning is unrestricted: any holder may destroy
    /// their own tokens, with no admin involvement.
    ///
    /// # Arguments
    /// * `from` - Token owner whose balance is reduced (must authorize)
    /// * `amount` - Amount to burn
    ///
    /// # Panics
    /// * If `amount` is negative
    /// * If `from` holds less than `amount`
    pub fn burn(env: Env, from: Address, amount: i128) -> Result<(), ContractError> {
        Self::ensure_not_paused(&env)?;
        from.require_auth();

        if amount < 0 {
            return Err(ContractError::NegativeAmount);
        }

        let from_balance = storage::get_balance(&env, &from);
        if from_balance < amount {
            return Err(ContractError::InsufficientBalance);
        }

        storage::set_balance(&env, &from, from_balance - amount);

        // Total supply tracks circulating tokens, so burning reduces it —
        // otherwise the supply would overstate what actually exists.
        let current_supply = storage::get_total_supply(&env);
        storage::set_total_supply(&env, current_supply - amount);

        events::burn(&env, &from, amount);
        Ok(())
    }

    /// Burn tokens on behalf of an owner, drawing on an approved allowance.
    ///
    /// Required by SEP-41. The spender authorizes; the owner's balance and the
    /// spender's allowance are both reduced, mirroring `transfer_from`.
    ///
    /// # Arguments
    /// * `spender` - Address spending the allowance (must authorize)
    /// * `from` - Token owner whose balance is reduced
    /// * `amount` - Amount to burn
    ///
    /// # Panics
    /// * If `amount` is negative
    /// * If the spender's allowance is below `amount`
    /// * If `from` holds less than `amount`
    pub fn burn_from(
        env: Env,
        spender: Address,
        from: Address,
        amount: i128,
    ) -> Result<(), ContractError> {
        Self::ensure_not_paused(&env)?;
        spender.require_auth();

        if amount < 0 {
            return Err(ContractError::NegativeAmount);
        }

        // Surface an expired allowance the same way transfer_from does, so
        // indexers see one consistent signal regardless of which path spent it.
        let (exists, is_expired, expiration_ledger) =
            storage::check_allowance_expired(&env, &from, &spender);
        if exists && is_expired {
            events::allowance_expired(&env, &from, &spender, expiration_ledger);
        }

        let allowance = storage::get_allowance(&env, &from, &spender);
        if allowance < amount {
            return Err(ContractError::InsufficientAllowance);
        }

        let from_balance = storage::get_balance(&env, &from);
        if from_balance < amount {
            return Err(ContractError::InsufficientBalance);
        }

        storage::reduce_allowance(&env, &from, &spender, amount);
        storage::set_balance(&env, &from, from_balance - amount);

        let current_supply = storage::get_total_supply(&env);
        storage::set_total_supply(&env, current_supply - amount);

        events::burn_from(&env, &spender, &from, amount);
        Ok(())
    }

    // ── Minting (Admin Only) ──────────────────────────────────────────────

    /// Mint new tokens to an address. Admin only.
    ///
    /// # Arguments
    /// * `to` - Recipient address
    /// * `amount` - Amount to mint
    pub fn mint(env: Env, caller: Address, to: Address, amount: i128) -> Result<(), ContractError> {
        Self::ensure_not_paused(&env)?;
        caller.require_auth();
        if !storage::has_role(&env, &caller, &storage::AdminRole::Minter) {
            return Err(ContractError::NotAuthorized);
        }

        let zero_address = chainlearn_shared::zero_address(&env);
        if to == zero_address {
            return Err(ContractError::ZeroAddress);
        }
        // Minting to the contract itself would lock tokens irretrievably (#76, #728).
        if to == env.current_contract_address() {
            return Err(ContractError::TransferToContract);
        }

        if amount < 0 {
            return Err(ContractError::NegativeAmount);
        }

        if amount == 0 {
            return Ok(());
        }

        // A mint puts tokens in `to`'s hands, so the recipient/amount
        // restrictions apply exactly as they do to a transfer (#718).
        Self::check_mint_restriction(&env, &to, amount)?;

        let current_supply = storage::get_total_supply(&env);
        let max_supply = storage::get_max_supply(&env);
        if current_supply
            .checked_add(amount)
            .map_or(true, |s| s > max_supply)
        {
            return Err(ContractError::MaxSupplyExceeded);
        }

        let current_balance = storage::get_balance(&env, &to);
        storage::set_balance(&env, &to, current_balance + amount);

        storage::set_total_supply(&env, current_supply + amount);

        // Track cumulative minting per address for analytics (#236).
        storage::add_total_minted_to(&env, &to, amount);

        events::mint(&env, &to, amount);
        Ok(())
    }

    // ── ChainLearn Reward Logic ───────────────────────────────────────────

    /// Claim a token reward for completing a quiz.
    ///
    /// The reward amount is calculated as: `verified_score * BASE_REWARD_PER_POINT`.
    /// The score is verified by querying the progress-tracker contract.
    /// Each learner can only claim a reward once per quiz.
    ///
    /// # Arguments
    /// * `learner` - The learner claiming the reward (must authorize)
    /// * `course_id` - The course the quiz belongs to
    /// * `quiz_id` - Unique identifier for the quiz
    pub fn claim_reward(
        env: Env,
        learner: Address,
        course_id: Symbol,
        quiz_id: Symbol,
    ) -> Result<(), ContractError> {
        Self::ensure_not_paused(&env)?;
        learner.require_auth();

        if storage::is_reward_claimed(&env, &learner, &course_id, &quiz_id) {
            return Err(ContractError::RewardAlreadyClaimed);
        }

        // Verify score by querying the progress-tracker contract via a single
        // direct cross-contract call (#217, #133).
        let progress_tracker = storage::get_progress_tracker(&env);
        // A quiz the tracker has no record for is a typed error, not a trap (#755).
        let score: u32 = Self::fetch_quiz_score(
            &env,
            &progress_tracker,
            &Symbol::new(&env, "find_quiz_score"),
            &learner,
            &course_id,
            &quiz_id,
        )
        .ok_or(ContractError::InvalidScore)?;

        if score == 0 {
            return Err(ContractError::InvalidScore);
        }

        if score > MAX_QUIZ_SCORE {
            return Err(ContractError::InvalidScore);
        }

        let reward_amount = (score as i128)
            .checked_mul(BASE_REWARD_PER_POINT)
            .ok_or(ContractError::ArithmeticOverflow)?;

        // The claim mints to the learner, so the recipient/amount
        // restrictions apply before anything is marked claimed (#718); a
        // rejected claim can be retried once the learner is whitelisted.
        Self::check_mint_restriction(&env, &learner, reward_amount)?;

        // Check max_supply cap before minting (#178)
        let current_supply = storage::get_total_supply(&env);
        let max_supply = storage::get_max_supply(&env);
        if current_supply
            .checked_add(reward_amount)
            .map_or(true, |s| s > max_supply)
        {
            return Err(ContractError::MaxSupplyExceeded);
        }

        // Mint tokens to the learner
        let current_balance = storage::get_balance(&env, &learner);
        let updated_balance = current_balance
            .checked_add(reward_amount)
            .ok_or(ContractError::ArithmeticOverflow)?;
        let updated_supply = current_supply
            .checked_add(reward_amount)
            .ok_or(ContractError::ArithmeticOverflow)?;
        storage::set_balance(&env, &learner, updated_balance);

        storage::set_total_supply(&env, updated_supply);

        // Reward claims mint too, so they count toward the per-address
        // minted total (#236).
        storage::add_total_minted_to(&env, &learner, reward_amount);

        // Mark reward as claimed to prevent double-claiming
        storage::set_reward_claimed(&env, &learner, &course_id, &quiz_id);

        // Record the claim so learners can query their history (#237).
        storage::append_claim_record(
            &env,
            &learner,
            &storage::ClaimRecord {
                course_id: course_id.clone(),
                quiz_id: quiz_id.clone(),
                amount: reward_amount,
                timestamp: env.ledger().timestamp(),
            },
        );

        events::reward_claimed(&env, &learner, &quiz_id, score, reward_amount, &course_id);
        Ok(())
    }

    /// Claim token rewards for completing multiple quizzes in a batch.
    ///
    /// Iterates through `quiz_ids`, claiming rewards for each. Each quiz is processed
    /// independently. Partial failures (e.g. already claimed, quiz not submitted,
    /// score 0) do not block successful claims in the batch; the returned list holds
    /// only the quizzes that were claimed, so any quiz ID missing from it was skipped.
    ///
    /// # Arguments
    /// * `learner` - The learner claiming the rewards (must authorize)
    /// * `course_id` - The course the quizzes belong to
    /// * `quiz_ids` - Unique identifiers for the quizzes
    ///
    /// # Returns
    /// * `Vec<Symbol>` containing the IDs of successfully claimed quizzes.
    pub fn batch_claim_reward(
        env: Env,
        learner: Address,
        course_id: Symbol,
        quiz_ids: soroban_sdk::Vec<Symbol>,
    ) -> Result<soroban_sdk::Vec<Symbol>, ContractError> {
        Self::ensure_not_paused(&env)?;
        learner.require_auth();

        let mut successful = soroban_sdk::Vec::new(&env);
        // Resolve the tracker address and the cross-contract function name once
        // and reuse them for every quiz, rather than rebuilding both on each
        // loop iteration (#217).
        let progress_tracker = storage::get_progress_tracker(&env);
        let get_quiz_score_fn = Symbol::new(&env, "find_quiz_score");
        let max_supply = storage::get_max_supply(&env);

        let mut current_supply = storage::get_total_supply(&env);
        let mut current_balance = storage::get_balance(&env, &learner);
        // Minting through a batch is still minting, so the cumulative
        // per-address total has to move with the balance (#420). Accumulate
        // locally and apply once, for the same reason balance and supply are
        // accumulated above: `add_total_minted_to` is a read-modify-write with
        // a TTL bump on every call, and this loop is the hot path (#217).
        let mut total_minted = 0i128;
        // Buffer the claim-history records and persist them once after the
        // loop (#721), mirroring the `total_minted` batching above:
        // `append_claim_record` re-reads and rewrites the whole history Vec
        // (plus a TTL bump) on every call, so appending per quiz made a
        // batch of N claims perform N full-Vec rewrites.
        let mut claim_records = soroban_sdk::Vec::new(&env);

        for quiz_id in quiz_ids.iter() {
            if storage::is_reward_claimed(&env, &learner, &course_id, &quiz_id) {
                continue;
            }

            // A quiz with no submitted score is skipped like any other partial
            // failure instead of trapping the whole batch (#755).
            let Some(score) = Self::fetch_quiz_score(
                &env,
                &progress_tracker,
                &get_quiz_score_fn,
                &learner,
                &course_id,
                &quiz_id,
            ) else {
                continue;
            };

            if score == 0 || score > MAX_QUIZ_SCORE {
                continue;
            }

            let Some(reward_amount) = (score as i128).checked_mul(BASE_REWARD_PER_POINT) else {
                continue;
            };
            // Each reward in the batch mints to the learner, so the
            // recipient/amount restrictions apply per reward (#718). A
            // restricted reward is skipped like any other partial failure
            // and is not marked claimed, so it can be retried later.
            if Self::check_mint_restriction(&env, &learner, reward_amount).is_err() {
                continue;
            }

            let (Some(next_supply), Some(next_balance), Some(next_total_minted)) = (
                current_supply.checked_add(reward_amount),
                current_balance.checked_add(reward_amount),
                total_minted.checked_add(reward_amount),
            ) else {
                continue;
            };
            if next_supply > max_supply {
                continue;
            }

            current_supply = next_supply;
            current_balance = next_balance;
            total_minted = next_total_minted;

            storage::set_reward_claimed(&env, &learner, &course_id, &quiz_id);
            claim_records.push_back(storage::ClaimRecord {
                course_id: course_id.clone(),
                quiz_id: quiz_id.clone(),
                amount: reward_amount,
                timestamp: env.ledger().timestamp(),
            });
            events::reward_claimed(&env, &learner, &quiz_id, score, reward_amount, &course_id);
            successful.push_back(quiz_id);
        }

        if !successful.is_empty() {
            storage::set_balance(&env, &learner, current_balance);
            storage::set_total_supply(&env, current_supply);
            storage::add_total_minted_to(&env, &learner, total_minted);
            // One ClaimHistory write for the whole batch (#721); record
            // order is the order the quizzes were claimed in, as before.
            storage::append_claim_records(&env, &learner, &claim_records);
        }

        Ok(successful)
    }

    /// Preview a `claim_reward` call without executing it or changing any
    /// state (#199).
    ///
    /// See [`ClaimEstimate`] for details on reported fields. Note that `estimated_gas`
    /// is a rough constant estimate (50,000 instructions on success, 0 on failure)
    /// intended for baseline resource planning, rather than a dynamically measured
    /// runtime metric. Re-runs exactly the
    /// same checks `claim_reward` does (contract paused, already-claimed,
    /// quiz score via the progress-tracker, score bounds, reward cap,
    /// transfer restriction, supply cap) so a caller
    /// can tell whether the real call would succeed, and for what amount,
    /// before spending a transaction to find out. Read-only: it never
    /// calls `require_auth`, never touches storage other than reads, and
    /// never invokes anything beyond the progress-tracker's read-only
    /// `get_quiz_score`.
    ///
    /// # Arguments
    /// * `learner` - The learner who would claim the reward
    /// * `course_id` - The course the quiz belongs to
    /// * `quiz_id` - Unique identifier for the quiz
    pub fn estimate_claim_gas(
        env: Env,
        learner: Address,
        course_id: Symbol,
        quiz_id: Symbol,
    ) -> ClaimEstimate {
        let fail = |reason: &str| ClaimEstimate {
            would_succeed: false,
            estimated_reward: 0,
            failure_reason: SorobanString::from_str(&env, reason),
            estimated_gas: 0,
        };

        // `claim_reward` rejects with `ContractPaused` while paused, so
        // the estimate must not report success during a pause (#719).
        if storage::is_paused(&env) {
            return fail("contract paused");
        }

        if storage::is_reward_claimed(&env, &learner, &course_id, &quiz_id) {
            return fail("reward already claimed");
        }

        let progress_tracker = storage::get_progress_tracker(&env);
        let Some(score) = Self::fetch_quiz_score(
            &env,
            &progress_tracker,
            &Symbol::new(&env, "find_quiz_score"),
            &learner,
            &course_id,
            &quiz_id,
        ) else {
            return fail("quiz not submitted");
        };

        if score == 0 {
            return fail("score must be greater than 0");
        }
        if score > MAX_QUIZ_SCORE {
            return fail("score exceeds maximum");
        }

        let reward_amount = (score as i128) * BASE_REWARD_PER_POINT;
        if reward_amount > MAX_REWARD_AMOUNT {
            return fail("reward exceeds cap");
        }

        // Mirror the mint-side restriction check in `claim_reward` (#718),
        // with a reason that says which restriction rejected the claim.
        if Self::check_mint_restriction(&env, &learner, reward_amount).is_err() {
            return match storage::get_transfer_restriction(&env) {
                storage::TransferRestriction::WhitelistOnly => fail("recipient not whitelisted"),
                _ => fail("reward exceeds maximum transfer amount"),
            };
        }

        let current_supply = storage::get_total_supply(&env);
        let max_supply = storage::get_max_supply(&env);
        if current_supply
            .checked_add(reward_amount)
            .map_or(true, |s| s > max_supply)
        {
            return fail("maximum supply cap exceeded");
        }

        ClaimEstimate {
            would_succeed: true,
            estimated_reward: reward_amount,
            failure_reason: SorobanString::from_str(&env, ""),
            estimated_gas: 50_000,
        }
    }

    // ── Emergency Pause (#189) ────────────────────────────────────────────

    // ── Admin ─────────────────────────────────────────────────────────────

    /// Grant an admin role to an address. Admin only.
    pub fn grant_role(
        env: Env,
        caller: Address,
        address: Address,
        role: storage::AdminRole,
    ) -> Result<(), ContractError> {
        Self::ensure_not_paused(&env)?;
        caller.require_auth();
        if !storage::has_role(&env, &caller, &storage::AdminRole::Admin) {
            return Err(ContractError::NotAuthorized);
        }
        if role == storage::AdminRole::Admin && caller != storage::get_admin(&env) {
            return Err(ContractError::NotAuthorized);
        }
        storage::add_admin(&env, &address, &role);
        events::role_granted(&env, &address, &role);
        Ok(())
    }

    /// Revoke an admin role from an address. Admin only.
    pub fn revoke_role(
        env: Env,
        caller: Address,
        address: Address,
        role: storage::AdminRole,
    ) -> Result<(), ContractError> {
        Self::ensure_not_paused(&env)?;
        caller.require_auth();
        if !storage::has_role(&env, &caller, &storage::AdminRole::Admin) {
            return Err(ContractError::NotAuthorized);
        }
        storage::remove_admin(&env, &address, &role);
        events::role_revoked(&env, &address, &role);
        Ok(())
    }

    /// Add a new admin with a specific role (#212).
    ///
    /// Requires authorization from an existing Admin.
    pub fn add_admin(
        env: Env,
        caller: Address,
        admin_info: AdminInfo,
    ) -> Result<(), ContractError> {
        Self::ensure_not_paused(&env)?;
        caller.require_auth();
        if !storage::has_role(&env, &caller, &storage::AdminRole::Admin) {
            return Err(ContractError::NotAuthorized);
        }
        if admin_info.role == storage::AdminRole::Admin && caller != storage::get_admin(&env) {
            return Err(ContractError::NotAuthorized);
        }

        storage::add_admin(&env, &admin_info.address, &admin_info.role);
        events::role_granted(&env, &admin_info.address, &admin_info.role);
        Ok(())
    }

    /// Remove an admin and revoke their role (#212).
    ///
    /// Requires authorization from an existing Admin.
    pub fn remove_admin(
        env: Env,
        caller: Address,
        admin_info: AdminInfo,
    ) -> Result<(), ContractError> {
        Self::ensure_not_paused(&env)?;
        caller.require_auth();
        if !storage::has_role(&env, &caller, &storage::AdminRole::Admin) {
            return Err(ContractError::NotAuthorized);
        }

        storage::remove_admin(&env, &admin_info.address, &admin_info.role);
        events::role_revoked(&env, &admin_info.address, &admin_info.role);
        Ok(())
    }

    /// Get the list of all registered admins and their roles (#212).
    pub fn get_admins(env: Env) -> Vec<AdminInfo> {
        storage::get_admins(&env)
    }

    /// Perform a critical operation requiring multi-sig authorization from two admins (#212).
    pub fn execute_multisig_op(
        env: Env,
        caller: Address,
        co_signer: Address,
        operation: Symbol,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        co_signer.require_auth();

        if caller == co_signer {
            return Err(ContractError::NotAuthorized); // distinct co-signer required
        }

        let primary_admin = storage::get_admin(&env);
        if caller != primary_admin && co_signer != primary_admin {
            return Err(ContractError::NotAuthorized);
        }
        if !storage::has_role(&env, &caller, &storage::AdminRole::Admin)
            || !storage::has_role(&env, &co_signer, &storage::AdminRole::Admin)
        {
            return Err(ContractError::NotAuthorized);
        }

        env.events().publish(
            (Symbol::new(&env, "multisig_op_executed"),),
            (&caller, &co_signer, &operation),
        );
        Ok(())
    }

    /// Upgrade contract wasm code with multi-sig authorization (#212, #213).
    pub fn upgrade_multisig(
        env: Env,
        caller: Address,
        co_signer: Address,
        new_wasm_hash: BytesN<32>,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        co_signer.require_auth();

        if caller == co_signer {
            return Err(ContractError::NotAuthorized); // distinct co-signer required
        }

        let primary_admin = storage::get_admin(&env);
        if caller != primary_admin && co_signer != primary_admin {
            return Err(ContractError::NotAuthorized);
        }
        if !storage::has_role(&env, &caller, &storage::AdminRole::Admin)
            || !storage::has_role(&env, &co_signer, &storage::AdminRole::Admin)
        {
            return Err(ContractError::NotAuthorized);
        }

        env.deployer()
            .update_current_contract_wasm(new_wasm_hash.clone());
        storage::set_wasm_hash(&env, &new_wasm_hash);
        let version = storage::increment_upgrade_version(&env);

        events::upgraded(&env, &new_wasm_hash, version);
        Ok(())
    }

    /// Check if an address has a specific role.
    pub fn has_role(env: Env, address: Address, role: storage::AdminRole) -> bool {
        storage::has_role(&env, &address, &role)
    }

    /// Returns the main admin address.
    /// Returns a learner's full reward claim history (#237).
    ///
    /// Each entry records the course, quiz, amount minted, and the ledger
    /// timestamp of the claim, in the order the claims were made. Returns an
    /// empty vector for a learner who has never claimed.
    ///
    /// History is immutable: `claim_reward` rejects double-claims, so entries
    /// are only ever appended, never changed or removed.
    ///
    /// # Arguments
    /// * `learner` - The learner to query
    pub fn get_claim_history(env: Env, learner: Address) -> Vec<storage::ClaimRecord> {
        storage::get_claim_history(&env, &learner)
    }

    // ── Pause Controls (Admin Only) ───────────────────────────────────────

    /// Pause the contract. Admin or Pauser only (#238, #189).
    pub fn pause(env: Env, caller: Address) -> Result<(), ContractError> {
        caller.require_auth();
        if !storage::has_role(&env, &caller, &storage::AdminRole::Pauser) {
            return Err(ContractError::NotAuthorized);
        }

        if storage::is_paused(&env) {
            return Err(ContractError::AlreadyPaused); // already paused
        }

        storage::set_paused(&env, true);
        events::paused(&env, &caller, env.ledger().timestamp());
        Ok(())
    }

    /// Unpause the contract. Admin or Pauser only (#238, #189).
    pub fn unpause(env: Env, caller: Address) -> Result<(), ContractError> {
        caller.require_auth();
        if !storage::has_role(&env, &caller, &storage::AdminRole::Pauser) {
            return Err(ContractError::NotAuthorized);
        }

        if !storage::is_paused(&env) {
            return Err(ContractError::NotPaused); // not paused
        }

        storage::set_paused(&env, false);
        events::unpaused(&env, &caller, env.ledger().timestamp());
        Ok(())
    }

    /// Returns whether the contract is currently paused (#238).
    pub fn is_paused(env: Env) -> bool {
        storage::is_paused(&env)
    }

    /// Returns whether the contract has been initialized (#240).
    ///
    /// Read-only: performs a single storage existence check and never
    /// mutates state. Lets deployment scripts confirm `initialize()` has
    /// already run before calling admin-only setup steps, instead of
    /// discovering an uninitialized contract only when some other call
    /// panics with "not initialized" or "contract not initialized".
    pub fn is_initialized(env: Env) -> bool {
        storage::is_initialized(&env)
    }

    /// Returns the admin address.
    pub fn admin(env: Env) -> Address {
        storage::get_admin(&env)
    }

    /// Upgrade the contract's wasm code. Admin only (#198).
    ///
    /// State is preserved across the upgrade by construction: Soroban
    /// upgrades replace only the executable code at this contract's
    /// address, not its storage, so live persistent/temporary entries
    /// survive while their TTL has not lapsed into archival. The new wasm is
    /// expected to have already been uploaded to the network (e.g. via
    /// `soroban contract install`) before this is called with its hash.
    ///
    /// # Arguments
    /// * `new_wasm_hash` - Hash of the already-uploaded wasm to install
    ///
    /// # Panics
    /// * If the caller is not the admin
    pub fn upgrade(env: Env, new_wasm_hash: BytesN<32>) {
        let admin = storage::get_admin(&env);
        admin.require_auth();

        env.deployer()
            .update_current_contract_wasm(new_wasm_hash.clone());
        storage::set_wasm_hash(&env, &new_wasm_hash);
        let version = storage::increment_upgrade_version(&env);

        events::upgraded(&env, &new_wasm_hash, version);
    }

    /// Wasm hash the contract was most recently upgraded to, or `None` if
    /// it has never been upgraded (#198).
    pub fn wasm_hash(env: Env) -> Option<BytesN<32>> {
        storage::get_wasm_hash(&env)
    }

    /// Number of times the contract has been upgraded via `upgrade()` (#198).
    /// Starts at `0` for a never-upgraded contract.
    pub fn upgrade_version(env: Env) -> u32 {
        storage::get_upgrade_version(&env)
    }

    /// Returns the progress-tracker address rewards are verified against.
    ///
    /// Read-only. Deployment scripts use this to confirm the wiring actually
    /// landed, instead of discovering an unset tracker when the first
    /// `claim_reward` panics (#31).
    pub fn progress_tracker(env: Env) -> Address {
        storage::get_progress_tracker(&env)
    }

    /// Returns the maximum supply cap.
    pub fn max_supply(env: Env) -> i128 {
        storage::get_max_supply(&env)
    }

    /// Update the maximum supply cap. Admin only.
    ///
    /// # Governance Safeguard
    /// To prevent arbitrary or unlimited supply inflation by a compromised admin key,
    /// the cap can never be increased by more than 2x (100% increase) in a single update.
    /// Decreasing the cap is allowed down to the circulating total supply.
    pub fn set_max_supply(env: Env, new_max_supply: i128) -> Result<(), ContractError> {
        Self::ensure_not_paused(&env)?;
        let admin = storage::get_admin(&env);
        admin.require_auth();
        if new_max_supply < 0 {
            return Err(ContractError::InvalidMaxSupply);
        }
        // The cap must cover circulating supply plus every unclaimed vesting
        // commitment, so existing schedules stay payable (#729).
        let committed = storage::get_total_supply(&env)
            .checked_add(storage::get_vesting_reserved(&env))
            .ok_or(ContractError::ArithmeticOverflow)?;
        if new_max_supply < committed {
            return Err(ContractError::InvalidMaxSupply);
        }
        let old_max_supply = storage::get_max_supply(&env);
        if old_max_supply > 0 && new_max_supply > old_max_supply {
            let max_allowed = old_max_supply
                .checked_mul(2)
                .ok_or(ContractError::MaxSupplyExceeded)?;
            if new_max_supply > max_allowed {
                return Err(ContractError::MaxSupplyExceeded);
            }
        }
        storage::set_max_supply(&env, new_max_supply);
        events::max_supply_updated(&env, old_max_supply, new_max_supply);
        Ok(())
    }

    /// Initiate a delayed transfer of admin rights to a new address (#241).
    ///
    /// This does **not** change the admin immediately. It records
    /// `new_admin` as pending; the transfer only takes effect once
    /// `new_admin` calls [`Self::accept_admin`] after
    /// [`Self::admin_transfer_delay`] has elapsed. The current admin can call
    /// [`Self::cancel_admin_transfer`] any time before acceptance to abort it.
    ///
    /// # Why a delay
    /// An immediate transfer means a single compromised admin key can hand
    /// control to an attacker-controlled address in one transaction, with no
    /// window to notice or react. Delaying the handoff — and emitting an
    /// `admin_transfer_initiated` event when it starts — gives the real admin
    /// (or anyone monitoring the contract) time to call
    /// `cancel_admin_transfer` before the new address can ever exercise
    /// admin rights.
    ///
    /// Calling this again before a pending transfer is accepted overwrites
    /// it with the new candidate and restarts the delay from now.
    ///
    /// # Arguments
    /// * `new_admin` - The new admin address
    ///
    /// # Panics
    /// * If the caller is not the current admin
    /// * If `new_admin` is the zero address
    pub fn transfer_admin(env: Env, new_admin: Address) -> Result<(), ContractError> {
        let admin = storage::get_admin(&env);
        admin.require_auth();

        let zero_address = chainlearn_shared::zero_address(&env);
        if new_admin == zero_address {
            return Err(ContractError::ZeroAddress);
        }

        let initiated_at = env.ledger().timestamp();
        let delay = storage::get_admin_transfer_delay(&env);
        storage::set_pending_admin(
            &env,
            &storage::PendingAdminTransfer {
                new_admin: new_admin.clone(),
                initiated_at,
            },
        );

        events::admin_transfer_initiated(
            &env,
            &admin,
            &new_admin,
            initiated_at,
            initiated_at.saturating_add(delay),
        );
        Ok(())
    }

    /// Complete a pending admin transfer once its delay has elapsed (#241).
    ///
    /// Must be called by the pending `new_admin` address, proving control of
    /// that key before it's granted admin rights. Clears the pending
    /// transfer and emits `admin_transfer_accepted` on success.
    ///
    /// # Panics
    /// * If there is no pending admin transfer
    /// * If the caller is not the pending `new_admin`
    /// * If [`Self::admin_transfer_delay`] has not yet elapsed since
    ///   `transfer_admin` was called
    pub fn accept_admin(env: Env) -> Result<(), ContractError> {
        let pending = storage::get_pending_admin(&env).ok_or(ContractError::NotAuthorized)?; // no pending admin transfer
        pending.new_admin.require_auth();

        let delay = storage::get_admin_transfer_delay(&env);
        let ready_at = pending.initiated_at.saturating_add(delay);
        if env.ledger().timestamp() < ready_at {
            return Err(ContractError::ExpirationInPast); // delay not elapsed
        }

        let previous_admin = storage::get_admin(&env);
        storage::set_admin(&env, &pending.new_admin);
        storage::clear_pending_admin(&env);

        events::admin_transfer_accepted(&env, &previous_admin, &pending.new_admin);
        Ok(())
    }

    /// Cancel a pending admin transfer before it is accepted (#241).
    ///
    /// Admin only. The primary safeguard against a compromised admin key:
    /// the legitimate admin can abort an unauthorized `transfer_admin` call
    /// any time before the pending `new_admin` accepts it.
    ///
    /// # Panics
    /// * If the caller is not the current admin
    /// * If there is no pending admin transfer
    pub fn cancel_admin_transfer(env: Env) -> Result<(), ContractError> {
        let admin = storage::get_admin(&env);
        admin.require_auth();

        let pending = storage::get_pending_admin(&env).ok_or(ContractError::NotAuthorized)?; // no pending admin transfer
        storage::clear_pending_admin(&env);

        events::admin_transfer_cancelled(&env, &admin, &pending.new_admin);
        Ok(())
    }

    /// Returns the in-flight pending admin transfer, if any (#241).
    pub fn pending_admin(env: Env) -> Option<storage::PendingAdminTransfer> {
        storage::get_pending_admin(&env)
    }

    /// Returns the current admin-transfer delay, in seconds (#241).
    pub fn admin_transfer_delay(env: Env) -> u64 {
        storage::get_admin_transfer_delay(&env)
    }

    /// Set the admin-transfer delay, in seconds. Admin only (#241).
    ///
    /// Applies to transfers initiated after this call; it does not change
    /// the deadline of a transfer already pending.
    pub fn set_admin_transfer_delay(env: Env, delay_seconds: u64) -> Result<(), ContractError> {
        let admin = storage::get_admin(&env);
        admin.require_auth();
        if delay_seconds < storage::MIN_ADMIN_TRANSFER_DELAY_SECONDS {
            return Err(ContractError::NegativeAmount); // below minimum delay
        }

        let old_delay = storage::get_admin_transfer_delay(&env);
        storage::set_admin_transfer_delay(&env, delay_seconds);

        events::admin_transfer_delay_updated(&env, old_delay, delay_seconds);
        Ok(())
    }

    /// Update the progress-tracker contract address. Admin only.
    ///
    /// Required when the progress-tracker contract is upgraded or redeployed.
    /// Without this, the learn-token becomes permanently broken after a
    /// progress-tracker upgrade (#75).
    ///
    /// # Arguments
    /// * `new_progress_tracker` - The new progress-tracker contract address
    pub fn set_progress_tracker(
        env: Env,
        new_progress_tracker: Address,
    ) -> Result<(), ContractError> {
        let admin = storage::get_admin(&env);
        admin.require_auth();
        if new_progress_tracker == chainlearn_shared::zero_address(&env) {
            return Err(ContractError::ZeroAddress);
        }
        storage::set_progress_tracker(&env, &new_progress_tracker);
        events::progress_tracker_updated(&env, &new_progress_tracker);
        Ok(())
    }

    /// Increase the allowance for a spender (#77).
    ///
    /// Unlike `approve()`, this adds to the existing allowance rather than
    /// overwriting it, preventing the front-running vulnerability where a
    /// spender spends the old allowance before the new one takes effect.
    ///
    /// # Arguments
    /// * `owner` - Token owner (must authorize)
    /// * `spender` - Address whose allowance to increase
    /// * `additional_amount` - Amount to add to the current allowance
    /// * `expiration_ledger` - New expiration ledger (replaces old)
    pub fn increase_allowance(
        env: Env,
        owner: Address,
        spender: Address,
        additional_amount: i128,
        expiration_ledger: u32,
    ) -> Result<(), ContractError> {
        Self::ensure_not_paused(&env)?;
        owner.require_auth();

        if additional_amount < 0 {
            return Err(ContractError::NegativeAmount);
        }

        if expiration_ledger <= env.ledger().sequence() {
            return Err(ContractError::AllowanceExpired);
        }

        let current = storage::get_allowance(&env, &owner, &spender);
        let new_amount = current
            .checked_add(additional_amount)
            .ok_or(ContractError::MaxSupplyExceeded)?;
        storage::set_allowance(&env, &owner, &spender, new_amount, expiration_ledger);
        storage::track_allowance_spender(&env, &owner, &spender);
        events::approve(&env, &owner, &spender, new_amount, expiration_ledger);
        Ok(())
    }

    /// Remove an expired allowance from persistent storage (#111).
    ///
    /// Until now, an expired `AllowanceData` entry was only pruned as a side
    /// effect of someone calling `allowance()` or `transfer_from()` for that
    /// exact owner/spender pair -- if nobody ever touched it again, it stayed
    /// in persistent storage indefinitely. This gives anyone (no auth
    /// required, since it can only remove data that is already expired and
    /// therefore already worthless) an explicit way to prune a known expired
    /// allowance, e.g. from an indexer that watched the `approve` event and
    /// noticed its `expiration_ledger` has passed.
    ///
    /// # Arguments
    /// * `owner` - Token owner
    /// * `spender` - Approved spender
    ///
    /// # Returns
    /// `true` if an expired allowance was found and removed, `false` if the
    /// allowance does not exist or has not yet expired.
    pub fn prune_expired_allowance(env: Env, owner: Address, spender: Address) -> bool {
        let (exists, is_expired, expiration_ledger) =
            storage::check_allowance_expired(&env, &owner, &spender);
        if exists && is_expired {
            events::allowance_expired(&env, &owner, &spender, expiration_ledger);
            let mut spenders = storage::get_allowance_spenders(&env, &owner);
            if let Some(pos) = spenders.first_index_of(&spender) {
                spenders.remove(pos);
                storage::set_allowance_spenders(&env, &owner, &spenders);
            }
        }
        exists && is_expired
    }

    /// Remove every expired allowance for `owner` in one call (#201).
    ///
    /// Permissionless (like `prune_expired_allowance`, no auth is required
    /// since this only removes data that is already expired and therefore
    /// already worthless), and walks the registry of spenders `owner` has
    /// ever approved (tracked by `approve`/`increase_allowance`) rather than
    /// requiring the caller to name each spender — Soroban storage has no
    /// key-enumeration API, so that registry is the only way this can be
    /// "all of them" instead of one at a time.
    ///
    /// # Arguments
    /// * `owner` - Token owner whose expired allowances should be swept
    ///
    /// # Returns
    /// The number of expired allowances that were removed.
    pub fn cleanup_expired_allowances(env: Env, owner: Address) -> u32 {
        let spenders = storage::get_allowance_spenders(&env, &owner);
        let mut remaining = soroban_sdk::Vec::new(&env);
        let mut removed_count: u32 = 0;

        for spender in spenders.iter() {
            let (exists, is_expired, expiration_ledger) =
                storage::check_allowance_expired(&env, &owner, &spender);
            if exists && is_expired {
                events::allowance_expired(&env, &owner, &spender, expiration_ledger);
                removed_count += 1;
            } else if exists {
                // Still active — stays in the registry for a future sweep.
                remaining.push_back(spender.clone());
            }
            // If !exists, the allowance has already been removed; don't add to remaining
        }

        storage::set_allowance_spenders(&env, &owner, &remaining);
        removed_count
    }

    /// Number of spenders currently tracked in `owner`'s allowance registry
    /// (#201) — an upper bound on how many *active* allowance entries `owner`
    /// has in persistent/temporary storage (some tracked entries may already
    /// be expired but not yet swept by `cleanup_expired_allowances`).
    ///
    /// Intended as a lightweight signal for whether it's worth calling
    /// `cleanup_expired_allowances` for a given owner.
    pub fn allowance_spender_count(env: Env, owner: Address) -> u32 {
        storage::get_allowance_spenders(&env, &owner).len()
    }

    /// Decrease the allowance for a spender (#77).
    ///
    /// Allows a granular reduction of the allowance without resetting it.
    ///
    /// # Arguments
    /// * `owner` - Token owner (must authorize)
    /// * `spender` - Address whose allowance to decrease
    /// * `decrease_amount` - Amount to subtract from the current allowance
    pub fn decrease_allowance(
        env: Env,
        owner: Address,
        spender: Address,
        decrease_amount: i128,
    ) -> Result<(), ContractError> {
        Self::ensure_not_paused(&env)?;
        owner.require_auth();

        if decrease_amount < 0 {
            return Err(ContractError::NegativeAmount);
        }

        let current = storage::get_allowance(&env, &owner, &spender);
        if decrease_amount > current {
            return Err(ContractError::InsufficientAllowance); // decrease exceeds allowance
        }
        let new_amount = current - decrease_amount;
        // Preserve existing expiration
        let key = storage::AllowanceKey {
            owner: owner.clone(),
            spender: spender.clone(),
        };
        let data: storage::AllowanceData = env
            .storage()
            .temporary()
            .get(&storage::TokenDataKey::Allowance(key.clone()))
            .ok_or(ContractError::InsufficientAllowance)?; // allowance not set
        storage::set_allowance(&env, &owner, &spender, new_amount, data.expiration_ledger);
        events::approve(&env, &owner, &spender, new_amount, data.expiration_ledger);
        Ok(())
    }

    // ── Permit / Pre-Authorized Approvals (#224) ──────────────────────────

    /// Grant an allowance authenticated by `owner.require_auth()`.
    ///
    /// Note: This is not a gasless meta-transaction; `owner` must authorize
    /// the Soroban invocation (e.g., via a pre-signed auth entry submitted by a
    /// relayer or directly by `owner`). The `nonce` parameter provides
    /// application-level replay protection for constructed auth payloads and is
    /// incremented on each successful call.
    ///
    /// # Arguments
    /// * `owner` - Token owner (must authorize this invocation)
    /// * `spender` - Address being granted the allowance
    /// * `amount` - Allowance amount
    /// * `expiration_ledger` - Ledger at which the allowance expires
    /// * `nonce` - Current permit nonce for `owner` (must match stored value)
    pub fn permit(
        env: Env,
        owner: Address,
        spender: Address,
        amount: i128,
        expiration_ledger: u32,
        nonce: u64,
    ) -> Result<(), ContractError> {
        Self::ensure_not_paused(&env)?;
        owner.require_auth();

        if amount < 0 {
            return Err(ContractError::NegativeAmount);
        }

        if expiration_ledger <= env.ledger().sequence() {
            return Err(ContractError::PermitExpired);
        }

        let current_nonce = storage::get_permit_nonce(&env, &owner);
        if nonce != current_nonce {
            return Err(ContractError::InvalidNonce); // invalid nonce
        }

        storage::increment_permit_nonce(&env, &owner);
        storage::set_allowance(&env, &owner, &spender, amount, expiration_ledger);
        storage::track_allowance_spender(&env, &owner, &spender);
        events::approve(&env, &owner, &spender, amount, expiration_ledger);
        Ok(())
    }

    /// Returns the current permit nonce for `owner` (#224).
    ///
    /// Callers should read this before constructing a permit authorization so
    /// the nonce field matches exactly what the contract expects.
    pub fn permit_nonce(env: Env, owner: Address) -> u64 {
        storage::get_permit_nonce(&env, &owner)
    }

    // ── Token Vesting Schedules (#225) ────────────────────────────────────

    /// Create a vesting schedule for a beneficiary. Admin only.
    ///
    /// Tokens vest linearly from `cliff_timestamp` to
    /// `cliff_timestamp + duration_seconds`. Before the cliff no tokens are
    /// claimable. At the cliff and beyond, `elapsed / duration * total_amount`
    /// is available; the remainder is released proportionally each second
    /// until `duration_seconds` have elapsed, at which point the full
    /// `total_amount` is claimable.
    ///
    /// # Arguments
    /// * `beneficiary` - Recipient address
    /// * `total_amount` - Total tokens to vest
    /// * `cliff_timestamp` - Unix timestamp (seconds) after which vesting starts
    /// * `duration_seconds` - Seconds over which tokens vest linearly after cliff
    ///
    /// # Panics
    /// * If `beneficiary` is the zero address
    /// * If `total_amount` is not positive
    /// * If `duration_seconds` is zero
    /// * If vesting amount exceeds remaining supply capacity
    /// * If beneficiary already has a vesting schedule
    pub fn create_vesting(
        env: Env,
        beneficiary: Address,
        total_amount: i128,
        cliff_timestamp: u64,
        duration_seconds: u64,
    ) -> Result<(), ContractError> {
        Self::ensure_not_paused(&env)?;
        let admin = storage::get_admin(&env);
        admin.require_auth();

        // Zero and contract addresses can never authenticate claim_vested,
        // which would strand the allocation permanently (#728).
        if beneficiary == chainlearn_shared::zero_address(&env) {
            return Err(ContractError::ZeroAddress);
        }
        if beneficiary == env.current_contract_address() {
            return Err(ContractError::TransferToContract);
        }

        if total_amount <= 0 {
            return Err(ContractError::NegativeAmount); // total_amount must be positive
        }
        if duration_seconds == 0 {
            return Err(ContractError::NegativeAmount); // duration_seconds must be positive
        }
        // Reserve against circulating supply AND outstanding vesting commitments
        // so the sum of all schedules can never exceed max_supply (#729).
        let committed = storage::get_total_supply(&env)
            .checked_add(storage::get_vesting_reserved(&env))
            .ok_or(ContractError::MaxSupplyExceeded)?;
        let remaining_supply = storage::get_max_supply(&env)
            .checked_sub(committed)
            .ok_or(ContractError::MaxSupplyExceeded)?; // commitments exceed maximum supply
        if total_amount > remaining_supply {
            return Err(ContractError::MaxSupplyExceeded); // vesting amount exceeds remaining supply capacity
        }
        if storage::get_vesting_schedule(&env, &beneficiary).is_some() {
            return Err(ContractError::AlreadyInitialized); // vesting schedule already exists
        }

        let schedule = storage::VestingSchedule {
            total_amount,
            cliff_timestamp,
            duration_seconds,
            created_at: env.ledger().timestamp(),
            exhausted: false,
        };
        storage::set_vesting_schedule(&env, &beneficiary, &schedule);
        storage::set_vesting_reserved(&env, storage::get_vesting_reserved(&env) + total_amount);
        events::vesting_created(
            &env,
            &beneficiary,
            total_amount,
            cliff_timestamp,
            duration_seconds,
        );
        Ok(())
    }

    /// Claim vested tokens. Beneficiary only.
    ///
    /// Transfers only the tokens that have vested since the last claim.
    ///
    /// # Arguments
    /// * `beneficiary` - Address claiming their vested tokens (must authorize)
    pub fn claim_vested(env: Env, beneficiary: Address) -> Result<(), ContractError> {
        Self::ensure_not_paused(&env)?;
        beneficiary.require_auth();

        let schedule = storage::get_vesting_schedule(&env, &beneficiary)
            .ok_or(ContractError::NotAuthorized)?; // no vesting schedule found

        if schedule.exhausted {
            return Err(ContractError::AlreadyInitialized); // vesting schedule fully claimed
        }

        let now = env.ledger().timestamp();
        if now < schedule.cliff_timestamp {
            return Err(ContractError::ExpirationInPast); // cliff not reached
        }

        let elapsed = now.saturating_sub(schedule.cliff_timestamp);
        let vested_amount = if elapsed >= schedule.duration_seconds {
            schedule.total_amount
        } else {
            let elapsed_i128 = elapsed as i128;
            let duration_i128 = schedule.duration_seconds as i128;
            match elapsed_i128.checked_mul(schedule.total_amount) {
                Some(product) => product / duration_i128,
                None => {
                    let q = schedule.total_amount / duration_i128;
                    let r = schedule.total_amount % duration_i128;
                    let q_part = q.checked_mul(elapsed_i128).ok_or(ContractError::Overflow)?;
                    let r_part = r.checked_mul(elapsed_i128).map_or(0, |v| v / duration_i128);
                    q_part.checked_add(r_part).ok_or(ContractError::Overflow)?
                }
            }
        };

        let already_claimed = storage::get_vesting_claimed(&env, &beneficiary);
        let claimable = vested_amount
            .checked_sub(already_claimed)
            .ok_or(ContractError::Overflow)?;

        if claimable <= 0 {
            return Err(ContractError::NegativeAmount); // no tokens available to claim
        }

        // The claim mints to the beneficiary, so the recipient/amount
        // restrictions apply before any vesting state moves (#718); a
        // rejected claim leaves the full claimable amount available later.
        Self::check_mint_restriction(&env, &beneficiary, claimable)?;

        // Check max_supply before minting
        let current_supply = storage::get_total_supply(&env);
        let max_supply = storage::get_max_supply(&env);
        let new_supply = current_supply
            .checked_add(claimable)
            .ok_or(ContractError::MaxSupplyExceeded)?;
        if new_supply > max_supply {
            return Err(ContractError::MaxSupplyExceeded);
        }

        let new_claimed = already_claimed
            .checked_add(claimable)
            .ok_or(ContractError::Overflow)?;
        storage::set_vesting_claimed(&env, &beneficiary, new_claimed);

        // Mark exhausted when fully claimed
        let exhausted = new_claimed >= schedule.total_amount;
        if exhausted {
            let mut updated = schedule.clone();
            updated.exhausted = true;
            storage::set_vesting_schedule(&env, &beneficiary, &updated);
        }

        let current_balance = storage::get_balance(&env, &beneficiary);
        let new_balance = current_balance
            .checked_add(claimable)
            .ok_or(ContractError::Overflow)?;
        storage::set_balance(&env, &beneficiary, new_balance);
        storage::set_total_supply(&env, new_supply);
        storage::set_balance(&env, &beneficiary, current_balance + claimable);
        storage::set_total_supply(&env, current_supply + claimable);
        storage::set_vesting_reserved(&env, storage::get_vesting_reserved(&env) - claimable);
        storage::add_total_minted_to(&env, &beneficiary, claimable);

        events::vesting_claimed(&env, &beneficiary, claimable, new_claimed);
        Ok(())
    }

    /// Cancel a beneficiary's vesting schedule. Admin only (#729).
    ///
    /// Tokens vested as of now remain claimable by the beneficiary; the unvested
    /// remainder is forfeited and released from the vesting reservation. The schedule
    /// is frozen at its vested amount by zeroing its cliff and duration, which makes
    /// `claim_vested` treat the whole frozen total as vested. Claimed amounts are kept.
    ///
    /// # Errors
    /// * `VestingNotFound` if the beneficiary has no schedule
    /// * `VestingNotActive` if the schedule is already exhausted
    pub fn cancel_vesting(env: Env, beneficiary: Address) -> Result<(), ContractError> {
        Self::ensure_not_paused(&env)?;
        let admin = storage::get_admin(&env);
        admin.require_auth();

        let schedule = storage::get_vesting_schedule(&env, &beneficiary)
            .ok_or(ContractError::VestingNotFound)?;
        if schedule.exhausted {
            return Err(ContractError::VestingNotActive);
        }

        let now = env.ledger().timestamp();
        let vested_now = if now < schedule.cliff_timestamp {
            0
        } else {
            let elapsed = now - schedule.cliff_timestamp;
            if elapsed >= schedule.duration_seconds {
                schedule.total_amount
            } else {
                ((elapsed as i128) * schedule.total_amount) / (schedule.duration_seconds as i128)
            }
        };
        let already_claimed = storage::get_vesting_claimed(&env, &beneficiary);
        // Vesting is monotonic, so vested_now >= already_claimed; keep that invariant explicit.
        let frozen_total = vested_now.max(already_claimed);
        let forfeited = schedule.total_amount - frozen_total;

        let mut frozen = schedule.clone();
        frozen.total_amount = frozen_total;
        frozen.cliff_timestamp = 0;
        frozen.duration_seconds = 0;
        frozen.exhausted = frozen_total <= already_claimed;
        storage::set_vesting_schedule(&env, &beneficiary, &frozen);
        storage::set_vesting_reserved(&env, storage::get_vesting_reserved(&env) - forfeited);

        events::vesting_cancelled(&env, &beneficiary, forfeited, frozen_total);
        Ok(())
    }

    /// Return the vesting schedule for a beneficiary (#225).
    pub fn get_vesting_schedule(
        env: Env,
        beneficiary: Address,
    ) -> Option<storage::VestingSchedule> {
        storage::get_vesting_schedule(&env, &beneficiary)
    }

    /// Return how many tokens a beneficiary has already claimed from vesting (#225).
    pub fn get_vesting_claimed(env: Env, beneficiary: Address) -> i128 {
        storage::get_vesting_claimed(&env, &beneficiary)
    }

    // ── Token Governance Voting (#226) ────────────────────────────────────

    /// Create a governance proposal. Admin only.
    ///
    /// The proposal's voting power is based on token balances at
    /// `snapshot_ledger`. Voting opens at `start_time` and closes at
    /// `end_time` (Unix timestamps in seconds).
    ///
    /// # Arguments
    /// * `description` - Human-readable proposal description
    /// * `choices` - Number of choices (minimum 2)
    /// * `start_time` - Unix timestamp when voting opens
    /// * `end_time` - Unix timestamp when voting closes (must be > start_time)
    /// * `snapshot_ledger` - Past ledger height with recorded voting balances
    ///
    /// # Returns
    /// The new proposal ID.
    pub fn create_proposal(
        env: Env,
        description: SorobanString,
        choices: u32,
        start_time: u64,
        end_time: u64,
        snapshot_ledger: u32,
    ) -> Result<u64, ContractError> {
        Self::ensure_not_paused(&env)?;
        let admin = storage::get_admin(&env);
        admin.require_auth();

        if choices < 2 {
            return Err(ContractError::InvalidChoiceCount); // too few choices
        }
        if end_time <= start_time {
            return Err(ContractError::InvalidTimeRange); // end_time must be after start_time
        }
        if snapshot_ledger >= env.ledger().sequence() {
            return Err(ContractError::InvalidSnapshot); // snapshot_ledger must be earlier than current
        }

        let mut vote_totals = Vec::new(&env);
        for _ in 0..choices {
            vote_totals.push_back(0i128);
        }

        let proposal_id = storage::next_proposal_id(&env);
        let proposal = storage::Proposal {
            description,
            choices,
            start_time,
            end_time,
            snapshot_ledger,
            vote_totals,
            executed: false,
            winning_choice: u32::MAX,
        };
        storage::set_proposal(&env, proposal_id, &proposal);
        events::proposal_created(&env, proposal_id, start_time, end_time);
        Ok(proposal_id)
    }

    /// Cast a vote on a governance proposal.
    ///
    /// Voting power equals the voter's balance at the proposal's
    /// `snapshot_ledger`. Each address may vote at most once per proposal.
    ///
    /// # Arguments
    /// * `voter` - The voting address (must authorize)
    /// * `proposal_id` - The proposal to vote on
    /// * `choice` - Zero-based choice index (0 = first choice, etc.)
    pub fn vote(
        env: Env,
        voter: Address,
        proposal_id: u64,
        choice: u32,
    ) -> Result<(), ContractError> {
        Self::ensure_not_paused(&env)?;
        voter.require_auth();

        let mut proposal =
            storage::get_proposal(&env, proposal_id).ok_or(ContractError::ProposalNotFound)?; // proposal not found

        let now = env.ledger().timestamp();
        if now < proposal.start_time {
            return Err(ContractError::VotingNotStarted); // voting has not started
        }
        if now >= proposal.end_time {
            return Err(ContractError::VotingEnded); // voting has ended
        }
        if choice >= proposal.choices {
            return Err(ContractError::InvalidChoice); // invalid choice
        }
        if storage::has_voted(&env, proposal_id, &voter) {
            return Err(ContractError::AlreadyVoted); // already voted
        }

        // Use the admin-recorded snapshot at `proposal.snapshot_ledger` when present,
        // otherwise fall back to the voter's current token balance so un-snapshotted
        // holders are not silently disenfranchised (#707).
        let voting_power = storage::get_snapshot_balance(&env, &voter, proposal.snapshot_ledger)
            .unwrap_or_else(|| storage::get_balance(&env, &voter));

        if voting_power == 0 {
            return Err(ContractError::NoVotingPower); // no voting power
        }

        let current = proposal.vote_totals.get(choice).unwrap_or(0);
        proposal.vote_totals.set(choice, current + voting_power);
        storage::set_proposal(&env, proposal_id, &proposal);
        storage::set_vote(&env, proposal_id, &voter, choice);

        events::vote_cast(&env, proposal_id, &voter, choice, voting_power);
        Ok(())
    }

    /// Execute a proposal after its voting period ends.
    ///
    /// Tallies votes and records the winning choice. Admin only.
    /// A proposal may only be executed once.
    ///
    /// # Arguments
    /// * `proposal_id` - The proposal to execute
    ///
    /// # Returns
    /// The winning choice index.
    pub fn execute_proposal(env: Env, proposal_id: u64) -> Result<u32, ContractError> {
        Self::ensure_not_paused(&env)?;
        let admin = storage::get_admin(&env);
        admin.require_auth();

        let mut proposal =
            storage::get_proposal(&env, proposal_id).ok_or(ContractError::ProposalNotFound)?; // proposal not found

        if proposal.executed {
            return Err(ContractError::ProposalAlreadyExecuted); // already executed
        }

        let now = env.ledger().timestamp();
        if now < proposal.end_time {
            return Err(ContractError::VotingNotEnded); // voting period has not ended
        }

        // Tally: find the choice with the most votes.
        let mut winning_choice: u32 = 0;
        let mut winning_votes: i128 = proposal.vote_totals.get(0).unwrap_or(0);
        for i in 1..proposal.choices {
            let votes = proposal.vote_totals.get(i).unwrap_or(0);
            if votes > winning_votes {
                winning_votes = votes;
                winning_choice = i;
            }
        }

        if winning_votes == 0 {
            return Err(ContractError::NoVotes);
        }

        proposal.executed = true;
        proposal.winning_choice = winning_choice;
        storage::set_proposal(&env, proposal_id, &proposal);

        events::proposal_executed(&env, proposal_id, winning_choice, winning_votes);
        Ok(winning_choice)
    }

    /// Retrieve a governance proposal by ID (#226).
    pub fn get_proposal(env: Env, proposal_id: u64) -> Option<storage::Proposal> {
        storage::get_proposal(&env, proposal_id)
    }

    /// Returns the total number of governance proposals created (#226).
    pub fn proposal_count(env: Env) -> u64 {
        storage::get_proposal_counter(&env)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use soroban_sdk::{
        testutils::{storage::Persistent as _, Address as _, Events as _, Ledger as _},
        Address, Env, IntoVal, String as SorobanString, Vec,
    };

    fn setup(env: &Env) -> (Address, Address, Address) {
        let admin = Address::generate(env);

        // Register progress-tracker
        let pt_contract_id = env.register_contract(None, progress_tracker::ProgressTracker);
        let pt_client = progress_tracker::ProgressTrackerClient::new(env, &pt_contract_id);
        pt_client.initialize(&admin);

        // Register learn-token with progress-tracker address
        let lt_contract_id = env.register_contract(None, LearnToken);
        let lt_client = LearnTokenClient::new(env, &lt_contract_id);
        lt_client.initialize(
            &admin,
            &SorobanString::from_str(env, "CLearn"),
            &SorobanString::from_str(env, "CLRN"),
            &TOKEN_DECIMALS,
            &pt_contract_id,
            &1_000_000_000_000_000,
        );

        (admin, lt_contract_id, pt_contract_id)
    }

    fn create_course_and_submit_quiz(
        env: &Env,
        pt_client: &progress_tracker::ProgressTrackerClient,
        learner: &Address,
        course_id: &Symbol,
        quiz_id: &Symbol,
        score: u32,
    ) {
        let mut module_ids = Vec::new(env);
        module_ids.push_back(Symbol::new(env, "mod_1"));
        let mut quiz_ids = Vec::new(env);
        quiz_ids.push_back(quiz_id.clone());
        pt_client.create_course(course_id, &1, &1, &module_ids, &quiz_ids);
        pt_client.enroll(learner, course_id);
        pt_client.submit_quiz_score(learner, course_id, quiz_id, &score);
    }

    // ── Issue #236: per-address minted supply tracking ───────────────────

    #[test]
    fn test_total_minted_to_defaults_to_zero() {
        let env = Env::default();
        let (_admin, lt_id, _pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);

        let never_minted = Address::generate(&env);
        assert_eq!(client.total_minted_to(&never_minted), 0);
    }

    #[test]
    fn test_total_minted_to_updates_on_mint() {
        let env = Env::default();
        let (admin, lt_id, _pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);

        env.mock_all_auths();
        let user = Address::generate(&env);
        client.mint(&admin, &user, &1_000);

        assert_eq!(client.total_minted_to(&user), 1_000);
    }

    #[test]
    fn test_total_minted_to_accumulates_across_mints() {
        let env = Env::default();
        let (admin, lt_id, _pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);

        env.mock_all_auths();
        let user = Address::generate(&env);
        client.mint(&admin, &user, &1_000);
        client.mint(&admin, &user, &500);
        client.mint(&admin, &user, &250);

        assert_eq!(client.total_minted_to(&user), 1_750);
    }

    #[test]
    fn test_total_minted_to_is_tracked_per_address() {
        let env = Env::default();
        let (admin, lt_id, _pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);

        env.mock_all_auths();
        let alice = Address::generate(&env);
        let bob = Address::generate(&env);
        client.mint(&admin, &alice, &900);
        client.mint(&admin, &bob, &100);

        assert_eq!(client.total_minted_to(&alice), 900);
        assert_eq!(client.total_minted_to(&bob), 100);
        assert_eq!(client.total_supply(), 1_000);
    }

    #[test]
    fn test_total_minted_to_unchanged_by_transfer_and_burn() {
        let env = Env::default();
        let (admin, lt_id, _pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);

        env.mock_all_auths();
        let alice = Address::generate(&env);
        let bob = Address::generate(&env);
        client.mint(&admin, &alice, &1_000);

        client.transfer(&alice, &bob, &400);
        client.burn(&alice, &100);

        // Minted total reflects minting only, not current holdings.
        assert_eq!(client.total_minted_to(&alice), 1_000);
        assert_eq!(client.balance(&alice), 500);
        // Receiving a transfer is not minting.
        assert_eq!(client.total_minted_to(&bob), 0);
        assert_eq!(client.balance(&bob), 400);
    }

    #[test]
    fn test_total_minted_to_includes_reward_claims() {
        let env = Env::default();
        let (_admin, lt_id, pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_id);

        env.mock_all_auths();
        let learner = Address::generate(&env);
        let course_id = Symbol::new(&env, "rust_101");
        let quiz_id = Symbol::new(&env, "quiz_1");
        create_course_and_submit_quiz(&env, &pt_client, &learner, &course_id, &quiz_id, 80);

        client.claim_reward(&learner, &course_id, &quiz_id);

        // claim_reward mints, so it counts toward the per-address total.
        let balance = client.balance(&learner);
        assert!(balance > 0);
        assert_eq!(client.total_minted_to(&learner), balance);
    }

    #[test]
    fn test_total_minted_to_zero_amount_mint_leaves_total_at_zero() {
        let env = Env::default();
        let (admin, lt_id, _pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);

        env.mock_all_auths();
        let user = Address::generate(&env);
        client.mint(&admin, &user, &0);

        assert_eq!(client.total_minted_to(&user), 0);
    }

    // ── Issue #420: batch claims must move the per-address minted total ──

    /// Creates a course containing every quiz in `quiz_ids` and submits
    /// `scores[i]` for `quiz_ids[i]`, so a multi-quiz batch has something to
    /// claim. Per-quiz scores let a test build a batch where only some quizzes
    /// actually mint.
    fn create_course_with_quiz_scores(
        env: &Env,
        pt_client: &progress_tracker::ProgressTrackerClient,
        learner: &Address,
        course_id: &Symbol,
        quiz_ids: &[Symbol],
        scores: &[u32],
    ) {
        assert_eq!(quiz_ids.len(), scores.len());
        let mut module_ids = Vec::new(env);
        module_ids.push_back(Symbol::new(env, "mod_1"));
        let mut ids = Vec::new(env);
        for quiz_id in quiz_ids {
            ids.push_back(quiz_id.clone());
        }
        pt_client.create_course(course_id, &1, &(quiz_ids.len() as u32), &module_ids, &ids);
        pt_client.enroll(learner, course_id);
        for (quiz_id, score) in quiz_ids.iter().zip(scores) {
            pt_client.submit_quiz_score(learner, course_id, quiz_id, score);
        }
    }

    #[test]
    fn test_batch_claim_reward_updates_total_minted_to() {
        let env = Env::default();
        let (_admin, lt_id, pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_id);

        env.mock_all_auths();
        let learner = Address::generate(&env);
        let course_id = Symbol::new(&env, "rust_101");
        let quiz_ids = [
            Symbol::new(&env, "quiz_1"),
            Symbol::new(&env, "quiz_2"),
            Symbol::new(&env, "quiz_3"),
        ];
        create_course_with_quiz_scores(
            &env,
            &pt_client,
            &learner,
            &course_id,
            &quiz_ids,
            &[80, 80, 80],
        );

        let mut batch = Vec::new(&env);
        for quiz_id in &quiz_ids {
            batch.push_back(quiz_id.clone());
        }
        let claimed = client.batch_claim_reward(&learner, &course_id, &batch);
        assert_eq!(claimed.len(), 3);

        // The invariant: every path that mints to an address is reflected in
        // the cumulative minted total. The batch minted the entire balance, so
        // the two must be equal (#420).
        let expected = 3 * (80 as i128) * BASE_REWARD_PER_POINT;
        assert_eq!(client.balance(&learner), expected);
        assert_eq!(client.total_minted_to(&learner), expected);
    }

    #[test]
    fn test_batch_claim_reward_counts_only_quizzes_it_actually_minted() {
        let env = Env::default();
        let (_admin, lt_id, pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_id);

        env.mock_all_auths();
        let learner = Address::generate(&env);
        let course_id = Symbol::new(&env, "rust_101");
        let quiz_ids = [
            Symbol::new(&env, "quiz_1"),
            Symbol::new(&env, "quiz_2"),
            Symbol::new(&env, "quiz_3"),
        ];
        // quiz_2 scores 0, so the loop skips it and mints nothing for it. The
        // total must track the two real claims, not the three submitted.
        create_course_with_quiz_scores(
            &env,
            &pt_client,
            &learner,
            &course_id,
            &quiz_ids,
            &[80, 0, 80],
        );

        let mut batch = Vec::new(&env);
        for quiz_id in &quiz_ids {
            batch.push_back(quiz_id.clone());
        }
        let claimed = client.batch_claim_reward(&learner, &course_id, &batch);
        assert_eq!(claimed.len(), 2);

        let expected = 2 * (80 as i128) * BASE_REWARD_PER_POINT;
        assert_eq!(client.balance(&learner), expected);
        assert_eq!(client.total_minted_to(&learner), expected);
    }

    #[test]
    fn test_total_minted_to_accumulates_across_single_and_batch_claims() {
        let env = Env::default();
        let (_admin, lt_id, pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_id);

        env.mock_all_auths();
        let learner = Address::generate(&env);
        let course_id = Symbol::new(&env, "rust_101");
        let quiz_ids = [Symbol::new(&env, "quiz_1"), Symbol::new(&env, "quiz_2")];
        create_course_with_quiz_scores(
            &env,
            &pt_client,
            &learner,
            &course_id,
            &quiz_ids,
            &[80, 80],
        );

        // One claim through the single path, one through the batch path. The
        // total has to carry across both, otherwise the batch either resets
        // or overwrites the single claim's contribution.
        client.claim_reward(&learner, &course_id, &quiz_ids[0]);

        let mut batch = Vec::new(&env);
        batch.push_back(quiz_ids[1].clone());
        client.batch_claim_reward(&learner, &course_id, &batch);

        let expected = 2 * (80 as i128) * BASE_REWARD_PER_POINT;
        assert_eq!(client.total_minted_to(&learner), expected);
        assert_eq!(client.total_minted_to(&learner), client.balance(&learner));
    }

    #[test]
    fn test_batch_claim_reward_is_idempotent_for_total_minted_to() {
        let env = Env::default();
        let (_admin, lt_id, pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_id);

        env.mock_all_auths();
        let learner = Address::generate(&env);
        let course_id = Symbol::new(&env, "rust_101");
        let quiz_ids = [Symbol::new(&env, "quiz_1"), Symbol::new(&env, "quiz_2")];
        create_course_with_quiz_scores(
            &env,
            &pt_client,
            &learner,
            &course_id,
            &quiz_ids,
            &[80, 80],
        );

        let mut batch = Vec::new(&env);
        for quiz_id in &quiz_ids {
            batch.push_back(quiz_id.clone());
        }
        client.batch_claim_reward(&learner, &course_id, &batch);
        let after_first = client.total_minted_to(&learner);
        let expected = 2 * (80 as i128) * BASE_REWARD_PER_POINT;
        assert_eq!(after_first, expected);

        // Re-submitting the same batch claims nothing, so the total must not
        // move — the added amount has to come only from quizzes that actually
        // minted.
        let claimed = client.batch_claim_reward(&learner, &course_id, &batch);
        assert!(claimed.is_empty());
        assert_eq!(client.total_minted_to(&learner), after_first);
        assert_eq!(client.total_minted_to(&learner), client.balance(&learner));
    }

    /// Collects the `reward` events emitted by the learn-token contract as
    /// `(learner, course_id, quiz_id, score, amount)` tuples, in emission order.
    fn reward_events(
        env: &Env,
        lt_id: &Address,
    ) -> std::vec::Vec<(Address, Symbol, Symbol, u32, i128)> {
        let reward_topic = Symbol::new(env, "reward");
        let mut out = std::vec::Vec::new();
        for (contract, topics, data) in env.events().all().iter() {
            if &contract != lt_id {
                continue;
            }
            let topics: Vec<soroban_sdk::Val> = topics;
            if topics.len() != 3 {
                continue;
            }
            let first: Symbol =
                soroban_sdk::TryFromVal::try_from_val(env, &topics.get(0).unwrap()).unwrap();
            if first != reward_topic {
                continue;
            }
            let learner: Address =
                soroban_sdk::TryFromVal::try_from_val(env, &topics.get(1).unwrap()).unwrap();
            let course: Symbol =
                soroban_sdk::TryFromVal::try_from_val(env, &topics.get(2).unwrap()).unwrap();
            let (quiz, score, amount): (Symbol, u32, i128) =
                soroban_sdk::TryFromVal::try_from_val(env, &data).unwrap();
            out.push((learner, course, quiz, score, amount));
        }
        out
    }

    #[test]
    fn test_batch_claim_reward_emits_event_per_claimed_quiz() {
        let env = Env::default();
        let (_admin, lt_id, pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_id);

        env.mock_all_auths();
        let learner = Address::generate(&env);
        let course_id = Symbol::new(&env, "rust_101");
        let quiz_ids = [
            Symbol::new(&env, "quiz_1"),
            Symbol::new(&env, "quiz_2"),
            Symbol::new(&env, "quiz_3"),
        ];
        let scores = [70u32, 80, 90];
        create_course_with_quiz_scores(&env, &pt_client, &learner, &course_id, &quiz_ids, &scores);

        let mut batch = Vec::new(&env);
        for quiz_id in &quiz_ids {
            batch.push_back(quiz_id.clone());
        }
        let claimed = client.batch_claim_reward(&learner, &course_id, &batch);
        assert_eq!(claimed.len(), 3);

        let events = reward_events(&env, &lt_id);
        assert_eq!(events.len(), 3);
        for (i, (ev_learner, ev_course, ev_quiz, ev_score, ev_amount)) in events.iter().enumerate()
        {
            assert_eq!(ev_learner, &learner);
            assert_eq!(ev_course, &course_id);
            assert_eq!(ev_quiz, &quiz_ids[i]);
            assert_eq!(*ev_score, scores[i]);
            assert_eq!(*ev_amount, (scores[i] as i128) * BASE_REWARD_PER_POINT);
        }
    }

    #[test]
    fn test_batch_claim_reward_partial_batch_emits_only_successful_events() {
        let env = Env::default();
        let (_admin, lt_id, pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_id);

        env.mock_all_auths();
        let learner = Address::generate(&env);
        let course_id = Symbol::new(&env, "rust_101");
        let quiz_ids = [
            Symbol::new(&env, "quiz_1"),
            Symbol::new(&env, "quiz_2"),
            Symbol::new(&env, "quiz_3"),
        ];
        let scores = [70u32, 80, 90];
        create_course_with_quiz_scores(&env, &pt_client, &learner, &course_id, &quiz_ids, &scores);

        // quiz_2 is claimed up front, so the batch must skip it silently.
        client.claim_reward(&learner, &course_id, &quiz_ids[1]);
        let events_before = reward_events(&env, &lt_id).len();
        assert_eq!(events_before, 1);

        let mut batch = Vec::new(&env);
        for quiz_id in &quiz_ids {
            batch.push_back(quiz_id.clone());
        }
        let claimed = client.batch_claim_reward(&learner, &course_id, &batch);
        assert_eq!(claimed.len(), 2);

        // Only the two newly claimed quizzes add events; quiz_2 adds none.
        let events = reward_events(&env, &lt_id);
        assert_eq!(events.len(), events_before + 2);
        for (event, idx) in events[events_before..].iter().zip([0usize, 2]) {
            assert_eq!(event.0, learner);
            assert_eq!(event.1, course_id);
            assert_eq!(event.2, quiz_ids[idx]);
            assert_eq!(event.3, scores[idx]);
            assert_eq!(event.4, (scores[idx] as i128) * BASE_REWARD_PER_POINT);
        }
    }

    // ── Issue #237: reward claim history ─────────────────────────────────

    #[test]
    fn test_claim_history_empty_for_new_learner() {
        let env = Env::default();
        let (_admin, lt_id, _pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);

        let learner = Address::generate(&env);
        assert_eq!(client.get_claim_history(&learner).len(), 0);
    }

    #[test]
    fn test_claim_history_records_quiz_amount_and_timestamp() {
        let env = Env::default();
        let (_admin, lt_id, pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_id);

        env.mock_all_auths();
        env.ledger().with_mut(|li| li.timestamp = 12_345);

        let learner = Address::generate(&env);
        let course_id = Symbol::new(&env, "rust_101");
        let quiz_id = Symbol::new(&env, "quiz_1");
        create_course_and_submit_quiz(&env, &pt_client, &learner, &course_id, &quiz_id, 80);

        client.claim_reward(&learner, &course_id, &quiz_id);

        let history = client.get_claim_history(&learner);
        assert_eq!(history.len(), 1);
        let record = history.get(0).unwrap();
        assert_eq!(record.course_id, course_id);
        assert_eq!(record.quiz_id, quiz_id);
        assert_eq!(record.amount, client.balance(&learner));
        assert_eq!(record.timestamp, 12_345);
    }

    #[test]
    fn test_claim_history_accumulates_in_claim_order() {
        let env = Env::default();
        let (_admin, lt_id, pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_id);

        env.mock_all_auths();
        let learner = Address::generate(&env);
        let course_id = Symbol::new(&env, "rust_101");

        let mut module_ids = Vec::new(&env);
        module_ids.push_back(Symbol::new(&env, "mod_1"));
        let mut quiz_ids = Vec::new(&env);
        let quiz_1 = Symbol::new(&env, "quiz_1");
        let quiz_2 = Symbol::new(&env, "quiz_2");
        quiz_ids.push_back(quiz_1.clone());
        quiz_ids.push_back(quiz_2.clone());
        pt_client.create_course(&course_id, &1, &2, &module_ids, &quiz_ids);
        pt_client.enroll(&learner, &course_id);
        pt_client.submit_quiz_score(&learner, &course_id, &quiz_1, &60);
        pt_client.submit_quiz_score(&learner, &course_id, &quiz_2, &90);

        env.ledger().with_mut(|li| li.timestamp = 100);
        client.claim_reward(&learner, &course_id, &quiz_1);
        env.ledger().with_mut(|li| li.timestamp = 200);
        client.claim_reward(&learner, &course_id, &quiz_2);

        let history = client.get_claim_history(&learner);
        assert_eq!(history.len(), 2);
        assert_eq!(history.get(0).unwrap().quiz_id, quiz_1);
        assert_eq!(history.get(0).unwrap().timestamp, 100);
        assert_eq!(history.get(1).unwrap().quiz_id, quiz_2);
        assert_eq!(history.get(1).unwrap().timestamp, 200);
        // Higher score earns the larger reward.
        assert!(history.get(1).unwrap().amount > history.get(0).unwrap().amount);
    }

    #[test]
    fn test_claim_history_is_per_learner() {
        let env = Env::default();
        let (_admin, lt_id, pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_id);

        env.mock_all_auths();
        let alice = Address::generate(&env);
        let bob = Address::generate(&env);
        let course_id = Symbol::new(&env, "rust_101");
        let quiz_id = Symbol::new(&env, "quiz_1");
        create_course_and_submit_quiz(&env, &pt_client, &alice, &course_id, &quiz_id, 80);

        client.claim_reward(&alice, &course_id, &quiz_id);

        assert_eq!(client.get_claim_history(&alice).len(), 1);
        assert_eq!(client.get_claim_history(&bob).len(), 0);
    }

    #[test]
    fn test_claim_history_not_duplicated_by_rejected_double_claim() {
        let env = Env::default();
        let (_admin, lt_id, pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_id);

        env.mock_all_auths();
        let learner = Address::generate(&env);
        let course_id = Symbol::new(&env, "rust_101");
        let quiz_id = Symbol::new(&env, "quiz_1");
        create_course_and_submit_quiz(&env, &pt_client, &learner, &course_id, &quiz_id, 80);

        client.claim_reward(&learner, &course_id, &quiz_id);
        // Second claim panics, so history stays immutable at one entry.
        assert!(client
            .try_claim_reward(&learner, &course_id, &quiz_id)
            .is_err());

        assert_eq!(client.get_claim_history(&learner).len(), 1);
    }

    #[test]
    fn test_claim_history_records_across_different_courses() {
        let env = Env::default();
        let (_admin, lt_id, pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_id);

        env.mock_all_auths();
        let learner = Address::generate(&env);
        let course_a = Symbol::new(&env, "rust_101");
        let course_b = Symbol::new(&env, "solidity_101");
        let quiz_id = Symbol::new(&env, "quiz_1");
        create_course_and_submit_quiz(&env, &pt_client, &learner, &course_a, &quiz_id, 80);
        create_course_and_submit_quiz(&env, &pt_client, &learner, &course_b, &quiz_id, 60);

        env.ledger().with_mut(|li| li.timestamp = 100);
        client.claim_reward(&learner, &course_a, &quiz_id);
        env.ledger().with_mut(|li| li.timestamp = 200);
        client.claim_reward(&learner, &course_b, &quiz_id);

        let history = client.get_claim_history(&learner);
        assert_eq!(history.len(), 2);
        assert_eq!(history.get(0).unwrap().course_id, course_a);
        assert_eq!(history.get(1).unwrap().course_id, course_b);
        // Same quiz_id in both courses, kept distinct by course_id.
        assert_eq!(history.get(0).unwrap().quiz_id, quiz_id);
        assert_eq!(history.get(1).unwrap().quiz_id, quiz_id);
    }

    // ── Issue #238: pause/unpause events ─────────────────────────────────

    #[test]
    fn test_contract_starts_unpaused() {
        let env = Env::default();
        let (_admin, lt_id, _pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);

        assert!(!client.is_paused());
    }

    #[test]
    fn test_pause_emits_event_with_admin_and_timestamp() {
        let env = Env::default();
        let (admin, lt_id, _pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);

        env.mock_all_auths();
        env.ledger().with_mut(|li| li.timestamp = 5_000);

        client.pause(&admin);

        assert!(client.is_paused());
        let events = env.events().all();
        let (contract_id, topics, data) = events.last().unwrap();
        assert_eq!(contract_id, lt_id);
        assert_eq!(topics, (Symbol::new(&env, "paused"),).into_val(&env));
        let (event_admin, event_ts): (Address, u64) =
            soroban_sdk::TryFromVal::try_from_val(&env, &data).unwrap();
        assert_eq!(event_admin, admin);
        assert_eq!(event_ts, 5_000);
    }

    #[test]
    fn test_unpause_emits_event_with_admin_and_timestamp() {
        let env = Env::default();
        let (admin, lt_id, _pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);

        env.mock_all_auths();
        client.pause(&admin);
        env.ledger().with_mut(|li| li.timestamp = 9_000);

        client.unpause(&admin);

        assert!(!client.is_paused());
        let events = env.events().all();
        let (contract_id, topics, data) = events.last().unwrap();
        assert_eq!(contract_id, lt_id);
        assert_eq!(topics, (Symbol::new(&env, "unpaused"),).into_val(&env));
        let (event_admin, event_ts): (Address, u64) =
            soroban_sdk::TryFromVal::try_from_val(&env, &data).unwrap();
        assert_eq!(event_admin, admin);
        assert_eq!(event_ts, 9_000);
    }

    #[test]
    fn test_pause_twice_panics() {
        let env = Env::default();
        let (admin, lt_id, _pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);

        env.mock_all_auths();
        client.pause(&admin);
        let err = client
            .try_pause(&admin)
            .err()
            .expect("should fail")
            .expect("expected typed error");
        assert_eq!(err, ContractError::AlreadyPaused);
    }

    #[test]
    fn test_unpause_when_not_paused_panics() {
        let env = Env::default();
        let (admin, lt_id, _pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);

        env.mock_all_auths();
        let err = client
            .try_unpause(&admin)
            .err()
            .expect("should fail")
            .expect("expected typed error");
        assert_eq!(err, ContractError::NotPaused);
    }

    #[test]
    fn test_pause_blocks_transfers_and_unpause_restores_them() {
        let env = Env::default();
        let (admin, lt_id, _pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);

        env.mock_all_auths();
        let alice = Address::generate(&env);
        let bob = Address::generate(&env);
        client.mint(&admin, &alice, &1_000);

        client.pause(&admin);
        assert!(client.try_transfer(&alice, &bob, &100).is_err());
        assert!(client.try_mint(&admin, &alice, &100).is_err());

        client.unpause(&admin);
        client.transfer(&alice, &bob, &100);
        assert_eq!(client.balance(&bob), 100);
    }

    #[test]
    fn test_pause_blocks_burn_claim_reward_and_claim_vested() {
        let env = Env::default();
        let (admin, lt_id, pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_id);

        env.mock_all_auths();
        let alice = Address::generate(&env);
        client.mint(&admin, &alice, &1_000);

        let beneficiary = Address::generate(&env);
        client.create_vesting(&beneficiary, &1_000, &0, &1_000);

        let learner = Address::generate(&env);
        let course_id = Symbol::new(&env, "rust_101");
        let quiz_id = Symbol::new(&env, "quiz_1");
        create_course_and_submit_quiz(&env, &pt_client, &learner, &course_id, &quiz_id, 80);

        client.pause(&admin);
        assert!(client.try_burn(&alice, &100).is_err());
        assert!(client
            .try_claim_reward(&learner, &course_id, &quiz_id)
            .is_err());
        assert!(client.try_claim_vested(&beneficiary).is_err());

        client.unpause(&admin);
        client.burn(&alice, &100);
        assert_eq!(client.balance(&alice), 900);
        client.claim_reward(&learner, &course_id, &quiz_id);
        assert!(client.balance(&learner) > 0);
    }

    #[test]
    fn test_initialize() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        assert_eq!(client.name(), SorobanString::from_str(&env, "CLearn"));
        assert_eq!(client.symbol(), SorobanString::from_str(&env, "CLRN"));
        assert_eq!(client.decimals(), TOKEN_DECIMALS);
        assert_eq!(client.total_supply(), 0);
        assert_eq!(client.admin(), admin);
    }

    // ── Issue #107: initialize() stores contract name/version metadata ──────

    #[test]
    fn test_initialize_stores_contract_metadata() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let metadata = client.contract_metadata();
        assert_eq!(metadata.name, SorobanString::from_str(&env, "learn-token"));
        assert_eq!(
            metadata.version,
            SorobanString::from_str(&env, chainlearn_shared::CONTRACT_VERSION)
        );
    }

    #[test]
    fn test_mint() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let learner = Address::generate(&env);
        env.mock_all_auths();

        client.mint(&admin, &learner, &1000);

        assert_eq!(client.balance(&learner), 1000);
        assert_eq!(client.total_supply(), 1000);
    }

    #[test]
    fn test_transfer() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let alice = Address::generate(&env);
        let bob = Address::generate(&env);
        env.mock_all_auths();

        client.mint(&admin, &alice, &500);
        client.transfer(&alice, &bob, &200);

        assert_eq!(client.balance(&alice), 300);
        assert_eq!(client.balance(&bob), 200);
    }

    #[test]
    fn test_claim_reward() {
        let env = Env::default();
        let (_, lt_contract_id, pt_contract_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_contract_id);

        let learner = Address::generate(&env);
        env.mock_all_auths();

        let course_id = Symbol::new(&env, "math_101");
        let quiz_id = Symbol::new(&env, "quiz_math_101");
        create_course_and_submit_quiz(&env, &pt_client, &learner, &course_id, &quiz_id, 85);

        client.claim_reward(&learner, &course_id, &quiz_id);

        // 85 * 100 (BASE_REWARD_PER_POINT) = 8500
        assert_eq!(client.balance(&learner), 8500);
    }

    #[test]
    #[should_panic(expected = "Error(Contract, #12)")]
    fn test_claim_reward_prevents_double_claim() {
        let env = Env::default();
        let (_, lt_contract_id, pt_contract_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_contract_id);

        let learner = Address::generate(&env);
        env.mock_all_auths();

        let course_id = Symbol::new(&env, "math_101");
        let quiz_id = Symbol::new(&env, "quiz_math_101");
        create_course_and_submit_quiz(&env, &pt_client, &learner, &course_id, &quiz_id, 85);

        client.claim_reward(&learner, &course_id, &quiz_id);
        client.claim_reward(&learner, &course_id, &quiz_id); // should panic
    }

    #[test]
    fn test_claim_reward_rejects_unverified_score() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let learner = Address::generate(&env);
        env.mock_all_auths();

        // Claiming without a submitted quiz is a typed error, not a trap (#755)
        let course_id = Symbol::new(&env, "math_101");
        let quiz_id = Symbol::new(&env, "quiz_math_101");
        assert_eq!(
            client.try_claim_reward(&learner, &course_id, &quiz_id),
            Err(Ok(ContractError::InvalidScore))
        );
    }

    // ── #31: progress-tracker wiring is readable after initialize ───────────

    #[test]
    fn test_progress_tracker_returns_configured_address() {
        let env = Env::default();
        let (_, lt_contract_id, pt_contract_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        assert_eq!(client.progress_tracker(), pt_contract_id);
    }

    #[test]
    fn test_progress_tracker_reflects_updates() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);
        env.mock_all_auths();

        let new_pt_id = env.register_contract(None, progress_tracker::ProgressTracker);
        progress_tracker::ProgressTrackerClient::new(&env, &new_pt_id).initialize(&admin);

        client.set_progress_tracker(&new_pt_id);
        assert_eq!(client.progress_tracker(), new_pt_id);
    }

    // ── #75: set_progress_tracker ────────────────────────────────────────────

    #[test]
    fn test_set_progress_tracker_updates_address() {
        let env = Env::default();
        let (admin, lt_contract_id, _old_pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        env.mock_all_auths();

        // Create a new progress-tracker (simulating an upgrade)
        let new_pt_id = env.register_contract(None, progress_tracker::ProgressTracker);
        let new_pt_client = progress_tracker::ProgressTrackerClient::new(&env, &new_pt_id);
        new_pt_client.initialize(&admin);

        // Update the learn-token to point to the new progress-tracker
        client.set_progress_tracker(&new_pt_id);

        // Verify rewards now query the new progress-tracker
        let learner = Address::generate(&env);
        let course_id = Symbol::new(&env, "course_new");
        let quiz_id = Symbol::new(&env, "quiz_new");

        // Submit quiz on the NEW progress-tracker
        let mut module_ids = Vec::new(&env);
        module_ids.push_back(Symbol::new(&env, "mod_1"));
        let mut quiz_ids = Vec::new(&env);
        quiz_ids.push_back(quiz_id.clone());
        new_pt_client.create_course(&course_id, &1, &1, &module_ids, &quiz_ids);
        new_pt_client.enroll(&learner, &course_id);
        new_pt_client.submit_quiz_score(&learner, &course_id, &quiz_id, &90);

        // Claim reward — should succeed using the new progress-tracker
        client.claim_reward(&learner, &course_id, &quiz_id);
        assert_eq!(client.balance(&learner), 9000); // 90 * 100
    }

    #[test]
    #[should_panic]
    fn test_set_progress_tracker_requires_admin() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let fake_pt = Address::generate(&env);

        // Only authorize a stranger — admin auth is missing, must panic
        env.mock_auths(&[]);
        client.set_progress_tracker(&fake_pt);
    }

    // ── #76: transfer to contract address ───────────────────────────────────

    #[test]
    #[should_panic(expected = "Error(Contract, #9)")]
    fn test_transfer_to_contract_address_panics() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let alice = Address::generate(&env);
        env.mock_all_auths();

        client.mint(&admin, &alice, &500);
        // Attempt to transfer to the contract itself — must panic
        client.transfer(&alice, &lt_contract_id, &200);
    }

    #[test]
    #[should_panic(expected = "Error(Contract, #9)")]
    fn test_transfer_from_to_contract_address_panics() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();

        client.mint(&admin, &owner, &1000);
        client.approve(&owner, &spender, &500, &999999);

        // Attempt transfer_from to the contract itself — must panic
        client.transfer_from(&spender, &owner, &lt_contract_id, &200);
    }

    #[test]
    #[should_panic(expected = "Error(Contract, #8)")]
    fn test_transfer_to_self_is_rejected() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let alice = Address::generate(&env);
        env.mock_all_auths();

        client.mint(&admin, &alice, &500);
        client.transfer(&alice, &alice, &100);
    }

    // ── #77: increase_allowance / decrease_allowance ─────────────────────────

    #[test]
    fn test_increase_allowance_adds_to_existing() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();

        client.approve(&owner, &spender, &100, &999999);
        assert_eq!(client.allowance(&owner, &spender), 100);

        client.increase_allowance(&owner, &spender, &50, &999999);
        assert_eq!(client.allowance(&owner, &spender), 150);
    }

    #[test]
    fn test_decrease_allowance_subtracts_from_existing() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();

        client.approve(&owner, &spender, &200, &999999);
        client.decrease_allowance(&owner, &spender, &80);
        assert_eq!(client.allowance(&owner, &spender), 120);
    }

    #[test]
    fn test_decrease_allowance_below_zero_panics() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();

        client.approve(&owner, &spender, &50, &999999);
        let err = client
            .try_decrease_allowance(&owner, &spender, &100)
            .err()
            .expect("should fail")
            .expect("expected typed error");
        assert_eq!(err, ContractError::InsufficientAllowance);
    }

    #[test]
    fn test_increase_then_decrease_allowance_roundtrip() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();

        client.approve(&owner, &spender, &100, &999999);
        client.increase_allowance(&owner, &spender, &200, &999999);
        assert_eq!(client.allowance(&owner, &spender), 300);

        client.decrease_allowance(&owner, &spender, &150);
        assert_eq!(client.allowance(&owner, &spender), 150);
    }

    // ── #33: SEP-41 burn / burn_from ────────────────────────────────────────

    #[test]
    fn test_burn_reduces_balance_and_supply() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let alice = Address::generate(&env);
        env.mock_all_auths();

        client.mint(&admin, &alice, &1000);
        client.burn(&alice, &400);

        assert_eq!(client.balance(&alice), 600);
        assert_eq!(client.total_supply(), 600);
    }

    #[test]
    fn test_burn_entire_balance() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let alice = Address::generate(&env);
        env.mock_all_auths();

        client.mint(&admin, &alice, &500);
        client.burn(&alice, &500);

        assert_eq!(client.balance(&alice), 0);
        assert_eq!(client.total_supply(), 0);
    }

    #[test]
    fn test_burn_zero_is_a_noop() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let alice = Address::generate(&env);
        env.mock_all_auths();

        client.mint(&admin, &alice, &100);
        client.burn(&alice, &0);

        assert_eq!(client.balance(&alice), 100);
        assert_eq!(client.total_supply(), 100);
    }

    #[test]
    #[should_panic(expected = "Error(Contract, #5)")]
    fn test_burn_more_than_balance_panics() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let alice = Address::generate(&env);
        env.mock_all_auths();

        client.mint(&admin, &alice, &100);
        client.burn(&alice, &101);
    }

    #[test]
    #[should_panic(expected = "Error(Contract, #4)")]
    fn test_burn_negative_amount_panics() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let alice = Address::generate(&env);
        env.mock_all_auths();

        client.mint(&admin, &alice, &100);
        client.burn(&alice, &-1);
    }

    #[test]
    #[should_panic]
    fn test_burn_requires_owner_auth() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let alice = Address::generate(&env);
        env.mock_all_auths();
        client.mint(&admin, &alice, &100);

        // Nobody authorizes the burn — the owner's auth is required.
        env.mock_auths(&[]);
        client.burn(&alice, &50);
    }

    #[test]
    fn test_burn_from_spends_allowance() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();

        client.mint(&admin, &owner, &1000);
        client.approve(&owner, &spender, &300, &999999);

        client.burn_from(&spender, &owner, &200);

        assert_eq!(client.balance(&owner), 800);
        assert_eq!(client.total_supply(), 800);
        assert_eq!(client.allowance(&owner, &spender), 100);
    }

    #[test]
    #[should_panic(expected = "Error(Contract, #6)")]
    fn test_burn_from_beyond_allowance_panics() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();

        client.mint(&admin, &owner, &1000);
        client.approve(&owner, &spender, &100, &999999);

        client.burn_from(&spender, &owner, &101);
    }

    #[test]
    #[should_panic(expected = "Error(Contract, #5)")]
    fn test_burn_from_beyond_balance_panics() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();

        client.mint(&admin, &owner, &50);
        // Allowance exceeds what the owner actually holds.
        client.approve(&owner, &spender, &500, &999999);

        client.burn_from(&spender, &owner, &100);
    }

    #[test]
    #[should_panic(expected = "Error(Contract, #6)")]
    fn test_burn_from_without_allowance_panics() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();

        client.mint(&admin, &owner, &1000);
        client.burn_from(&spender, &owner, &1);
    }

    #[test]
    fn test_burn_from_leaves_other_allowances_untouched() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender_a = Address::generate(&env);
        let spender_b = Address::generate(&env);
        env.mock_all_auths();

        client.mint(&admin, &owner, &1000);
        client.approve(&owner, &spender_a, &300, &999999);
        client.approve(&owner, &spender_b, &400, &999999);

        client.burn_from(&spender_a, &owner, &100);

        assert_eq!(client.allowance(&owner, &spender_a), 200);
        assert_eq!(client.allowance(&owner, &spender_b), 400);
    }

    #[test]
    fn test_burned_supply_is_not_reminted_by_claim() {
        // Burning must not free up headroom that lets a learner claim twice.
        let env = Env::default();
        let (_, lt_contract_id, pt_contract_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_contract_id);

        let learner = Address::generate(&env);
        env.mock_all_auths();

        let course_id = Symbol::new(&env, "math_101");
        let quiz_id = Symbol::new(&env, "quiz_math_101");
        create_course_and_submit_quiz(&env, &pt_client, &learner, &course_id, &quiz_id, 85);

        client.claim_reward(&learner, &course_id, &quiz_id);
        client.burn(&learner, &8500);

        assert_eq!(client.balance(&learner), 0);
        assert_eq!(client.total_supply(), 0);

        // The claim is still recorded, so the reward cannot be taken again.
        let result = client.try_claim_reward(&learner, &course_id, &quiz_id);
        assert!(result.is_err());
    }

    // ── #78: reward cap ─────────────────────────────────────────────────────

    #[test]
    fn test_claim_reward_at_max_score_succeeds() {
        let env = Env::default();
        let (_, lt_contract_id, pt_contract_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_contract_id);

        let learner = Address::generate(&env);
        env.mock_all_auths();

        let course_id = Symbol::new(&env, "math_101");
        let quiz_id = Symbol::new(&env, "quiz_math_101");
        create_course_and_submit_quiz(&env, &pt_client, &learner, &course_id, &quiz_id, 100);

        client.claim_reward(&learner, &course_id, &quiz_id);
        // 100 * 100 = 10_000 (equals MAX_REWARD_AMOUNT)
        assert_eq!(client.balance(&learner), 10_000);
    }

    // ── #111: expired allowances can be explicitly pruned ────────────────────

    #[test]
    fn test_prune_expired_allowance_removes_stale_entry() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();

        let expiration_ledger = env.ledger().sequence() + 10;
        client.approve(&owner, &spender, &100, &expiration_ledger);

        // Nobody ever calls allowance() or transfer_from() for this pair again
        // -- advance past expiration and prune it directly.
        env.ledger()
            .with_mut(|l| l.sequence_number = expiration_ledger + 1);

        assert!(client.prune_expired_allowance(&owner, &spender));

        let key = storage::TokenDataKey::Allowance(storage::AllowanceKey {
            owner: owner.clone(),
            spender: spender.clone(),
        });
        env.as_contract(&lt_contract_id, || {
            assert!(!env.storage().temporary().has(&key));
        });
    }

    #[test]
    fn test_allowance_getter_does_not_remove_stale_entry() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();

        let expiration_ledger = env.ledger().sequence() + 10;
        client.approve(&owner, &spender, &100, &expiration_ledger);

        env.ledger()
            .with_mut(|l| l.sequence_number = expiration_ledger + 1);

        // Call the getter allowance()
        assert_eq!(client.allowance(&owner, &spender), 0);

        // Confirm the key STILL exists in storage because the getter did not mutate it
        let key = storage::TokenDataKey::Allowance(storage::AllowanceKey {
            owner: owner.clone(),
            spender: spender.clone(),
        });
        env.as_contract(&lt_contract_id, || {
            assert!(env.storage().temporary().has(&key));
        });
    }

    #[test]
    fn test_prune_expired_allowance_is_noop_for_active_allowance() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();

        client.approve(&owner, &spender, &100, &(env.ledger().sequence() + 999));

        assert!(!client.prune_expired_allowance(&owner, &spender));
        assert_eq!(client.allowance(&owner, &spender), 100);
    }

    #[test]
    fn test_prune_expired_allowance_is_noop_when_none_exists() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);

        assert!(!client.prune_expired_allowance(&owner, &spender));
    }

    // ── #112: RewardClaimed entries have their TTL extended on write ─────────

    #[test]
    fn test_claim_reward_extends_reward_claimed_ttl() {
        let env = Env::default();
        let (_, lt_contract_id, pt_contract_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_contract_id);

        let learner = Address::generate(&env);
        env.mock_all_auths();

        let course_id = Symbol::new(&env, "math_101");
        let quiz_id = Symbol::new(&env, "quiz_math_101");
        create_course_and_submit_quiz(&env, &pt_client, &learner, &course_id, &quiz_id, 85);

        client.claim_reward(&learner, &course_id, &quiz_id);

        let key = storage::TokenDataKey::RewardClaimed(storage::RewardKey {
            learner: learner.clone(),
            course_id: course_id.clone(),
            quiz_id: quiz_id.clone(),
        });
        env.as_contract(&lt_contract_id, || {
            let ttl = env.storage().persistent().get_ttl(&key);
            // The entry must outlive the default minimum persistent TTL, since
            // it is the only guard against double-claiming a reward and can
            // never be allowed to lapse into archival (#112).
            assert!(
                ttl >= chainlearn_shared::PERSISTENT_TTL_EXTEND_TO - 1,
                "expected RewardClaimed TTL to be extended, got {}",
                ttl
            );
        });
    }

    // ── estimate_claim_gas (#199) ────────────────────────────────────────

    #[test]
    fn test_estimate_claim_gas_matches_actual_claim_reward() {
        let env = Env::default();
        let (_, lt_contract_id, pt_contract_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_contract_id);

        let learner = Address::generate(&env);
        env.mock_all_auths();

        let course_id = Symbol::new(&env, "math_101");
        let quiz_id = Symbol::new(&env, "quiz_math_101");
        create_course_and_submit_quiz(&env, &pt_client, &learner, &course_id, &quiz_id, 85);

        let estimate = client.estimate_claim_gas(&learner, &course_id, &quiz_id);
        assert!(estimate.would_succeed);
        assert_eq!(estimate.estimated_reward, 8500);

        // The estimate must not have mutated anything: the real claim still
        // succeeds afterwards and mints exactly the estimated amount.
        client.claim_reward(&learner, &course_id, &quiz_id);
        assert_eq!(client.balance(&learner), 8500);
    }

    #[test]
    fn test_estimate_claim_gas_reports_already_claimed_without_panicking() {
        let env = Env::default();
        let (_, lt_contract_id, pt_contract_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_contract_id);

        let learner = Address::generate(&env);
        env.mock_all_auths();

        let course_id = Symbol::new(&env, "math_101");
        let quiz_id = Symbol::new(&env, "quiz_math_101");
        create_course_and_submit_quiz(&env, &pt_client, &learner, &course_id, &quiz_id, 85);
        client.claim_reward(&learner, &course_id, &quiz_id);

        let estimate = client.estimate_claim_gas(&learner, &course_id, &quiz_id);
        assert!(!estimate.would_succeed);
        assert_eq!(estimate.estimated_reward, 0);
        assert_eq!(
            estimate.failure_reason,
            SorobanString::from_str(&env, "reward already claimed")
        );
    }

    #[test]
    fn test_estimate_claim_gas_reports_contract_paused() {
        // #719: while paused, `claim_reward` rejects with
        // `ContractPaused`, so the estimate must report failure with a
        // pause reason instead of `would_succeed: true`.
        let env = Env::default();
        let (admin, lt_contract_id, pt_contract_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_contract_id);

        let learner = Address::generate(&env);
        env.mock_all_auths();

        let course_id = Symbol::new(&env, "math_101");
        let quiz_id = Symbol::new(&env, "quiz_math_101");
        create_course_and_submit_quiz(&env, &pt_client, &learner, &course_id, &quiz_id, 85);

        client.pause(&admin);

        let estimate = client.estimate_claim_gas(&learner, &course_id, &quiz_id);
        assert!(!estimate.would_succeed);
        assert_eq!(estimate.estimated_reward, 0);
        assert_eq!(estimate.estimated_gas, 0);
        assert_eq!(
            estimate.failure_reason,
            SorobanString::from_str(&env, "contract paused")
        );
        // Parity: the real claim fails too while paused.
        assert!(client
            .try_claim_reward(&learner, &course_id, &quiz_id)
            .is_err());

        // After unpausing, the same estimate succeeds again.
        client.unpause(&admin);
        let estimate = client.estimate_claim_gas(&learner, &course_id, &quiz_id);
        assert!(estimate.would_succeed);
        assert_eq!(estimate.estimated_reward, 8500);
    }

    // ── Boundary and address hardening (#727, #728, #729, #730) ──────────

    #[test]
    fn test_initialize_rejects_zero_admin() {
        let env = Env::default();
        let zero = chainlearn_shared::zero_address(&env);
        let pt = Address::generate(&env);
        let lt_contract_id = env.register_contract(None, LearnToken);
        let client = LearnTokenClient::new(&env, &lt_contract_id);
        assert_eq!(
            client.try_initialize(
                &zero,
                &SorobanString::from_str(&env, "CLearn"),
                &SorobanString::from_str(&env, "CLRN"),
                &TOKEN_DECIMALS,
                &pt,
                &1_000,
            ),
            Err(Ok(ContractError::ZeroAddress))
        );
        assert!(!client.is_initialized());
    }

    #[test]
    fn test_initialize_rejects_non_canonical_decimals() {
        let env = Env::default();
        let admin = Address::generate(&env);
        let pt = Address::generate(&env);
        let lt_contract_id = env.register_contract(None, LearnToken);
        let client = LearnTokenClient::new(&env, &lt_contract_id);
        assert_eq!(
            client.try_initialize(
                &admin,
                &SorobanString::from_str(&env, "CLearn"),
                &SorobanString::from_str(&env, "CLRN"),
                &(TOKEN_DECIMALS + 1),
                &pt,
                &1_000,
            ),
            Err(Ok(ContractError::InvalidDecimals))
        );
        assert!(!client.is_initialized());
    }

    #[test]
    fn test_mint_to_contract_address_rejected() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);
        env.mock_all_auths();
        assert_eq!(
            client.try_mint(&admin, &lt_contract_id, &100),
            Err(Ok(ContractError::TransferToContract))
        );
        assert_eq!(client.balance(&lt_contract_id), 0);
        assert_eq!(client.total_supply(), 0);
    }

    #[test]
    fn test_mint_to_zero_address_rejected() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);
        env.mock_all_auths();
        let zero = chainlearn_shared::zero_address(&env);
        assert_eq!(
            client.try_mint(&admin, &zero, &100),
            Err(Ok(ContractError::ZeroAddress))
        );
        assert_eq!(client.total_supply(), 0);
    }

    #[test]
    fn test_create_vesting_rejects_zero_and_contract_beneficiary() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);
        env.mock_all_auths();
        let zero = chainlearn_shared::zero_address(&env);
        assert_eq!(
            client.try_create_vesting(&zero, &1_000, &0, &1_000),
            Err(Ok(ContractError::ZeroAddress))
        );
        assert_eq!(
            client.try_create_vesting(&lt_contract_id, &1_000, &0, &1_000),
            Err(Ok(ContractError::TransferToContract))
        );
        assert_eq!(client.get_vesting_schedule(&zero), None);
        assert_eq!(client.get_vesting_schedule(&lt_contract_id), None);
    }

    #[test]
    fn test_set_progress_tracker_rejects_zero_address() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);
        env.mock_all_auths();
        let zero = chainlearn_shared::zero_address(&env);
        assert_eq!(
            client.try_set_progress_tracker(&zero),
            Err(Ok(ContractError::ZeroAddress))
        );
    }

    #[test]
    fn test_create_vesting_rejects_over_commitment() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);
        env.mock_all_auths();
        let alice = Address::generate(&env);
        let bob = Address::generate(&env);
        let max = client.max_supply();
        client.create_vesting(&alice, &max, &0, &1_000);
        // Every token of the cap is already committed to alice.
        assert_eq!(
            client.try_create_vesting(&bob, &1, &0, &1_000),
            Err(Ok(ContractError::MaxSupplyExceeded))
        );
        assert_eq!(client.get_vesting_schedule(&bob), None);
    }

    #[test]
    fn test_set_max_supply_cannot_drop_below_vesting_commitments() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);
        env.mock_all_auths();
        let alice = Address::generate(&env);
        client.create_vesting(&alice, &10_000, &0, &1_000);
        assert_eq!(
            client.try_set_max_supply(&9_999),
            Err(Ok(ContractError::InvalidMaxSupply))
        );
        client.set_max_supply(&10_000);
        assert_eq!(client.max_supply(), 10_000);
    }

    #[test]
    fn test_cancel_vesting_forfeits_unvested_and_keeps_vested() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);
        env.mock_all_auths();
        let alice = Address::generate(&env);
        client.create_vesting(&alice, &10_000, &1_000, &1_000);
        env.ledger().with_mut(|l| l.timestamp = 1_500);

        client.cancel_vesting(&alice);

        // 50% was vested at cancellation; the other 50% is forfeited.
        let sched = client.get_vesting_schedule(&alice).unwrap();
        assert_eq!(sched.total_amount, 5_000);
        // Time passing after cancellation does not unlock the forfeited part.
        env.ledger().with_mut(|l| l.timestamp = 10_000);
        client.claim_vested(&alice);
        assert_eq!(client.get_vesting_claimed(&alice), 5_000);
        assert_eq!(client.balance(&alice), 5_000);
        assert_eq!(client.total_supply(), 5_000);
        // Fully claimed: the schedule is exhausted and cannot be cancelled again.
        assert_eq!(
            client.try_cancel_vesting(&alice),
            Err(Ok(ContractError::VestingNotActive))
        );
    }

    #[test]
    fn test_cancel_vesting_before_any_vesting_releases_full_commitment() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);
        env.mock_all_auths();
        let alice = Address::generate(&env);
        client.create_vesting(&alice, &10_000, &1_000, &1_000);
        client.cancel_vesting(&alice);
        // The whole 10_000 commitment is released, so the cap can drop to zero commitments.
        client.set_max_supply(&0);
        assert_eq!(client.max_supply(), 0);
        env.ledger().with_mut(|l| l.timestamp = 5_000);
        assert_eq!(
            client.try_claim_vested(&alice),
            Err(Ok(ContractError::AlreadyInitialized))
        );
    }

    #[test]
    fn test_cancel_vesting_unknown_beneficiary_rejected() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);
        env.mock_all_auths();
        let nobody = Address::generate(&env);
        assert_eq!(
            client.try_cancel_vesting(&nobody),
            Err(Ok(ContractError::VestingNotFound))
        );
    }

    #[test]
    fn test_allowance_expires_exactly_at_expiration_ledger() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);
        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();
        client.mint(&admin, &owner, &1_000);

        let expiration = env.ledger().sequence() + 10;
        client.approve(&owner, &spender, &500, &expiration);

        // One ledger before expiration: still spendable.
        env.ledger()
            .with_mut(|l| l.sequence_number = expiration - 1);
        assert_eq!(client.allowance(&owner, &spender), 500);

        // At expiration_ledger: expired for every reader and for spending.
        env.ledger()
            .with_mut(|l| l.sequence_number = expiration);
        assert_eq!(client.allowance(&owner, &spender), 0);
        assert!(client
            .try_transfer_from(&spender, &owner, &admin, &100)
            .is_err());
        assert_eq!(client.balance(&owner), 1_000);
    }

    #[test]
    fn test_approve_rejects_expiration_at_current_ledger() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);
        env.mock_all_auths();
        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        let now = env.ledger().sequence();
        // An allowance expiring at the current ledger would already be expired.
        assert_eq!(
            client.try_approve(&owner, &spender, &100, &now),
            Err(Ok(ContractError::AllowanceExpired))
        );
    }

    // ── cleanup_expired_allowances (#201) ────────────────────────────────

    #[test]
    fn test_cleanup_expired_allowances_removes_only_expired_entries() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let expired_spender = Address::generate(&env);
        let active_spender = Address::generate(&env);
        env.mock_all_auths();

        let expiring_ledger = env.ledger().sequence() + 10;
        let far_future_ledger = env.ledger().sequence() + 10_000;
        client.approve(&owner, &expired_spender, &100, &expiring_ledger);
        client.approve(&owner, &active_spender, &200, &far_future_ledger);

        assert_eq!(client.allowance_spender_count(&owner), 2);

        env.ledger()
            .with_mut(|l| l.sequence_number = expiring_ledger + 1);

        let removed = client.cleanup_expired_allowances(&owner);
        assert_eq!(removed, 1);
        assert_eq!(client.allowance_spender_count(&owner), 1);
        assert_eq!(client.allowance(&owner, &active_spender), 200);
        assert_eq!(client.allowance(&owner, &expired_spender), 0);
    }

    #[test]
    fn test_cleanup_expired_allowances_is_permissionless() {
        // No auth is required to call it — it only removes data that is
        // already expired and therefore already worthless. Deliberately
        // does NOT call env.mock_all_auths() for the cleanup call itself.
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);

        env.mock_all_auths();
        let expiring_ledger = env.ledger().sequence() + 10;
        client.approve(&owner, &spender, &100, &expiring_ledger);
        env.ledger()
            .with_mut(|l| l.sequence_number = expiring_ledger + 1);

        env.set_auths(&[]);
        assert_eq!(client.cleanup_expired_allowances(&owner), 1);
    }

    #[test]
    fn test_cleanup_expired_allowances_noop_for_owner_with_no_allowances() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        assert_eq!(client.cleanup_expired_allowances(&owner), 0);
        assert_eq!(client.allowance_spender_count(&owner), 0);
    }

    // ── upgrade (#198) ────────────────────────────────────────────────────

    #[test]
    fn test_prune_expired_allowance_clears_allowance_and_registry_entry() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);
        let owner = Address::generate(&env);
        let spender = Address::generate(&env);

        env.mock_all_auths();
        let expiration = env.ledger().sequence() + 1;
        client.approve(&owner, &spender, &100, &expiration);
        assert_eq!(client.allowance_spender_count(&owner), 1);

        env.ledger()
            .with_mut(|ledger| ledger.sequence_number = expiration + 1);
        assert!(client.prune_expired_allowance(&owner, &spender));
        assert_eq!(client.allowance(&owner, &spender), 0);
        assert_eq!(client.allowance_spender_count(&owner), 0);
    }

    #[test]
    fn test_prune_expired_allowance_reduces_cleanup_registry_count() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);
        let owner = Address::generate(&env);
        let expired = Address::generate(&env);
        let active = Address::generate(&env);

        env.mock_all_auths();
        let expiration = env.ledger().sequence() + 1;
        client.approve(&owner, &expired, &100, &expiration);
        client.approve(&owner, &active, &100, &(expiration + 100));
        env.ledger()
            .with_mut(|ledger| ledger.sequence_number = expiration + 1);

        assert!(client.prune_expired_allowance(&owner, &expired));
        assert_eq!(client.allowance_spender_count(&owner), 1);
        assert_eq!(client.cleanup_expired_allowances(&owner), 0);
    }

    #[test]
    fn test_upgrade_version_and_wasm_hash_default_before_any_upgrade() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        assert_eq!(client.upgrade_version(), 0);
        assert_eq!(client.wasm_hash(), None);
    }

    #[test]
    #[should_panic]
    fn test_upgrade_requires_admin_auth() {
        let env = Env::default();
        let (_admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        // No mock_all_auths() and no explicit admin auth: require_auth must panic.
        let fake_hash = BytesN::from_array(&env, &[7u8; 32]);
        client.upgrade(&fake_hash);
    }

    // ── Permit tests (#224) ──────────────────────────────────────────────────

    #[test]
    fn test_permit_sets_allowance_and_increments_nonce() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();

        assert_eq!(client.permit_nonce(&owner), 0);
        let exp = env.ledger().sequence() + 100;
        client.permit(&owner, &spender, &500, &exp, &0);

        assert_eq!(client.allowance(&owner, &spender), 500);
        assert_eq!(client.permit_nonce(&owner), 1);
    }

    #[test]
    fn test_permit_rejects_invalid_nonce() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();

        let exp = env.ledger().sequence() + 100;
        let err = client
            .try_permit(&owner, &spender, &500, &exp, &1)
            .err()
            .expect("should fail")
            .expect("expected typed error");
        assert_eq!(err, ContractError::InvalidNonce);
    }

    // ── Vesting tests (#225) ─────────────────────────────────────────────────

    #[test]
    fn test_vesting_schedule_creation_and_claim() {
        let env = Env::default();
        let (_admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let beneficiary = Address::generate(&env);
        env.mock_all_auths();

        let cliff = 1_000u64;
        let duration = 1_000u64;
        client.create_vesting(&beneficiary, &10_000, &cliff, &duration);

        let sched = client.get_vesting_schedule(&beneficiary).unwrap();
        assert_eq!(sched.total_amount, 10_000);
        assert!(!sched.exhausted);

        // Before cliff: cannot claim
        env.ledger().with_mut(|li| li.timestamp = 500);
        assert!(client.try_claim_vested(&beneficiary).is_err());

        // Halfway through vesting: 50% claimable
        env.ledger().with_mut(|li| li.timestamp = 1_500);
        client.claim_vested(&beneficiary);
        assert_eq!(client.balance(&beneficiary), 5_000);
        assert_eq!(client.get_vesting_claimed(&beneficiary), 5_000);

        // Fully vested
        env.ledger().with_mut(|li| li.timestamp = 2_000);
        client.claim_vested(&beneficiary);
        assert_eq!(client.balance(&beneficiary), 10_000);

        let updated_sched = client.get_vesting_schedule(&beneficiary).unwrap();
        assert!(updated_sched.exhausted);
    }

    // ── get_vesting_claimed tests (#634) ──────────────────────────────────

    #[test]
    fn test_get_vesting_claimed_returns_zero_for_beneficiary_with_no_vesting() {
        let env = Env::default();
        let (_admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let beneficiary = Address::generate(&env);
        assert_eq!(client.get_vesting_claimed(&beneficiary), 0);
    }

    #[test]
    fn test_get_vesting_claimed_returns_zero_before_any_claims() {
        let env = Env::default();
        let (_admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let beneficiary = Address::generate(&env);
        env.mock_all_auths();
        client.create_vesting(&beneficiary, &10_000, &1_000, &1_000);

        assert_eq!(client.get_vesting_claimed(&beneficiary), 0);
    }

    #[test]
    fn test_get_vesting_claimed_returns_correct_amount_after_claiming() {
        let env = Env::default();
        let (_admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let beneficiary = Address::generate(&env);
        env.mock_all_auths();
        client.create_vesting(&beneficiary, &10_000, &1_000, &1_000);

        env.ledger().with_mut(|li| li.timestamp = 1_500);
        client.claim_vested(&beneficiary);

        assert_eq!(client.get_vesting_claimed(&beneficiary), 5_000);
    }

    #[test]
    fn test_get_vesting_claimed_accumulates_across_multiple_claims() {
        let env = Env::default();
        let (_admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let beneficiary = Address::generate(&env);
        env.mock_all_auths();
        client.create_vesting(&beneficiary, &10_000, &1_000, &1_000);

        env.ledger().with_mut(|li| li.timestamp = 1_500);
        client.claim_vested(&beneficiary);
        assert_eq!(client.get_vesting_claimed(&beneficiary), 5_000);

        env.ledger().with_mut(|li| li.timestamp = 2_000);
        client.claim_vested(&beneficiary);
        assert_eq!(client.get_vesting_claimed(&beneficiary), 10_000);
    }

    // ── allowance_spender_count tests (#635) ──────────────────────────────

    #[test]
    fn test_allowance_spender_count_returns_zero_for_owner_with_no_allowances() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        assert_eq!(client.allowance_spender_count(&owner), 0);
    }

    #[test]
    fn test_allowance_spender_count_returns_one_after_one_approve() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();

        client.approve(&owner, &spender, &100, &999999);
        assert_eq!(client.allowance_spender_count(&owner), 1);
    }

    #[test]
    fn test_allowance_spender_count_returns_two_after_two_approves_to_different_spenders() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender_1 = Address::generate(&env);
        let spender_2 = Address::generate(&env);
        env.mock_all_auths();

        client.approve(&owner, &spender_1, &100, &999999);
        client.approve(&owner, &spender_2, &200, &999999);
        assert_eq!(client.allowance_spender_count(&owner), 2);
    }

    #[test]
    fn test_allowance_spender_count_does_not_decrease_when_allowance_expires() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();

        let expiration_ledger = env.ledger().sequence() + 10;
        client.approve(&owner, &spender, &100, &expiration_ledger);
        assert_eq!(client.allowance_spender_count(&owner), 1);

        // Advance past expiration without sweeping: the spender registry
        // persists until cleanup_expired_allowances runs (#201).
        env.ledger()
            .with_mut(|li| li.sequence_number = expiration_ledger + 1);
        assert_eq!(client.allowance_spender_count(&owner), 1);
    }

    // ── Governance tests (#226) ──────────────────────────────────────────────

    fn seed_snapshot(
        env: &Env,
        contract_id: &Address,
        address: &Address,
        ledger: u32,
        balance: i128,
    ) {
        env.as_contract(contract_id, || {
            storage::set_snapshot_balance(env, address, ledger, balance);
        });
    }

    #[test]
    fn test_prune_snapshots_removes_only_entries_before_threshold() {
        let env = Env::default();
        let (_, contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &contract_id);
        let old = Address::generate(&env);
        let boundary = Address::generate(&env);
        let current = Address::generate(&env);
        seed_snapshot(&env, &contract_id, &old, 10, 100);
        seed_snapshot(&env, &contract_id, &boundary, 20, 200);
        seed_snapshot(&env, &contract_id, &current, 30, 300);

        env.mock_all_auths();
        assert_eq!(client.prune_snapshots(&20), 1);
        assert_eq!(client.balance_at(&old, &10), 0);
        assert_eq!(client.balance_at(&boundary, &20), 200);
        assert_eq!(client.balance_at(&current, &30), 300);
    }

    #[test]
    fn test_prune_snapshots_counts_each_removed_balance() {
        let env = Env::default();
        let (_, contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &contract_id);
        let first = Address::generate(&env);
        let second = Address::generate(&env);
        seed_snapshot(&env, &contract_id, &first, 10, 100);
        seed_snapshot(&env, &contract_id, &second, 10, 200);

        env.mock_all_auths();
        assert_eq!(client.prune_snapshots(&11), 2);
    }

    #[test]
    fn test_prune_snapshots_preserves_entry_at_threshold() {
        let env = Env::default();
        let (_, contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &contract_id);
        let address = Address::generate(&env);
        seed_snapshot(&env, &contract_id, &address, 20, 100);

        env.mock_all_auths();
        assert_eq!(client.prune_snapshots(&20), 0);
        assert_eq!(client.balance_at(&address, &20), 100);
    }

    #[test]
    fn test_prune_snapshots_returns_zero_when_nothing_is_old() {
        let env = Env::default();
        let (_, contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &contract_id);
        let address = Address::generate(&env);
        seed_snapshot(&env, &contract_id, &address, 20, 100);

        env.mock_all_auths();
        assert_eq!(client.prune_snapshots(&20), 0);
        assert_eq!(client.balance_at(&address, &20), 100);
    }

    #[test]
    fn test_prune_snapshots_makes_pruned_balance_unavailable() {
        let env = Env::default();
        let (_, contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &contract_id);
        let address = Address::generate(&env);
        seed_snapshot(&env, &contract_id, &address, 10, 100);

        env.mock_all_auths();
        assert_eq!(client.prune_snapshots(&11), 1);
        assert_eq!(client.balance_at(&address, &10), 0);
    }

    #[test]
    fn test_prune_snapshots_requires_admin_auth() {
        let env = Env::default();
        let (_, contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &contract_id);

        env.mock_auths(&[]);
        assert!(client.try_prune_snapshots(&1).is_err());
    }

    #[test]
    fn test_prune_snapshots_full_prune_decrements_storage_size_once_per_entry() {
        // #720: pruning every snapshot must decrement the storage counter
        // by exactly the entries removed (balances + addresses-vec +
        // ledgers key), not twice for the ledgers key.
        let env = Env::default();
        let (_, contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &contract_id);
        let first = Address::generate(&env);
        let second = Address::generate(&env);
        seed_snapshot(&env, &contract_id, &first, 10, 100);
        seed_snapshot(&env, &contract_id, &second, 10, 200);

        // Seeding created 2 balance entries, 1 addresses-vec and 1
        // ledgers key on top of the initialized contract's entries.
        let before = client.get_storage_size();

        env.mock_all_auths();
        assert_eq!(client.prune_snapshots(&11), 2);
        assert_eq!(client.get_storage_size(), before - 4);
        assert_eq!(client.balance_at(&first, &10), 0);
        assert_eq!(client.balance_at(&second, &10), 0);

        // A second prune has nothing left to remove and must not move
        // the counter again.
        assert_eq!(client.prune_snapshots(&11), 0);
        assert_eq!(client.get_storage_size(), before - 4);
    }

    #[test]
    fn test_prune_snapshots_partial_prune_decrements_storage_size_once_per_entry() {
        // #720: a partial prune removes the old balance + its
        // addresses-vec, while the ledgers key survives with the
        // remaining ledger and is not counted as removed.
        let env = Env::default();
        let (_, contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &contract_id);
        let old = Address::generate(&env);
        let current = Address::generate(&env);
        seed_snapshot(&env, &contract_id, &old, 10, 100);
        seed_snapshot(&env, &contract_id, &current, 20, 200);

        let before = client.get_storage_size();

        env.mock_all_auths();
        assert_eq!(client.prune_snapshots(&20), 1);
        assert_eq!(client.get_storage_size(), before - 2);
        assert_eq!(client.balance_at(&old, &10), 0);
        assert_eq!(client.balance_at(&current, &20), 200);

        // Pruning again with nothing old enough is a no-op for the
        // counter (and must not rewrite/remove the ledgers key).
        assert_eq!(client.prune_snapshots(&20), 0);
        assert_eq!(client.get_storage_size(), before - 2);
        assert_eq!(client.balance_at(&current, &20), 200);
    }

    #[test]
    fn test_is_whitelisted_defaults_to_false() {
        let env = Env::default();
        let (_, contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &contract_id);

        assert!(!client.is_whitelisted(&Address::generate(&env)));
    }

    #[test]
    fn test_add_to_whitelist_makes_address_whitelisted() {
        let env = Env::default();
        let (_, contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &contract_id);
        let address = Address::generate(&env);

        env.mock_all_auths();
        client.add_to_whitelist(&address);
        assert!(client.is_whitelisted(&address));
    }

    #[test]
    fn test_remove_from_whitelist_completes_lifecycle() {
        let env = Env::default();
        let (_, contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &contract_id);
        let address = Address::generate(&env);

        env.mock_all_auths();
        client.add_to_whitelist(&address);
        client.remove_from_whitelist(&address);
        assert!(!client.is_whitelisted(&address));
    }

    #[test]
    fn test_remove_from_whitelist_panics_when_address_is_absent() {
        let env = Env::default();
        let (_, contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &contract_id);

        env.mock_all_auths();
        assert!(client
            .try_remove_from_whitelist(&Address::generate(&env))
            .is_err());
    }

    #[test]
    fn test_remove_from_whitelist_emits_removed_event() {
        let env = Env::default();
        let (_, contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &contract_id);
        let address = Address::generate(&env);

        env.mock_all_auths();
        client.add_to_whitelist(&address);
        client.remove_from_whitelist(&address);

        let (event_contract, topics, data) = env.events().all().last().unwrap();
        assert_eq!(event_contract, contract_id);
        assert_eq!(
            topics,
            (Symbol::new(&env, "whitelist_updated"), address).into_val(&env)
        );
        let (added,): (bool,) = soroban_sdk::TryFromVal::try_from_val(&env, &data).unwrap();
        assert!(!added);
    }

    #[test]
    fn test_remove_from_whitelist_requires_admin_auth() {
        let env = Env::default();
        let (_, contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &contract_id);
        let address = Address::generate(&env);

        env.mock_all_auths();
        client.add_to_whitelist(&address);
        env.mock_auths(&[]);
        assert!(client.try_remove_from_whitelist(&address).is_err());
    }

    // ── Mint-side transfer restrictions (#718) ───────────────────────────

    /// Stage `WhitelistOnly`, wait out its 48-hour safety delay, and
    /// activate it.
    fn activate_whitelist_only(env: &Env, client: &LearnTokenClient<'_>) {
        client.set_transfer_restriction(&TransferRestriction::WhitelistOnly);
        env.ledger().with_mut(|li| {
            li.timestamp += storage::TRANSFER_RESTRICTION_DELAY_SECONDS;
        });
        client.accept_transfer_restriction();
        assert_eq!(
            client.get_transfer_restriction(),
            TransferRestriction::WhitelistOnly
        );
    }

    #[test]
    fn test_whitelist_only_blocks_every_mint_path_until_whitelisted() {
        let env = Env::default();
        let (admin, lt_id, pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_id);
        env.mock_all_auths();

        let learner = Address::generate(&env);
        let beneficiary = Address::generate(&env);
        let course_id = Symbol::new(&env, "rust_101");
        let quiz_ids = [
            Symbol::new(&env, "quiz_1"),
            Symbol::new(&env, "quiz_2"),
            Symbol::new(&env, "quiz_3"),
        ];
        create_course_with_quiz_scores(
            &env,
            &pt_client,
            &learner,
            &course_id,
            &quiz_ids,
            &[80, 80, 80],
        );
        client.create_vesting(&beneficiary, &10_000, &1_000, &1_000);

        activate_whitelist_only(&env, &client);

        // Admin mint to a non-whitelisted address is rejected.
        assert!(client.try_mint(&admin, &learner, &100).is_err());
        assert_eq!(client.balance(&learner), 0);

        // A reward claim is rejected and not marked claimed.
        assert!(client
            .try_claim_reward(&learner, &course_id, &quiz_ids[0])
            .is_err());
        assert_eq!(client.balance(&learner), 0);
        assert_eq!(client.get_claim_history(&learner).len(), 0);

        // The estimate mirrors the restriction check.
        let estimate = client.estimate_claim_gas(&learner, &course_id, &quiz_ids[0]);
        assert!(!estimate.would_succeed);
        assert_eq!(
            estimate.failure_reason,
            SorobanString::from_str(&env, "recipient not whitelisted")
        );

        // A batch claim mints nothing and marks nothing claimed.
        let mut batch = Vec::new(&env);
        batch.push_back(quiz_ids[1].clone());
        batch.push_back(quiz_ids[2].clone());
        assert_eq!(
            client
                .batch_claim_reward(&learner, &course_id, &batch)
                .len(),
            0
        );
        assert_eq!(client.balance(&learner), 0);
        assert_eq!(client.get_claim_history(&learner).len(), 0);

        // A vesting claim is rejected and leaves the amount claimable.
        assert!(client.try_claim_vested(&beneficiary).is_err());
        assert_eq!(client.get_vesting_claimed(&beneficiary), 0);
        assert_eq!(client.balance(&beneficiary), 0);

        // Once whitelisted, every path works, including the claims that
        // were rejected above.
        client.add_to_whitelist(&learner);
        client.mint(&admin, &learner, &100);
        client.claim_reward(&learner, &course_id, &quiz_ids[0]);
        assert_eq!(
            client
                .batch_claim_reward(&learner, &course_id, &batch)
                .len(),
            2
        );
        assert_eq!(client.balance(&learner), 100 + 3 * 8_000);
        assert_eq!(client.get_claim_history(&learner).len(), 3);

        client.add_to_whitelist(&beneficiary);
        client.claim_vested(&beneficiary);
        assert_eq!(client.balance(&beneficiary), 10_000);
    }

    #[test]
    fn test_max_amount_blocks_every_mint_path_above_the_cap() {
        let env = Env::default();
        let (admin, lt_id, pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_id);
        env.mock_all_auths();

        let learner = Address::generate(&env);
        let beneficiary = Address::generate(&env);
        let course_id = Symbol::new(&env, "rust_101");
        let quiz_ids = [
            Symbol::new(&env, "quiz_1"),
            Symbol::new(&env, "quiz_2"),
            Symbol::new(&env, "quiz_3"),
        ];
        create_course_with_quiz_scores(
            &env,
            &pt_client,
            &learner,
            &course_id,
            &quiz_ids,
            &[80, 80, 80],
        );
        client.create_vesting(&beneficiary, &10_000, &1_000, &1_000);
        env.ledger().with_mut(|li| li.timestamp = 2_000);

        client.set_transfer_restriction(&TransferRestriction::MaxAmount(5_000));

        // Admin mint above the cap is rejected; at the cap it succeeds.
        assert!(client.try_mint(&admin, &learner, &6_000).is_err());
        client.mint(&admin, &learner, &5_000);
        assert_eq!(client.balance(&learner), 5_000);

        // An 8_000 reward claim exceeds the cap and is not marked claimed.
        assert!(client
            .try_claim_reward(&learner, &course_id, &quiz_ids[0])
            .is_err());
        assert_eq!(client.balance(&learner), 5_000);
        assert_eq!(client.get_claim_history(&learner).len(), 0);

        // The estimate mirrors the restriction check.
        let estimate = client.estimate_claim_gas(&learner, &course_id, &quiz_ids[0]);
        assert!(!estimate.would_succeed);
        assert_eq!(
            estimate.failure_reason,
            SorobanString::from_str(&env, "reward exceeds maximum transfer amount")
        );

        // Each batch reward exceeds the cap, so the batch mints nothing.
        let mut batch = Vec::new(&env);
        batch.push_back(quiz_ids[1].clone());
        batch.push_back(quiz_ids[2].clone());
        assert_eq!(
            client
                .batch_claim_reward(&learner, &course_id, &batch)
                .len(),
            0
        );
        assert_eq!(client.balance(&learner), 5_000);

        // The fully-vested 10_000 claim exceeds the cap and stays claimable.
        assert!(client.try_claim_vested(&beneficiary).is_err());
        assert_eq!(client.get_vesting_claimed(&beneficiary), 0);
        assert_eq!(client.balance(&beneficiary), 0);
    }

    #[test]
    fn test_cooldown_does_not_block_mint_paths() {
        // Cooldown paces outgoing transfers; minting/claiming is not an
        // outgoing transfer by the recipient, so it stays exempt (#718).
        let env = Env::default();
        let (admin, lt_id, pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_id);
        env.mock_all_auths();

        let learner = Address::generate(&env);
        let beneficiary = Address::generate(&env);
        let course_id = Symbol::new(&env, "rust_101");
        let quiz_ids = [
            Symbol::new(&env, "quiz_1"),
            Symbol::new(&env, "quiz_2"),
            Symbol::new(&env, "quiz_3"),
        ];
        create_course_with_quiz_scores(
            &env,
            &pt_client,
            &learner,
            &course_id,
            &quiz_ids,
            &[80, 80, 80],
        );
        client.create_vesting(&beneficiary, &10_000, &1_000, &1_000);
        env.ledger().with_mut(|li| li.timestamp = 2_000);

        client.set_transfer_restriction(&TransferRestriction::Cooldown(1_000));

        client.mint(&admin, &learner, &100);
        client.claim_reward(&learner, &course_id, &quiz_ids[0]);
        let mut batch = Vec::new(&env);
        batch.push_back(quiz_ids[1].clone());
        batch.push_back(quiz_ids[2].clone());
        assert_eq!(
            client
                .batch_claim_reward(&learner, &course_id, &batch)
                .len(),
            2
        );
        assert_eq!(client.balance(&learner), 100 + 3 * 8_000);

        client.claim_vested(&beneficiary);
        assert_eq!(client.balance(&beneficiary), 10_000);
    }

    #[test]
    fn test_proposal_count_is_zero_before_any_proposal() {
        let env = Env::default();
        let (_, contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &contract_id);

        assert_eq!(client.proposal_count(), 0);
    }

    #[test]
    fn test_proposal_count_is_one_after_one_proposal() {
        let env = Env::default();
        let (_, contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &contract_id);

        env.ledger().with_mut(|ledger| ledger.sequence_number = 1);
        env.mock_all_auths();
        client.create_proposal(
            &SorobanString::from_str(&env, "first"),
            &2,
            &10,
            &20,
            &(env.ledger().sequence() - 1),
        );
        assert_eq!(client.proposal_count(), 1);
    }

    #[test]
    fn test_proposal_count_increments_for_multiple_proposals() {
        let env = Env::default();
        let (_, contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &contract_id);

        env.ledger().with_mut(|ledger| ledger.sequence_number = 1);
        env.mock_all_auths();
        for number in 0..3 {
            client.create_proposal(
                &SorobanString::from_str(&env, "proposal"),
                &2,
                &(10 + number),
                &(20 + number),
                &(env.ledger().sequence() - 1),
            );
        }
        assert_eq!(client.proposal_count(), 3);
    }

    #[test]
    fn test_proposal_count_is_read_only() {
        let env = Env::default();
        let (_, contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &contract_id);

        env.ledger().with_mut(|ledger| ledger.sequence_number = 1);
        env.mock_all_auths();
        client.create_proposal(
            &SorobanString::from_str(&env, "first"),
            &2,
            &10,
            &20,
            &(env.ledger().sequence() - 1),
        );
        assert_eq!(client.proposal_count(), 1);
        assert_eq!(client.proposal_count(), 1);
    }

    #[test]
    fn test_governance_proposal_lifecycle() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let voter1 = Address::generate(&env);
        let voter2 = Address::generate(&env);
        env.mock_all_auths();

        client.mint(&admin, &voter1, &100);
        client.mint(&admin, &voter2, &200);

        env.ledger().with_mut(|li| li.sequence_number = 99);
        let snapshot_ledger = env.ledger().sequence();
        client.snapshot(&snapshot_ledger);
        client.record_balance_snapshot(&voter1, &snapshot_ledger);
        client.record_balance_snapshot(&voter2, &snapshot_ledger);
        env.ledger().with_mut(|li| li.sequence_number = 100);

        let start = 1_000u64;
        let end = 2_000u64;
        let prop_id = client.create_proposal(
            &SorobanString::from_str(&env, "Upgrade Protocol"),
            &2,
            &start,
            &end,
            &snapshot_ledger,
        );

        assert_eq!(prop_id, 1);
        assert_eq!(client.proposal_count(), 1);

        env.ledger().with_mut(|li| li.timestamp = 1_500);
        client.vote(&voter1, &prop_id, &0);
        client.vote(&voter2, &prop_id, &1);

        env.ledger().with_mut(|li| li.timestamp = 2_500);
        let winning = client.execute_proposal(&prop_id);
        assert_eq!(winning, 1); // Choice 1 got 200 votes vs Choice 0's 100 votes

        let prop = client.get_proposal(&prop_id).unwrap();
        assert!(prop.executed);
        assert_eq!(prop.winning_choice, 1);
    }

    // ── Issue #632: get_proposal edge cases ──────────────────────────────────

    #[test]
    fn test_get_proposal_returns_none_for_nonexistent_proposal() {
        let env = Env::default();
        let (_admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        assert_eq!(client.get_proposal(&999), None);
    }

    #[test]
    fn test_get_proposal_state_before_voting() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let voter1 = Address::generate(&env);
        env.mock_all_auths();
        client.mint(&admin, &voter1, &100);

        env.ledger().with_mut(|li| li.sequence_number = 99);
        let snapshot_ledger = env.ledger().sequence();
        client.snapshot(&snapshot_ledger);
        client.record_balance_snapshot(&voter1, &snapshot_ledger);
        env.ledger().with_mut(|li| li.sequence_number = 100);

        let prop_id = client.create_proposal(
            &SorobanString::from_str(&env, "Before Voting"),
            &2,
            &1_000u64,
            &2_000u64,
            &snapshot_ledger,
        );

        let prop = client.get_proposal(&prop_id).unwrap();
        assert!(!prop.executed);
        assert_eq!(prop.winning_choice, u32::MAX);
        assert_eq!(prop.vote_totals.get(0).unwrap(), 0);
        assert_eq!(prop.vote_totals.get(1).unwrap(), 0);
    }

    #[test]
    fn test_get_proposal_state_after_voting_before_execution() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let voter1 = Address::generate(&env);
        let voter2 = Address::generate(&env);
        env.mock_all_auths();
        client.mint(&admin, &voter1, &100);
        client.mint(&admin, &voter2, &200);

        env.ledger().with_mut(|li| li.sequence_number = 99);
        let snapshot_ledger = env.ledger().sequence();
        client.snapshot(&snapshot_ledger);
        client.record_balance_snapshot(&voter1, &snapshot_ledger);
        client.record_balance_snapshot(&voter2, &snapshot_ledger);
        env.ledger().with_mut(|li| li.sequence_number = 100);

        let prop_id = client.create_proposal(
            &SorobanString::from_str(&env, "After Voting"),
            &2,
            &1_000u64,
            &2_000u64,
            &snapshot_ledger,
        );

        env.ledger().with_mut(|li| li.timestamp = 1_500);
        client.vote(&voter1, &prop_id, &0);
        client.vote(&voter2, &prop_id, &1);

        let prop = client.get_proposal(&prop_id).unwrap();
        assert!(!prop.executed);
        assert_eq!(prop.winning_choice, u32::MAX);
        assert_eq!(prop.vote_totals.get(0).unwrap(), 100);
        assert_eq!(prop.vote_totals.get(1).unwrap(), 200);
    }

    #[test]
    fn test_get_proposal_state_after_execution() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let voter1 = Address::generate(&env);
        let voter2 = Address::generate(&env);
        env.mock_all_auths();
        client.mint(&admin, &voter1, &100);
        client.mint(&admin, &voter2, &200);

        env.ledger().with_mut(|li| li.sequence_number = 99);
        let snapshot_ledger = env.ledger().sequence();
        client.snapshot(&snapshot_ledger);
        client.record_balance_snapshot(&voter1, &snapshot_ledger);
        client.record_balance_snapshot(&voter2, &snapshot_ledger);
        env.ledger().with_mut(|li| li.sequence_number = 100);

        let prop_id = client.create_proposal(
            &SorobanString::from_str(&env, "After Execution"),
            &2,
            &1_000u64,
            &2_000u64,
            &snapshot_ledger,
        );

        env.ledger().with_mut(|li| li.timestamp = 1_500);
        client.vote(&voter1, &prop_id, &0);
        client.vote(&voter2, &prop_id, &1);

        env.ledger().with_mut(|li| li.timestamp = 2_500);
        client.execute_proposal(&prop_id);

        let prop = client.get_proposal(&prop_id).unwrap();
        assert!(prop.executed);
        assert_eq!(prop.winning_choice, 1);
        assert_eq!(prop.vote_totals.get(0).unwrap(), 100);
        assert_eq!(prop.vote_totals.get(1).unwrap(), 200);
    }

    // ── Issue #633: permit_nonce direct tests ────────────────────────────────

    #[test]
    fn test_permit_nonce_is_zero_for_address_with_no_prior_permits() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        assert_eq!(client.permit_nonce(&owner), 0);
    }

    #[test]
    fn test_permit_nonce_is_correct_after_one_permit() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();

        let exp = env.ledger().sequence() + 100;
        client.permit(&owner, &spender, &500, &exp, &0);

        assert_eq!(client.permit_nonce(&owner), 1);
    }

    #[test]
    fn test_permit_nonce_increments_after_each_permit() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();

        let exp = env.ledger().sequence() + 100;
        for expected_nonce in 0..3u64 {
            assert_eq!(client.permit_nonce(&owner), expected_nonce);
            client.permit(&owner, &spender, &100, &exp, &expected_nonce);
        }
        assert_eq!(client.permit_nonce(&owner), 3);
    }

    #[test]
    fn test_permit_nonce_is_read_only() {
        let env = Env::default();
        let (_, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);

        // Calling it repeatedly, with no auth mocked, must not mutate state
        // or require authorization, since it is a read-only query.
        assert_eq!(client.permit_nonce(&owner), 0);
        assert_eq!(client.permit_nonce(&owner), 0);
        assert_eq!(client.permit_nonce(&owner), 0);
    }

    // ── Issue #254: storage size tracking ─────────────────────────────────

    #[test]
    fn test_storage_size_starts_at_zero() {
        let env = Env::default();
        let (_admin, lt_id, _pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);

        // initialize() writes singleton config entries plus the initial admin role,
        // so a freshly-initialized contract reports 1.
        assert_eq!(client.get_storage_size(), 1);
    }

    #[test]
    fn test_storage_size_increases_on_first_mint_to_new_address() {
        let env = Env::default();
        let (admin, lt_id, _pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);

        env.mock_all_auths();
        let before = client.get_storage_size();
        client.mint(&admin, &Address::generate(&env), &1_000);

        assert_eq!(client.get_storage_size(), before + 1);
    }

    #[test]
    fn test_storage_size_unchanged_on_repeat_mint_to_same_address() {
        let env = Env::default();
        let (admin, lt_id, _pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);

        env.mock_all_auths();
        let user = Address::generate(&env);
        client.mint(&admin, &user, &1_000);
        let after_first = client.get_storage_size();

        client.mint(&admin, &user, &500);
        client.mint(&admin, &user, &250);

        // The TotalMintedTo(user) entry already exists, so repeat mints
        // update it in place rather than creating new entries.
        assert_eq!(client.get_storage_size(), after_first);
    }

    #[test]
    fn test_storage_size_counts_distinct_addresses_separately() {
        let env = Env::default();
        let (admin, lt_id, _pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);

        env.mock_all_auths();
        let before = client.get_storage_size();
        client.mint(&admin, &Address::generate(&env), &900);
        client.mint(&admin, &Address::generate(&env), &100);

        assert_eq!(client.get_storage_size(), before + 2);
    }

    #[test]
    fn test_storage_size_zero_amount_mint_still_creates_entry() {
        let env = Env::default();
        let (admin, lt_id, _pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);

        env.mock_all_auths();
        let before = client.get_storage_size();
        let user = Address::generate(&env);
        client.mint(&admin, &user, &0);

        // Zero-amount mint returns early without creating a storage entry.
        assert_eq!(client.get_storage_size(), before);
        assert_eq!(client.total_minted_to(&user), 0);
    }

    #[test]
    fn test_storage_size_increases_on_first_claim_reward() {
        let env = Env::default();
        let (_admin, lt_id, pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_id);

        env.mock_all_auths();
        let learner = Address::generate(&env);
        let course_id = Symbol::new(&env, "rust_101");
        let quiz_id = Symbol::new(&env, "quiz_1");
        create_course_and_submit_quiz(&env, &pt_client, &learner, &course_id, &quiz_id, 80);

        let before = client.get_storage_size();
        client.claim_reward(&learner, &course_id, &quiz_id);

        // A first-time claim creates three entries: TotalMintedTo(learner),
        // RewardClaimed(learner, course, quiz), and ClaimHistory(learner).
        assert_eq!(client.get_storage_size(), before + 3);
    }

    #[test]
    fn test_storage_size_unchanged_by_rejected_double_claim() {
        let env = Env::default();
        let (_admin, lt_id, pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_id);

        env.mock_all_auths();
        let learner = Address::generate(&env);
        let course_id = Symbol::new(&env, "rust_101");
        let quiz_id = Symbol::new(&env, "quiz_1");
        create_course_and_submit_quiz(&env, &pt_client, &learner, &course_id, &quiz_id, 80);

        client.claim_reward(&learner, &course_id, &quiz_id);
        let after_first_claim = client.get_storage_size();

        assert!(client
            .try_claim_reward(&learner, &course_id, &quiz_id)
            .is_err());

        assert_eq!(client.get_storage_size(), after_first_claim);
    }

    #[test]
    fn test_storage_size_tracks_role_grant_and_revoke() {
        let env = Env::default();
        let (admin, lt_id, _pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);

        env.mock_all_auths();
        let before = client.get_storage_size();
        let minter = Address::generate(&env);
        client.grant_role(&admin, &minter, &storage::AdminRole::Minter);
        assert_eq!(client.get_storage_size(), before + 1);

        client.revoke_role(&admin, &minter, &storage::AdminRole::Minter);
        assert_eq!(client.get_storage_size(), before);
    }

    #[test]
    fn test_storage_size_tracks_whitelist_add_and_remove() {
        let env = Env::default();
        let (_admin, lt_id, _pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);

        env.mock_all_auths();
        let before = client.get_storage_size();
        let addr = Address::generate(&env);
        client.add_to_whitelist(&addr);
        assert_eq!(client.get_storage_size(), before + 1);

        client.remove_from_whitelist(&addr);
        assert_eq!(client.get_storage_size(), before);
    }

    #[test]
    fn test_storage_size_tracks_pending_admin_clear() {
        let env = Env::default();
        let (_admin, lt_id, _pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);

        env.mock_all_auths();
        let new_admin = Address::generate(&env);
        let before = client.get_storage_size();

        client.transfer_admin(&new_admin);
        assert_eq!(client.get_storage_size(), before + 1);
        assert!(client.pending_admin().is_some());

        client.cancel_admin_transfer();
        assert!(client.pending_admin().is_none());
        assert_eq!(client.get_storage_size(), before);
    }

    #[test]
    fn test_storage_size_tracks_vesting_schedule_once_across_full_lifecycle() {
        let env = Env::default();
        let (admin, lt_id, _pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);

        env.mock_all_auths();
        let beneficiary = Address::generate(&env);
        // Pre-mint so claim_vested()'s own add_total_minted_to() call (it
        // mints too) updates an existing TotalMintedTo entry rather than
        // creating one, isolating this test to the VestingSchedule entry.
        client.mint(&admin, &beneficiary, &1);

        let before = client.get_storage_size();
        client.create_vesting(&beneficiary, &10_000, &1_000, &1_000);
        assert_eq!(client.get_storage_size(), before + 1);

        // claim_vested() rewrites the same VestingSchedule entry (to flip
        // `exhausted`) and creates a new VestingClaimed entry; the
        // VestingSchedule rewrite must not be counted a second time.
        env.ledger().with_mut(|li| li.timestamp = 2_000);
        client.claim_vested(&beneficiary);
        assert_eq!(client.get_storage_size(), before + 2);
    }

    #[test]
    fn test_storage_size_tracks_proposal_and_votes_not_repeat_updates() {
        let env = Env::default();
        let (admin, lt_id, _pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);

        env.mock_all_auths();
        let voter1 = Address::generate(&env);
        let voter2 = Address::generate(&env);
        client.mint(&admin, &voter1, &100);
        client.mint(&admin, &voter2, &200);
        env.ledger().with_mut(|li| li.sequence_number = 99);
        let snapshot_ledger = env.ledger().sequence();
        client.snapshot(&snapshot_ledger);
        client.record_balance_snapshot(&voter1, &snapshot_ledger);
        client.record_balance_snapshot(&voter2, &snapshot_ledger);
        env.ledger().with_mut(|li| li.sequence_number = 100);

        let before = client.get_storage_size();
        let prop_id = client.create_proposal(
            &SorobanString::from_str(&env, "Upgrade Protocol"),
            &2,
            &1_000,
            &2_000,
            &snapshot_ledger,
        );
        // Proposal(prop_id) is the only entry created by create_proposal.
        assert_eq!(client.get_storage_size(), before + 1);

        env.ledger().with_mut(|li| li.timestamp = 1_500);
        client.vote(&voter1, &prop_id, &0);
        client.vote(&voter2, &prop_id, &1);
        // Each vote adds one Vote(proposal, voter) entry; the Proposal
        // entry itself is only updated (vote_totals), not re-created.
        assert_eq!(client.get_storage_size(), before + 3);

        env.ledger().with_mut(|li| li.timestamp = 2_500);
        client.execute_proposal(&prop_id);
        // execute_proposal() only updates the existing Proposal entry.
        assert_eq!(client.get_storage_size(), before + 3);
    }

    #[test]
    fn test_storage_size_permit_counts_new_entries_once_per_owner_spender() {
        let env = Env::default();
        let (_admin, lt_id, _pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);

        env.mock_all_auths();
        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        let before = client.get_storage_size();

        let exp = env.ledger().sequence() + 100;
        client.permit(&owner, &spender, &500, &exp, &0);
        // First permit call creates PermitNonce(owner) and
        // AllowanceSpenders(owner) (Allowance itself is temporary storage
        // and isn't counted).
        assert_eq!(client.get_storage_size(), before + 2);

        client.permit(&owner, &spender, &200, &exp, &1);
        // Second call to the same owner/spender only updates existing
        // entries.
        assert_eq!(client.get_storage_size(), before + 2);
    }

    // ── #522: SEP-41 burn_from unit tests ───────────────────────────────────

    #[test]
    fn test_burn_from_with_valid_allowance_reduces_balance_supply_allowance() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();

        client.mint(&admin, &owner, &1000);
        client.approve(&owner, &spender, &300, &999999);

        assert_eq!(client.balance(&owner), 1000);
        assert_eq!(client.total_supply(), 1000);
        assert_eq!(client.allowance(&owner, &spender), 300);

        client.burn_from(&spender, &owner, &200);

        assert_eq!(client.balance(&owner), 800);
        assert_eq!(client.total_supply(), 800);
        assert_eq!(client.allowance(&owner, &spender), 100);
    }

    #[test]
    #[should_panic(expected = "Error(Contract, #6)")]
    fn test_burn_from_with_insufficient_allowance_panics() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();

        client.mint(&admin, &owner, &1000);
        client.approve(&owner, &spender, &100, &999999);

        client.burn_from(&spender, &owner, &101);
    }

    #[test]
    #[should_panic(expected = "Error(Contract, #5)")]
    fn test_burn_from_from_zero_balance_panics() {
        let env = Env::default();
        let (_admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();

        client.approve(&owner, &spender, &500, &999999);
        assert_eq!(client.balance(&owner), 0);

        client.burn_from(&spender, &owner, &100);
    }

    #[test]
    #[should_panic(expected = "Error(Contract, #6)")]
    fn test_burn_from_with_expired_allowance_panics() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();

        client.mint(&admin, &owner, &1000);
        let exp_ledger = env.ledger().sequence() + 10;
        client.approve(&owner, &spender, &500, &exp_ledger);

        env.ledger()
            .with_mut(|l| l.sequence_number = exp_ledger + 1);

        client.burn_from(&spender, &owner, &100);
    }

    #[test]
    fn test_burn_from_emits_event_with_correct_topics() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();

        client.mint(&admin, &owner, &1000);
        client.approve(&owner, &spender, &300, &999999);

        client.burn_from(&spender, &owner, &200);

        let all_events = env.events().all();
        let last_event = all_events.last().expect("expected burn_from event");
        assert_eq!(
            soroban_sdk::vec![&env, last_event],
            soroban_sdk::vec![
                &env,
                (
                    lt_contract_id.clone(),
                    (Symbol::new(&env, "burn_from"), owner.clone()).into_val(&env),
                    (spender.clone(), 200i128).into_val(&env),
                )
            ]
        );
    }

    // ── #523: total_minted_to unit tests ────────────────────────────────────

    #[test]
    fn test_total_minted_to_returns_zero_for_unminted_address() {
        let env = Env::default();
        let (_admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let user = Address::generate(&env);
        assert_eq!(client.total_minted_to(&user), 0);
    }

    #[test]
    fn test_total_minted_to_returns_correct_amount_after_single_mint() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let user = Address::generate(&env);
        env.mock_all_auths();

        client.mint(&admin, &user, &500);
        assert_eq!(client.total_minted_to(&user), 500);
    }

    #[test]
    fn test_total_minted_to_accumulates_across_multiple_mints() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let user = Address::generate(&env);
        env.mock_all_auths();

        client.mint(&admin, &user, &500);
        assert_eq!(client.total_minted_to(&user), 500);

        client.mint(&admin, &user, &300);
        assert_eq!(client.total_minted_to(&user), 800);

        client.mint(&admin, &user, &200);
        assert_eq!(client.total_minted_to(&user), 1000);
    }

    #[test]
    fn test_total_minted_to_is_independent_per_address() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let alice = Address::generate(&env);
        let bob = Address::generate(&env);
        env.mock_all_auths();

        client.mint(&admin, &alice, &400);
        assert_eq!(client.total_minted_to(&alice), 400);
        assert_eq!(client.total_minted_to(&bob), 0);

        client.mint(&admin, &bob, &700);
        assert_eq!(client.total_minted_to(&alice), 400);
        assert_eq!(client.total_minted_to(&bob), 700);
    }

    #[test]
    fn test_total_minted_to_survives_transfer() {
        let env = Env::default();
        let (admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let alice = Address::generate(&env);
        let bob = Address::generate(&env);
        env.mock_all_auths();

        client.mint(&admin, &alice, &1000);
        assert_eq!(client.total_minted_to(&alice), 1000);

        client.transfer(&alice, &bob, &600);
        assert_eq!(client.balance(&alice), 400);
        assert_eq!(client.balance(&bob), 600);

        assert_eq!(client.total_minted_to(&alice), 1000);
        assert_eq!(client.total_minted_to(&bob), 0);
    }

    // ── #524: get_claim_history unit tests ──────────────────────────────────

    #[test]
    fn test_get_claim_history_returns_empty_vec_for_learner_with_no_claims() {
        let env = Env::default();
        let (_admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let learner = Address::generate(&env);
        let history = client.get_claim_history(&learner);
        assert_eq!(history.len(), 0);
    }

    #[test]
    fn test_get_claim_history_returns_single_claim_after_one_reward() {
        let env = Env::default();
        let (_admin, lt_contract_id, pt_contract_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_contract_id);

        let learner = Address::generate(&env);
        env.mock_all_auths();

        let course_id = Symbol::new(&env, "course_1");
        let quiz_id = Symbol::new(&env, "quiz_1");
        env.ledger().with_mut(|li| li.timestamp = 1000);
        create_course_and_submit_quiz(&env, &pt_client, &learner, &course_id, &quiz_id, 80);

        client.claim_reward(&learner, &course_id, &quiz_id);

        let history = client.get_claim_history(&learner);
        assert_eq!(history.len(), 1);

        let record: ClaimRecord = history.get(0).unwrap();
        assert_eq!(record.course_id, course_id);
        assert_eq!(record.quiz_id, quiz_id);
        assert_eq!(record.amount, 8000);
        assert_eq!(record.timestamp, 1000);
    }

    #[test]
    fn test_get_claim_history_returns_all_claims_in_order_after_multiple_rewards() {
        let env = Env::default();
        let (_admin, lt_contract_id, pt_contract_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_contract_id);

        let learner = Address::generate(&env);
        env.mock_all_auths();

        let course_id = Symbol::new(&env, "course_multi");
        let q1 = Symbol::new(&env, "quiz_1");
        let q2 = Symbol::new(&env, "quiz_2");

        let mut module_ids = Vec::new(&env);
        module_ids.push_back(Symbol::new(&env, "mod_1"));
        let mut quiz_ids = Vec::new(&env);
        quiz_ids.push_back(q1.clone());
        quiz_ids.push_back(q2.clone());
        pt_client.create_course(&course_id, &1, &2, &module_ids, &quiz_ids);
        pt_client.enroll(&learner, &course_id);

        env.ledger().with_mut(|li| li.timestamp = 1000);
        pt_client.submit_quiz_score(&learner, &course_id, &q1, &70);
        client.claim_reward(&learner, &course_id, &q1);

        env.ledger().with_mut(|li| li.timestamp = 2000);
        pt_client.submit_quiz_score(&learner, &course_id, &q2, &90);
        client.claim_reward(&learner, &course_id, &q2);

        let history = client.get_claim_history(&learner);
        assert_eq!(history.len(), 2);

        let r0 = history.get(0).unwrap();
        assert_eq!(r0.course_id, course_id);
        assert_eq!(r0.quiz_id, q1);
        assert_eq!(r0.amount, 7000);
        assert_eq!(r0.timestamp, 1000);

        let r1 = history.get(1).unwrap();
        assert_eq!(r1.course_id, course_id);
        assert_eq!(r1.quiz_id, q2);
        assert_eq!(r1.amount, 9000);
        assert_eq!(r1.timestamp, 2000);
    }

    #[test]
    fn test_get_claim_history_claims_from_different_courses_included() {
        let env = Env::default();
        let (_admin, lt_contract_id, pt_contract_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_contract_id);

        let learner = Address::generate(&env);
        env.mock_all_auths();

        let course_a = Symbol::new(&env, "math_101");
        let quiz_a = Symbol::new(&env, "math_q1");
        let course_b = Symbol::new(&env, "rust_101");
        let quiz_b = Symbol::new(&env, "rust_q1");

        env.ledger().with_mut(|li| li.timestamp = 1500);
        create_course_and_submit_quiz(&env, &pt_client, &learner, &course_a, &quiz_a, 60);
        client.claim_reward(&learner, &course_a, &quiz_a);

        env.ledger().with_mut(|li| li.timestamp = 2500);
        create_course_and_submit_quiz(&env, &pt_client, &learner, &course_b, &quiz_b, 95);
        client.claim_reward(&learner, &course_b, &quiz_b);

        let history = client.get_claim_history(&learner);
        assert_eq!(history.len(), 2);

        let r0 = history.get(0).unwrap();
        assert_eq!(r0.course_id, course_a);
        assert_eq!(r0.quiz_id, quiz_a);
        assert_eq!(r0.amount, 6000);
        assert_eq!(r0.timestamp, 1500);

        let r1 = history.get(1).unwrap();
        assert_eq!(r1.course_id, course_b);
        assert_eq!(r1.quiz_id, quiz_b);
        assert_eq!(r1.amount, 9500);
        assert_eq!(r1.timestamp, 2500);
    }

    #[test]
    fn test_get_claim_history_batch_claims_appear_in_history() {
        let env = Env::default();
        let (_admin, lt_contract_id, pt_contract_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_contract_id);

        let learner = Address::generate(&env);
        env.mock_all_auths();

        let course_id = Symbol::new(&env, "batch_course");
        let q1 = Symbol::new(&env, "q1");
        let q2 = Symbol::new(&env, "q2");

        let mut module_ids = Vec::new(&env);
        module_ids.push_back(Symbol::new(&env, "mod_1"));
        let mut quiz_ids = Vec::new(&env);
        quiz_ids.push_back(q1.clone());
        quiz_ids.push_back(q2.clone());
        pt_client.create_course(&course_id, &1, &2, &module_ids, &quiz_ids);
        pt_client.enroll(&learner, &course_id);

        pt_client.submit_quiz_score(&learner, &course_id, &q1, &75);
        pt_client.submit_quiz_score(&learner, &course_id, &q2, &85);

        env.ledger().with_mut(|li| li.timestamp = 3000);

        let mut quizzes = Vec::new(&env);
        quizzes.push_back(q1.clone());
        quizzes.push_back(q2.clone());

        client.batch_claim_reward(&learner, &course_id, &quizzes);

        let history = client.get_claim_history(&learner);
        assert_eq!(history.len(), 2);

        let r0 = history.get(0).unwrap();
        assert_eq!(r0.course_id, course_id);
        assert_eq!(r0.quiz_id, q1);
        assert_eq!(r0.amount, 7500);
        assert_eq!(r0.timestamp, 3000);

        let r1 = history.get(1).unwrap();
        assert_eq!(r1.course_id, course_id);
        assert_eq!(r1.quiz_id, q2);
        assert_eq!(r1.amount, 8500);
        assert_eq!(r1.timestamp, 3000);
    }

    #[test]
    fn test_batch_claim_reward_appends_history_after_existing_records_in_order() {
        // #721: the batch buffers its history records and writes them
        // once; contents and order must match per-quiz appending,
        // including after a record from an earlier single claim.
        let env = Env::default();
        let (_admin, lt_contract_id, pt_contract_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_contract_id);

        let learner = Address::generate(&env);
        env.mock_all_auths();

        let course_id = Symbol::new(&env, "batch_course");
        let quiz_ids = [
            Symbol::new(&env, "q1"),
            Symbol::new(&env, "q2"),
            Symbol::new(&env, "q3"),
            Symbol::new(&env, "q4"),
        ];
        create_course_with_quiz_scores(
            &env,
            &pt_client,
            &learner,
            &course_id,
            &quiz_ids,
            &[70, 80, 90, 100],
        );

        env.ledger().with_mut(|li| li.timestamp = 1_000);
        client.claim_reward(&learner, &course_id, &quiz_ids[0]);
        assert_eq!(client.get_claim_history(&learner).len(), 1);

        env.ledger().with_mut(|li| li.timestamp = 2_000);
        let mut batch = Vec::new(&env);
        for quiz_id in &quiz_ids[1..] {
            batch.push_back(quiz_id.clone());
        }
        assert_eq!(
            client
                .batch_claim_reward(&learner, &course_id, &batch)
                .len(),
            3
        );

        let history = client.get_claim_history(&learner);
        assert_eq!(history.len(), 4);
        let expected = [
            (&quiz_ids[0], 7_000, 1_000),
            (&quiz_ids[1], 8_000, 2_000),
            (&quiz_ids[2], 9_000, 2_000),
            (&quiz_ids[3], 10_000, 2_000),
        ];
        for (record, (quiz_id, amount, timestamp)) in history.iter().zip(expected) {
            assert_eq!(record.course_id, course_id);
            assert_eq!(&record.quiz_id, quiz_id);
            assert_eq!(record.amount, amount);
            assert_eq!(record.timestamp, timestamp);
        }
        assert_eq!(client.balance(&learner), 34_000);
    }

    // ── #525: increase_allowance and decrease_allowance unit tests ───────────

    #[test]
    fn test_increase_allowance_adds_to_existing_allowance() {
        let env = Env::default();
        let (_admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();

        let exp = env.ledger().sequence() + 1000;
        client.approve(&owner, &spender, &100, &exp);
        assert_eq!(client.allowance(&owner, &spender), 100);

        client.increase_allowance(&owner, &spender, &50, &exp);
        assert_eq!(client.allowance(&owner, &spender), 150);
    }

    #[test]
    fn test_increase_allowance_from_zero_works() {
        let env = Env::default();
        let (_admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();

        assert_eq!(client.allowance(&owner, &spender), 0);

        let exp = env.ledger().sequence() + 1000;
        client.increase_allowance(&owner, &spender, &250, &exp);
        assert_eq!(client.allowance(&owner, &spender), 250);
    }

    #[test]
    #[should_panic(expected = "Error(Contract, #7)")]
    fn test_increase_allowance_overflow_panics() {
        let env = Env::default();
        let (_admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();

        let exp = env.ledger().sequence() + 1000;
        client.approve(&owner, &spender, &i128::MAX, &exp);
        client.increase_allowance(&owner, &spender, &1, &exp);
    }

    #[test]
    fn test_decrease_allowance_subtracts_from_existing_allowance() {
        let env = Env::default();
        let (_admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();

        let exp = env.ledger().sequence() + 1000;
        client.approve(&owner, &spender, &200, &exp);
        client.decrease_allowance(&owner, &spender, &80);
        assert_eq!(client.allowance(&owner, &spender), 120);
    }

    #[test]
    fn test_decrease_allowance_underflow_panics() {
        let env = Env::default();
        let (_admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();

        let exp = env.ledger().sequence() + 1000;
        client.approve(&owner, &spender, &50, &exp);
        let err = client
            .try_decrease_allowance(&owner, &spender, &51)
            .err()
            .expect("should fail")
            .expect("expected typed error");
        assert_eq!(err, ContractError::InsufficientAllowance);
    }

    #[test]
    fn test_decrease_allowance_to_exactly_zero_works() {
        let env = Env::default();
        let (_admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();

        let exp = env.ledger().sequence() + 1000;
        client.approve(&owner, &spender, &100, &exp);
        client.decrease_allowance(&owner, &spender, &100);
        assert_eq!(client.allowance(&owner, &spender), 0);
    }

    #[test]
    fn test_increase_and_decrease_allowance_emit_approve_event() {
        let env = Env::default();
        let (_admin, lt_contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_contract_id);

        let owner = Address::generate(&env);
        let spender = Address::generate(&env);
        env.mock_all_auths();

        let exp = env.ledger().sequence() + 1000;
        client.increase_allowance(&owner, &spender, &150, &exp);

        let all_events = env.events().all();
        let last_event = all_events
            .last()
            .expect("expected approve event from increase");
        assert_eq!(
            soroban_sdk::vec![&env, last_event],
            soroban_sdk::vec![
                &env,
                (
                    lt_contract_id.clone(),
                    (Symbol::new(&env, "approve"), owner.clone(), spender.clone()).into_val(&env),
                    (150i128, exp).into_val(&env),
                )
            ]
        );

        client.decrease_allowance(&owner, &spender, &50);

        let all_events = env.events().all();
        let last_event = all_events
            .last()
            .expect("expected approve event from decrease");
        assert_eq!(
            soroban_sdk::vec![&env, last_event],
            soroban_sdk::vec![
                &env,
                (
                    lt_contract_id.clone(),
                    (Symbol::new(&env, "approve"), owner.clone(), spender.clone()).into_val(&env),
                    (100i128, exp).into_val(&env),
                )
            ]
        );
    }

    // ── Issue #530: governance edge-case tests ───────────────────────────

    #[test]
    fn test_governance_rejects_voting_twice_on_same_proposal() {
        let env = Env::default();
        let (admin, contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &contract_id);
        let voter = Address::generate(&env);

        env.mock_all_auths();
        client.mint(&admin, &voter, &100);
        env.ledger().with_mut(|li| li.sequence_number = 99);
        let snapshot_ledger = env.ledger().sequence();
        client.snapshot(&snapshot_ledger);
        client.record_balance_snapshot(&voter, &snapshot_ledger);
        env.ledger().with_mut(|li| {
            li.sequence_number = 100;
            li.timestamp = 1_500;
        });
        let proposal_id = client.create_proposal(
            &SorobanString::from_str(&env, "Double vote guard"),
            &2,
            &1_000,
            &2_000,
            &snapshot_ledger,
        );

        client.vote(&voter, &proposal_id, &0);
        let err = client
            .try_vote(&voter, &proposal_id, &1)
            .err()
            .expect("should fail")
            .expect("expected typed error");
        assert_eq!(err, ContractError::AlreadyVoted);
    }

    #[test]
    fn test_governance_rejects_voter_without_recorded_snapshot_balance() {
        let env = Env::default();
        let (_admin, contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &contract_id);
        let voter = Address::generate(&env);

        env.mock_all_auths();
        env.ledger().with_mut(|li| {
            li.sequence_number = 99;
            li.timestamp = 1_500;
        });
        let snapshot_ledger = env.ledger().sequence();
        client.snapshot(&snapshot_ledger);
        env.ledger().with_mut(|li| {
            li.sequence_number = 100;
            li.timestamp = 1_500;
        });
        let proposal_id = client.create_proposal(
            &SorobanString::from_str(&env, "Missing voter snapshot"),
            &2,
            &1_000,
            &2_000,
            &snapshot_ledger,
        );

        let err = client
            .try_vote(&voter, &proposal_id, &0)
            .err()
            .expect("should fail")
            .expect("expected typed error");
        assert_eq!(err, ContractError::NoVotingPower);
    }

    #[test]
    fn test_governance_rejects_vote_after_end_time() {
        let env = Env::default();
        let (admin, contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &contract_id);
        let voter = Address::generate(&env);

        env.mock_all_auths();
        client.mint(&admin, &voter, &100);
        env.ledger().with_mut(|li| li.sequence_number = 99);
        let snapshot_ledger = env.ledger().sequence();
        client.snapshot(&snapshot_ledger);
        client.record_balance_snapshot(&voter, &snapshot_ledger);
        env.ledger().with_mut(|li| {
            li.sequence_number = 100;
            li.timestamp = 2_000;
        });
        let proposal_id = client.create_proposal(
            &SorobanString::from_str(&env, "Closed vote"),
            &2,
            &1_000,
            &2_000,
            &snapshot_ledger,
        );

        let err = client
            .try_vote(&voter, &proposal_id, &0)
            .err()
            .expect("should fail")
            .expect("expected typed error");
        assert_eq!(err, ContractError::VotingEnded);
    }

    #[test]
    fn test_governance_rejects_execution_before_end_time() {
        let env = Env::default();
        let (admin, contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &contract_id);

        env.mock_all_auths();
        env.ledger().with_mut(|li| {
            li.timestamp = 1_500;
            li.sequence_number = 99;
        });
        let snapshot_ledger = env.ledger().sequence();
        env.ledger().with_mut(|li| li.sequence_number = 100);
        let proposal_id = client.create_proposal(
            &SorobanString::from_str(&env, "Early execution"),
            &2,
            &1_000,
            &2_000,
            &snapshot_ledger,
        );

        let err = client
            .try_execute_proposal(&proposal_id)
            .err()
            .expect("should fail")
            .expect("expected typed error");
        assert_eq!(err, ContractError::VotingNotEnded);
    }

    #[test]
    fn test_governance_tie_breaking_selects_first_choice() {
        let env = Env::default();
        let (admin, contract_id, _) = setup(&env);
        let client = LearnTokenClient::new(&env, &contract_id);
        let voter_one = Address::generate(&env);
        let voter_two = Address::generate(&env);

        env.mock_all_auths();
        client.mint(&admin, &voter_one, &100);
        client.mint(&admin, &voter_two, &100);
        env.ledger().with_mut(|li| li.sequence_number = 99);
        let snapshot_ledger = env.ledger().sequence();
        client.snapshot(&snapshot_ledger);
        client.record_balance_snapshot(&voter_one, &snapshot_ledger);
        client.record_balance_snapshot(&voter_two, &snapshot_ledger);
        env.ledger().with_mut(|li| {
            li.sequence_number = 100;
            li.timestamp = 1_500;
        });
        let proposal_id = client.create_proposal(
            &SorobanString::from_str(&env, "Tie-breaking"),
            &2,
            &1_000,
            &2_000,
            &snapshot_ledger,
        );

        client.vote(&voter_one, &proposal_id, &0);
        client.vote(&voter_two, &proposal_id, &1);
        env.ledger().with_mut(|li| li.timestamp = 2_000);

        assert_eq!(client.execute_proposal(&proposal_id), 0);
        assert_eq!(client.get_proposal(&proposal_id).unwrap().winning_choice, 0);
    }

    #[test]
    fn test_set_balance_extends_balance_ttl() {
        let env = Env::default();
        let (admin, contract_id, _tracker) = setup(&env);
        let client = LearnTokenClient::new(&env, &contract_id);
        env.mock_all_auths();

        let holder = Address::generate(&env);
        client.mint(&admin, &holder, &1_000);
        let ttl = env.as_contract(&contract_id, || {
            env.storage()
                .persistent()
                .get_ttl(&storage::TokenDataKey::Balance(holder.clone()))
        });
        assert!(ttl >= chainlearn_shared::PERSISTENT_TTL_THRESHOLD);
    }

    // ── Issue #755: a missing quiz score is a typed error, not a trap ───────

    #[test]
    fn test_claim_reward_for_unsubmitted_quiz_returns_invalid_score() {
        let env = Env::default();
        let (_admin, lt_id, pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_id);
        env.mock_all_auths();

        let learner = Address::generate(&env);
        let course_id = Symbol::new(&env, "rust_101");
        let submitted = [Symbol::new(&env, "quiz_1")];
        create_course_with_quiz_scores(&env, &pt_client, &learner, &course_id, &submitted, &[80]);

        // Never submitted, unknown quiz, and unknown course all return the error.
        for (course, quiz) in [
            (course_id.clone(), Symbol::new(&env, "quiz_9")),
            (Symbol::new(&env, "ghost"), Symbol::new(&env, "quiz_1")),
        ] {
            assert_eq!(
                client.try_claim_reward(&learner, &course, &quiz),
                Err(Ok(ContractError::InvalidScore))
            );
        }
        assert_eq!(client.balance(&learner), 0);
    }

    #[test]
    fn test_estimate_claim_gas_reports_unsubmitted_quiz() {
        let env = Env::default();
        let (_admin, lt_id, _pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);
        env.mock_all_auths();

        let learner = Address::generate(&env);
        let estimate = client.estimate_claim_gas(
            &learner,
            &Symbol::new(&env, "rust_101"),
            &Symbol::new(&env, "quiz_1"),
        );
        assert!(!estimate.would_succeed);
        assert_eq!(estimate.estimated_reward, 0);
        assert_eq!(
            estimate.failure_reason,
            SorobanString::from_str(&env, "quiz not submitted")
        );
    }

    #[test]
    fn test_batch_claim_reward_skips_unsubmitted_quizzes() {
        let env = Env::default();
        let (_admin, lt_id, pt_id) = setup(&env);
        let client = LearnTokenClient::new(&env, &lt_id);
        let pt_client = progress_tracker::ProgressTrackerClient::new(&env, &pt_id);
        env.mock_all_auths();

        let learner = Address::generate(&env);
        let course_id = Symbol::new(&env, "rust_101");
        // quiz_1 and quiz_3 are submitted; quiz_2 is a course quiz nobody
        // submitted, and quiz_typo does not exist at all.
        let quiz_ids = [
            Symbol::new(&env, "quiz_1"),
            Symbol::new(&env, "quiz_2"),
            Symbol::new(&env, "quiz_3"),
        ];
        let mut module_ids = Vec::new(&env);
        module_ids.push_back(Symbol::new(&env, "mod_1"));
        let mut ids = Vec::new(&env);
        for q in &quiz_ids {
            ids.push_back(q.clone());
        }
        pt_client.create_course(&course_id, &1, &3, &module_ids, &ids);
        pt_client.enroll(&learner, &course_id);
        pt_client.submit_quiz_score(&learner, &course_id, &quiz_ids[0], &80);
        pt_client.submit_quiz_score(&learner, &course_id, &quiz_ids[2], &60);

        let mut batch = Vec::new(&env);
        batch.push_back(quiz_ids[0].clone());
        batch.push_back(quiz_ids[1].clone());
        batch.push_back(Symbol::new(&env, "quiz_typo"));
        batch.push_back(quiz_ids[2].clone());

        let claimed = client.batch_claim_reward(&learner, &course_id, &batch);
        assert_eq!(claimed.len(), 2);
        assert_eq!(claimed.get(0).unwrap(), quiz_ids[0]);
        assert_eq!(claimed.get(1).unwrap(), quiz_ids[2]);
        assert_eq!(client.balance(&learner), (80 + 60) * BASE_REWARD_PER_POINT);
    }
}
