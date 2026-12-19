use soroban_sdk::{Address, BytesN, Env, Symbol};

// ── Event Indexing Convention (#200) ─────────────────────────────────────────
//
// Every event below puts its event-name `Symbol` in `topics[0]` (unchanged
// from before this change — any indexer already filtering on that symbol
// keeps working), then indexes the field(s) an indexer is most likely to
// filter by (an owner/learner/course address or id) as additional topic
// slots. Soroban's `getEvents` RPC filters match topics positionally with
// server-side indexing, but never inspects the `data` payload, so any field
// only present in `data` requires a full scan-and-decode of every event of
// that type to query by it. Before this change every event here used a
// single-symbol topic and pushed all addresses/ids into `data`, so "every
// transfer touching address X" or "every reward claimed for course Y"
// required exactly that full scan.
//
// Ordering is kept consistent across related events so a client doesn't
// need per-event-type logic to find "the counterparty address topic": the
// primary actor (`from`/`owner`/`learner`) is always topics[1], and the
// secondary party (`to`/`spender`/`course_id`) is always topics[2] where one
// exists.

/// Emitted when a learner claims a reward for completing a quiz.
///
/// Topics: ["reward", learner, course_id] — indexed so "every reward claimed
/// by learner X" or "every reward claimed for course Y" can be queried
/// server-side instead of scanning every reward_claimed event's payload.
/// Data: (quiz_id, score, reward_amount)
pub fn reward_claimed(
    env: &Env,
    learner: &Address,
    quiz_id: &Symbol,
    score: u32,
    reward_amount: i128,
    course_id: &Symbol,
) {
    let topics = (
        Symbol::new(env, "reward"),
        learner.clone(),
        course_id.clone(),
    );
    env.events()
        .publish(topics, (quiz_id, score, reward_amount));
}

/// Emitted when tokens are transferred directly.
///
/// Topics: ["transfer", from, to] — matches the SEP-41 reference token
/// convention, so "every transfer touching address X" is a server-side
/// topic filter rather than a full scan.
/// Data: (amount,)
pub fn transfer(env: &Env, from: &Address, to: &Address, amount: i128) {
    let topics = (Symbol::new(env, "transfer"), from.clone(), to.clone());
    env.events().publish(topics, (amount,));
}

/// Emitted when tokens are transferred on behalf of another address (delegated).
///
/// Topics: ["transfer_from", from, to] — `from`/`to` occupy the same topic
/// positions as the plain `transfer` event, so a query for "everything that
/// moved address X's tokens" can filter on one topic shape across both event
/// kinds. `spender` (who was delegated, rather than whose funds moved) stays
/// in `data`.
/// Data: (spender, amount)
pub fn transfer_from(env: &Env, spender: &Address, from: &Address, to: &Address, amount: i128) {
    let topics = (Symbol::new(env, "transfer_from"), from.clone(), to.clone());
    env.events().publish(topics, (spender, amount));
}

/// Emitted when tokens are burned by their owner.
///
/// Topics: ["burn", from] — `from` in the same topic slot `transfer`/
/// `transfer_from` use for the balance-reducing party.
/// Data: (amount,)
pub fn burn(env: &Env, from: &Address, amount: i128) {
    let topics = (Symbol::new(env, "burn"), from.clone());
    env.events().publish(topics, (amount,));
}

/// Emitted when tokens are burned by an approved spender (delegated).
///
/// Topics: ["burn_from", from] — same topic position as `burn`, so "every
/// burn affecting address X" is one filter shape regardless of who
/// triggered it. `spender` stays in `data`.
/// Data: (spender, amount)
pub fn burn_from(env: &Env, spender: &Address, from: &Address, amount: i128) {
    let topics = (Symbol::new(env, "burn_from"), from.clone());
    env.events().publish(topics, (spender, amount));
}

/// Emitted when tokens are minted.
///
/// Topics: ["mint", to] — indexed so "every mint to address X" doesn't
/// require scanning every mint event.
/// Data: (amount,)
pub fn mint(env: &Env, to: &Address, amount: i128) {
    let topics = (Symbol::new(env, "mint"), to.clone());
    env.events().publish(topics, (amount,));
}

