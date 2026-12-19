use chainlearn_shared::{PERSISTENT_TTL_EXTEND_TO, PERSISTENT_TTL_THRESHOLD};
use soroban_sdk::{contracttype, Address, BytesN, Env, IntoVal, String as SorobanString, Symbol, Val, Vec};

/// Role-based access control roles, matching learn-token (#551).
#[contracttype]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum AdminRole {
    Admin,
    Minter,
    Pauser,
}

/// Storage key for a role assignment (#551).
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RoleKey {
    pub address: Address,
    pub role: AdminRole,
}

/// On-chain metadata for a minted credential NFT.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CredentialInfo {
    /// The learner who earned this credential.
    pub learner: Address,
    /// The course identifier.
    pub course_id: Symbol,
    /// The learner's final score (0-100).
    pub score: u32,
    /// Ledger timestamp, in Unix seconds, when the credential was issued.
    ///
    /// Units (#745): `issued_at` is a timestamp, but `expires_at` is a ledger
    /// sequence. The two are not comparable. Changing either type would make
    /// existing stored `CredentialInfo` entries fail to decode, so the units
    /// are documented here rather than converted in place.
    pub issued_at: u64,
    /// Whether the credential has been revoked.
    pub revoked: bool,
    /// URI pointing to off-chain metadata (e.g., IPFS).
    pub metadata_uri: SorobanString,
    /// Expiration as a ledger sequence number (NOT a timestamp), compared with
    /// `env.ledger().sequence()`. The credential is invalid once the current
    /// sequence is greater than this value. 0 = no expiration (#193, #745).
    pub expires_at: u32,
}

/// Counter key for generating unique credential IDs.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CredentialDataKey {
    Admin,
    ProgressTracker,
    CredentialCounter,
    Credential(u64),
    LearnerCredentials(Address),
    CourseCredential(Address, Symbol),
    CourseCredentials(Symbol),
    /// Mirrors `CredentialInfo.revoked` in its own single-bool entry so
    /// `is_credential_valid` can check it without deserializing the full
    /// `CredentialInfo` struct (#109).
    Revoked(u64),
    /// On-chain contract name/version, set on `initialize()` (#107).
    Metadata,
    /// Stores the reason for credential revocation (#194).
    RevocationReason(u64),
    /// Display properties for a credential (#244).
    Display(u64),
    /// Generated certificate URI for learner and course (#223).
    CertificateURI(Address, Symbol),
    /// Emergency pause state (#189).
    Paused,
    /// Running count of persistent storage entries this contract has
    /// written, excluding this counter entry itself (#239).
    StorageSize,
    /// Wasm hash of the code currently installed via `upgrade()`.
    WasmHash,
    /// Number of times `upgrade()` has been called. Starts at 0.
    UpgradeVersion,
    /// In-flight delayed admin transfer, absent when none is pending (#423).
    PendingAdmin,
    /// Configurable admin-transfer delay in seconds, absent until set (#423).
    AdminTransferDelay,
    /// Role assignments per address (#551).
    Role(RoleKey),
    /// Who revoked a credential and when (#749).
    RevocationRecord(u64),
    /// In-flight delayed Admin-role grant, absent when none is pending (#736).
    PendingAdminGrant,
    /// In-flight delayed code upgrade, absent when none is pending (#737).
    PendingUpgrade,
    /// Set when a credential for (learner, course) is revoked. Survives the
    /// removal of the `CourseCredential` dedup key so certificate generation
    /// can still refuse a revoked learner (#741). Cleared on re-mint.
    CourseRevoked(Address, Symbol),
}

/// An admin transfer that has been initiated but not yet accepted (#423).
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingAdminTransfer {
    /// The address the admin role is being transferred to.
    pub new_admin: Address,
    /// Ledger timestamp `transfer_admin` was called.
    pub initiated_at: u64,
    /// Earliest ledger timestamp `accept_admin` may succeed, fixed when the transfer
    /// is initiated (#744). Later changes to the delay do not move it.
    pub ready_at: u64,
}

/// A delayed Admin-role grant (#736). It waits the admin-transfer delay.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingAdminGrant {
    /// The address that will receive the Admin role on finalization.
    pub address: Address,
    /// Ledger timestamp `grant_role` was called with `Admin`.
    pub initiated_at: u64,
}