/// Emitted when an allowance is set.
///
/// Topics: ["approve", owner, spender] — both parties of an approval are
/// frequently queried together ("what did X approve", "what can Y spend"),
/// so both are indexed.
/// Data: (amount, expiration_ledger)
pub fn approve(
    env: &Env,
    owner: &Address,
    spender: &Address,
    amount: i128,
    expiration_ledger: u32,
) {
    let topics = (Symbol::new(env, "approve"), owner.clone(), spender.clone());
    env.events().publish(topics, (amount, expiration_ledger));
}

/// Emitted when the progress-tracker address is updated (#75).
///
/// Topics: ["progress"] — a rare, admin-only, singleton-config event; there
/// is no per-address query pattern to index.
/// Data: (new_address,)
pub fn progress_tracker_updated(env: &Env, new_address: &Address) {
    let topics = (Symbol::new(env, "progress"),);
    env.events().publish(topics, (new_address,));
}

/// Emitted when an allowance expires or is accessed after expiration.
///
/// Topics: ["allowance_expired", owner, spender] — same indexed pair as
/// `approve`, so an indexer can correlate an allowance's creation and its
/// expiry with one topic shape.
/// Data: (expiration_ledger,)
pub fn allowance_expired(env: &Env, owner: &Address, spender: &Address, expiration_ledger: u32) {
    let topics = (
        Symbol::new(env, "allowance_expired"),
        owner.clone(),
        spender.clone(),
    );
    env.events().publish(topics, (expiration_ledger,));
}

/// Emitted when the transfer restriction is updated (#191).
///
/// Topics: ["restriction_updated"] — a rare, admin-only, contract-wide
/// config event; there is no per-address query pattern to index.
/// Data: (restriction,)
pub fn restriction_updated(env: &Env, restriction: &super::storage::TransferRestriction) {
    let topics = (Symbol::new(env, "restriction_updated"),);
    env.events().publish(topics, (restriction.clone(),));
}

/// Emitted when an admin stages a delayed whitelist-only restriction (#447).
pub fn restriction_proposed(
    env: &Env,
    restriction: &super::storage::TransferRestriction,
    initiated_at: u64,
    effective_at: u64,
) {
    let topics = (Symbol::new(env, "restriction_proposed"),);
    env.events()
        .publish(topics, (restriction.clone(), initiated_at, effective_at));
}

/// Emitted when a staged transfer restriction is cancelled before it activates (#724).
///
/// Topics: ["restriction_cancelled"] — admin-only, contract-wide; no
/// per-address query pattern to index.
/// Data: (restriction,) — the cancelled restriction, mirroring `restriction_proposed`.
pub fn restriction_cancelled(env: &Env, restriction: &super::storage::TransferRestriction) {
    let topics = (Symbol::new(env, "restriction_cancelled"),);
    env.events().publish(topics, (restriction.clone(),));
}

/// Emitted when an admin records a balance snapshot for an address (#724).
///
/// Topics: ["balance_snapshot_recorded", address] — indexed so "snapshots that
/// include address X" is a topic filter instead of a scan.
/// Data: (ledger_height, balance)
pub fn balance_snapshot_recorded(env: &Env, address: &Address, ledger_height: u32, balance: i128) {
    let topics = (Symbol::new(env, "balance_snapshot_recorded"), address.clone());
    env.events().publish(topics, (ledger_height, balance));
}

/// Emitted when an address is added to or removed from the whitelist (#191).
///
/// Topics: ["whitelist_updated", address] — indexed so "is/was address X
/// whitelisted" is a topic filter instead of a scan.
/// Data: (added,)
pub fn whitelist_updated(env: &Env, address: &Address, added: bool) {
    let topics = (Symbol::new(env, "whitelist_updated"), address.clone());
    env.events().publish(topics, (added,));
}

/// Emitted when a token snapshot is created (#192).
///
/// Topics: ["snapshot_created"] — a contract-wide event with no per-address
/// dimension to index.
/// Data: (ledger_height,)
pub fn snapshot_created(env: &Env, ledger_height: u32) {
    let topics = (Symbol::new(env, "snapshot_created"),);
    env.events().publish(topics, (ledger_height,));
}

/// Emitted when the contract's wasm code is upgraded (#198).
///
/// Topics: ["upgraded"] — a rare, admin-only, contract-wide event; there is
/// no per-address query pattern to index.
/// Data: (new_wasm_hash, upgrade_version)
pub fn upgraded(env: &Env, new_wasm_hash: &BytesN<32>, upgrade_version: u32) {
    let topics = (Symbol::new(env, "upgraded"),);
    env.events()
        .publish(topics, (new_wasm_hash.clone(), upgrade_version));
}

/// Emitted when an admin role is granted (#190).
///
/// Topics: ["role_granted", address]
/// Data: (role,)
pub fn role_granted(env: &Env, address: &Address, role: &super::storage::AdminRole) {
    let topics = (Symbol::new(env, "role_granted"), address.clone());
    let role_str = match role {
        super::storage::AdminRole::Admin => "Admin",
        super::storage::AdminRole::Minter => "Minter",
        super::storage::AdminRole::Pauser => "Pauser",
    };
    env.events().publish(topics, (Symbol::new(env, role_str),));
}

/// Emitted when an admin role is revoked (#190).
///
/// Topics: ["role_revoked", address]
/// Data: (role,)
pub fn role_revoked(env: &Env, address: &Address, role: &super::storage::AdminRole) {
    let topics = (Symbol::new(env, "role_revoked"), address.clone());
    let role_str = match role {
        super::storage::AdminRole::Admin => "Admin",
        super::storage::AdminRole::Minter => "Minter",
        super::storage::AdminRole::Pauser => "Pauser",
    };
    env.events().publish(topics, (Symbol::new(env, role_str),));
}

/// Emitted when the contract is paused by an admin (#238).
///
/// Topics: ["paused"]
/// Data: (admin, timestamp)
pub fn paused(env: &Env, admin: &Address, timestamp: u64) {
    let topics = (Symbol::new(env, "paused"),);
    env.events().publish(topics, (admin, timestamp));
}

/// Emitted when the contract is unpaused by an admin (#238).
///
/// Topics: ["unpaused"]
/// Data: (admin, timestamp)
pub fn unpaused(env: &Env, admin: &Address, timestamp: u64) {
    let topics = (Symbol::new(env, "unpaused"),);
    env.events().publish(topics, (admin, timestamp));
}

/// Emitted when a vesting schedule is created (#225).
///
/// Topics: ["vesting_created", beneficiary]
/// Data: (total_amount, cliff_timestamp, duration_seconds)
pub fn vesting_created(
    env: &Env,
    beneficiary: &Address,
    total_amount: i128,
    cliff_timestamp: u64,
    duration_seconds: u64,
) {
    let topics = (Symbol::new(env, "vesting_created"), beneficiary.clone());
    env.events()
        .publish(topics, (total_amount, cliff_timestamp, duration_seconds));
}

/// Emitted when vested tokens are claimed (#225).
///
/// Topics: ["vesting_claimed", beneficiary]
/// Data: (claimed_amount, total_claimed)
pub fn vesting_claimed(
    env: &Env,
    beneficiary: &Address,
    claimed_amount: i128,
    total_claimed: i128,
) {
    let topics = (Symbol::new(env, "vesting_claimed"), beneficiary.clone());
    env.events()
        .publish(topics, (claimed_amount, total_claimed));
}

/// Emitted when an admin cancels a vesting schedule (#729).
///
/// Topics: ["vesting_cancelled", beneficiary]
/// Data: (forfeited_amount, vested_amount)
pub fn vesting_cancelled(
    env: &Env,
    beneficiary: &Address,
    forfeited_amount: i128,
    vested_amount: i128,
) {
    let topics = (Symbol::new(env, "vesting_cancelled"), beneficiary.clone());
    env.events()
        .publish(topics, (forfeited_amount, vested_amount));
}

/// Emitted when a governance proposal is created (#226).
///
/// Topics: ["proposal_created"]
/// Data: (proposal_id, start_time, end_time)
pub fn proposal_created(env: &Env, proposal_id: u64, start_time: u64, end_time: u64) {
    let topics = (Symbol::new(env, "proposal_created"), proposal_id);
    env.events().publish(topics, (start_time, end_time));
}