/// A delayed code upgrade (#737). It waits the admin-transfer delay.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingUpgrade {
    /// The uploaded wasm hash that `upgrade` will install.
    pub wasm_hash: BytesN<32>,
    /// Ledger timestamp `schedule_upgrade` was called.
    pub initiated_at: u64,
}

/// Who revoked a credential and when (#749).
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RevocationRecord {
    /// Ledger timestamp, in seconds, of the revocation.
    pub revoked_at: u64,
    /// The admin that revoked the credential.
    pub revoked_by: Address,
}

/// Maximum credential IDs kept in one learner or course index (#739). Each
/// mint and revoke rewrites the whole index, so it must stay under the ledger
/// entry size limit.
pub const MAX_CREDENTIALS_PER_INDEX: u32 = 1_000;

/// Default delay (in seconds) a pending admin transfer must wait before it can
/// be accepted, matching `learn-token`. 172_800s = 48 hours (#423).
pub const DEFAULT_ADMIN_TRANSFER_DELAY_SECONDS: u64 = 172_800;
/// Smallest configurable admin-transfer delay; zero would defeat the handoff
/// guard, matching `learn-token` (#445, #546).
pub const MIN_ADMIN_TRANSFER_DELAY_SECONDS: u64 = 3_600;
/// Largest configurable admin-transfer delay (30 days). Without a cap a huge value
/// makes `ready_at` saturate to `u64::MAX` and the pending transfer can never be
/// accepted (#744).
pub const MAX_ADMIN_TRANSFER_DELAY_SECONDS: u64 = 2_592_000;

// ── Storage Size Tracking (#239) ─────────────────────────────────────────────
//
// Soroban has no API to enumerate or count a contract's storage entries at
// runtime, so the count is maintained as an ordinary persistent counter,
// kept in sync by routing every persistent write and removal through
// `write_entry`/`remove_entry` below instead of calling
// `env.storage().persistent().set/remove` directly. Both check whether the
// key already exists before mutating, so overwriting an existing key does
// not double-count it, and removing a key that was never set does not
// underflow the counter.

/// Get the current persistent-entry count (#239).
///
/// O(1): reads a single counter entry, never scans storage.
pub fn get_storage_size(env: &Env) -> u64 {
    env.storage()
        .persistent()
        .get(&CredentialDataKey::StorageSize)
        .unwrap_or(0)
}

fn bump_storage_size(env: &Env, delta: i64) {
    let current = get_storage_size(env);
    let next = if delta >= 0 {
        current.saturating_add(delta as u64)
    } else {
        current.saturating_sub((-delta) as u64)
    };
    env.storage()
        .persistent()
        .set(&CredentialDataKey::StorageSize, &next);
    extend_entry_ttl(env, &CredentialDataKey::StorageSize);
}

/// Write `value` to persistent storage at `key`, incrementing
/// [`get_storage_size`] iff `key` did not already exist. Use this (instead
/// of `env.storage().persistent().set` directly) for every persistent write
/// so the counter stays accurate.
pub fn write_entry<K, V>(env: &Env, key: &K, value: &V)
where
    K: IntoVal<Env, Val>,
    V: IntoVal<Env, Val>,
{
    let is_new = !env.storage().persistent().has(key);
    env.storage().persistent().set(key, value);
    extend_entry_ttl(env, key);
    extend_instance_ttl(env);
    if is_new {
        bump_storage_size(env, 1);
    }
}

/// Persistent TTL targets for credential entries (#733). These are the same
/// threshold and extend-to values `learn-token` uses (`chainlearn_shared`):
/// an entry is extended back to `PERSISTENT_TTL_EXTEND_TO` ledgers once its
/// remaining TTL falls below `PERSISTENT_TTL_THRESHOLD`.
///
/// Soroban only extends a persistent entry's TTL through `extend_ttl`, so
/// every persistent write path calls this (via `write_entry`) and the keeper
/// entry points in `lib.rs` (`bump_storage`, `extend_contract_ttl`) call it too.
pub fn extend_entry_ttl<K>(env: &Env, key: &K)
where
    K: IntoVal<Env, Val>,
{
    env.storage()
        .persistent()
        .extend_ttl(key, PERSISTENT_TTL_THRESHOLD, PERSISTENT_TTL_EXTEND_TO);
}

/// Extend the contract instance TTL to the same targets as persistent entries (#733).
pub fn extend_instance_ttl(env: &Env) {
    env.storage()
        .instance()
        .extend_ttl(PERSISTENT_TTL_THRESHOLD, PERSISTENT_TTL_EXTEND_TO);
}

/// Remove `key` from persistent storage, decrementing [`get_storage_size`]
/// iff `key` existed. Use this (instead of
/// `env.storage().persistent().remove` directly) for every persistent
/// removal so the counter stays accurate.
pub fn remove_entry<K>(env: &Env, key: &K)
where
    K: IntoVal<Env, Val>,
{
    let existed = env.storage().persistent().has(key);
    env.storage().persistent().remove(key);
    if existed {
        bump_storage_size(env, -1);
    }
}

// ── Role Management (#551) ───────────────────────────────────────────────────

/// Check if an address has a specific role.
///
/// The primary admin always has all roles. Anyone with `AdminRole::Admin`
/// also has all roles. Otherwise, the Role(RoleKey) persistent entry is checked.
pub fn has_role(env: &Env, address: &Address, role: &AdminRole) -> bool {
    // Backward compatibility: the main admin address has all roles.
    let admin: Address = env
        .storage()
        .persistent()
        .get(&CredentialDataKey::Admin)
        .expect("not initialized");
    if address == &admin {
        return true;
    }

    // Anyone with AdminRole::Admin has all roles.
    if role != &AdminRole::Admin {
        let admin_key = CredentialDataKey::Role(RoleKey {
            address: address.clone(),
            role: AdminRole::Admin,
        });
        if env
            .storage()
            .persistent()
            .get(&admin_key)
            .unwrap_or(false)
        {
            return true;
        }
    }

    let key = CredentialDataKey::Role(RoleKey {
        address: address.clone(),
        role: role.clone(),
    });
    env.storage().persistent().get(&key).unwrap_or(false)
}

/// Grant a role to an address.
pub fn grant_role(env: &Env, address: &Address, role: &AdminRole) {
    let key = CredentialDataKey::Role(RoleKey {
        address: address.clone(),
        role: role.clone(),
    });
    write_entry(env, &key, &true);
}

/// Revoke a role from an address.
pub fn revoke_role(env: &Env, address: &Address, role: &AdminRole) {
    let key = CredentialDataKey::Role(RoleKey {
        address: address.clone(),
        role: role.clone(),
    });
    remove_entry(env, &key);
}

/// Display properties for a credential NFT (#244).
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CredentialDisplay {
    /// URL of the credential image (e.g., IPFS hash).
    pub image_url: Option<Symbol>,
    /// Human-readable description of the credential.
    pub description: Option<Symbol>,
    /// Name of the issuer organization.
    pub issuer_name: Option<Symbol>,
}

/// Combined verification response for a credential (#244).
///
/// `display` holds at most one element rather than being
/// `Option<CredentialDisplay>` (#227 fix): `soroban-sdk` 21.7.7's
/// `#[contracttype]` derive does not implement the `ScVal` (client/spec)
/// conversion for `Option<T>` where `T` is a custom struct -- only for SDK
/// built-ins like `Symbol`. `Option<CredentialDisplay>` as a struct field
/// compiled under a bare `cargo check` (which only exercises the runtime
/// `Val` path) but failed `cargo test`/the generated client with a concrete
/// `E0277` trait-bound error on `TryFrom<&Option<CredentialDisplay>> for
/// ScVal`, confirmed directly against this SDK version -- this was a real,
/// previously-undetected break in the merged #244/#376 code, not a
/// hypothetical. A 0-or-1 `Vec` stands in for the optional wrapper at this
/// one field without weakening the "optional" contract -- every field
/// *inside* `CredentialDisplay` itself is a true `Option<Symbol>`, which
/// does work.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CredentialVerification {
    /// The core credential info.
    pub info: CredentialInfo,
    /// Display properties, if any were set. Empty when none were set;
    /// otherwise holds exactly one element.
    pub display: Vec<CredentialDisplay>,
}

/// Build the empty `display` value for a [`CredentialVerification`] with no
/// display data set.
pub fn no_display(env: &Env) -> Vec<CredentialDisplay> {
    Vec::new(env)
}

/// Wrap a single [`CredentialDisplay`] as the `display` value for a
/// [`CredentialVerification`].
pub fn one_display(env: &Env, display: CredentialDisplay) -> Vec<CredentialDisplay> {
    let mut v = Vec::new(env);
    v.push_back(display);
    v
}