/// Emitted when a vote is cast on a proposal (#226).
///
/// Topics: ["vote_cast", voter]
/// Data: (proposal_id, choice, voting_power)
pub fn vote_cast(env: &Env, proposal_id: u64, voter: &Address, choice: u32, voting_power: i128) {
    let topics = (Symbol::new(env, "vote_cast"), proposal_id, voter.clone());
    env.events().publish(topics, (choice, voting_power));
}

/// Emitted when a governance proposal is executed (#226).
///
/// Topics: ["proposal_executed"]
/// Data: (proposal_id, winning_choice, winning_votes)
pub fn proposal_executed(env: &Env, proposal_id: u64, winning_choice: u32, winning_votes: i128) {
    let topics = (Symbol::new(env, "proposal_executed"), proposal_id);
    env.events()
        .publish(topics, (winning_choice, winning_votes));
}

/// Emitted when the maximum supply cap is updated.
///
/// Topics: ["max_supply_updated"] — admin config event.
/// Data: (old_max_supply, new_max_supply)
pub fn max_supply_updated(env: &Env, old_max_supply: i128, new_max_supply: i128) {
    let topics = (Symbol::new(env, "max_supply_updated"),);
    env.events()
        .publish(topics, (old_max_supply, new_max_supply));
}

/// Emitted when an admin transfer is initiated (#241).
///
/// Topics: ["admin_transfer_initiated", new_admin] — indexed by the
/// candidate address so "is address X a pending admin anywhere" is a topic
/// filter instead of a scan.
/// Data: (current_admin, initiated_at, accept_after)
pub fn admin_transfer_initiated(
    env: &Env,
    current_admin: &Address,
    new_admin: &Address,
    initiated_at: u64,
    accept_after: u64,
) {
    let topics = (
        Symbol::new(env, "admin_transfer_initiated"),
        new_admin.clone(),
    );
    env.events()
        .publish(topics, (current_admin.clone(), initiated_at, accept_after));
}

/// Emitted when a pending admin transfer is accepted and takes effect (#241).
///
/// Topics: ["admin_transfer_accepted", new_admin]
/// Data: (previous_admin,)
pub fn admin_transfer_accepted(env: &Env, previous_admin: &Address, new_admin: &Address) {
    let topics = (
        Symbol::new(env, "admin_transfer_accepted"),
        new_admin.clone(),
    );
    env.events().publish(topics, (previous_admin.clone(),));
}

/// Emitted when a pending admin transfer is cancelled before acceptance (#241).
///
/// Topics: ["admin_transfer_cancelled", new_admin] — same topic slot as the
/// other two admin-transfer events, so a client can correlate the lifecycle
/// of one candidate transfer with a single topic filter.
/// Data: (current_admin,)
pub fn admin_transfer_cancelled(env: &Env, current_admin: &Address, new_admin: &Address) {
    let topics = (
        Symbol::new(env, "admin_transfer_cancelled"),
        new_admin.clone(),
    );
    env.events().publish(topics, (current_admin.clone(),));
}

/// Emitted when the configurable admin-transfer delay is updated (#241).
///
/// Topics: ["admin_transfer_delay_updated"] — a rare, admin-only,
/// contract-wide config event; there is no per-address query pattern to index.
/// Data: (old_delay_seconds, new_delay_seconds)
pub fn admin_transfer_delay_updated(env: &Env, old_delay_seconds: u64, new_delay_seconds: u64) {
    let topics = (Symbol::new(env, "admin_transfer_delay_updated"),);
    env.events()
        .publish(topics, (old_delay_seconds, new_delay_seconds));
}

/// Emitted when old snapshot entries are pruned.
///
/// Topics: ["snapshots_pruned"]
/// Data: (older_than_ledger, removed_count)
pub fn snapshots_pruned(env: &Env, older_than_ledger: u32, removed_count: u32) {
    let topics = (Symbol::new(env, "snapshots_pruned"),);
    env.events()
        .publish(topics, (older_than_ledger, removed_count));
}
