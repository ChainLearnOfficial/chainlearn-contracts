use chainlearn_shared::MAX_CREDENTIALS_PAGE_SIZE;
use soroban_sdk::{Address, Env, Symbol, Vec};

use crate::metadata::{
    no_display, one_display, CredentialDataKey, CredentialDisplay, CredentialInfo,
    CredentialVerification,
};
use crate::ContractError;

/// Read the full list of credential IDs owned by a learner.
fn learner_credentials(env: &Env, learner: &Address) -> Vec<u64> {
    env.storage()
        .persistent()
        .get(&CredentialDataKey::LearnerCredentials(learner.clone()))
        .unwrap_or(Vec::new(env))
}

/// Verify a credential by its ID and return its full info.
///
/// # Arguments
/// * `env` - Soroban environment
/// * `credential_id` - The unique credential identifier
///
/// # Returns
/// The `CredentialInfo` for the given credential.
///
/// # Panics
/// If the credential does not exist.
pub fn verify_credential(env: &Env, credential_id: u64) -> CredentialInfo {
    env.storage()
        .persistent()
        .get(&CredentialDataKey::Credential(credential_id))
        .expect("credential not found")
}

/// Verify a credential and return its full info along with optional display properties (#244).
///
/// # Arguments
/// * `env` - Soroban environment
/// * `credential_id` - The unique credential identifier
///
/// # Returns
/// A `CredentialVerification` containing the credential info and optional display properties.
///
/// # Panics
/// If the credential does not exist.
pub fn verify_credential_with_display(env: &Env, credential_id: u64) -> CredentialVerification {
    let info: CredentialInfo = env
        .storage()
        .persistent()
        .get(&CredentialDataKey::Credential(credential_id))
        .expect("credential not found");
    let stored: Option<CredentialDisplay> = env
        .storage()
        .persistent()
        .get(&CredentialDataKey::Display(credential_id));
    let display = match stored {
        Some(d) => one_display(env, d),
        None => no_display(env),
    };
    CredentialVerification { info, display }
}

/// Get a page of credential IDs belonging to a learner.
///
/// Responses are bounded: a learner with thousands of credentials is read one
/// page at a time instead of in a single unbounded response (#102). Use
/// [`get_credential_count`] to discover how many pages there are.
///
/// # Arguments
/// * `env` - Soroban environment
/// * `learner` - The learner address
/// * `start` - Zero-based index of the first credential to return
/// * `limit` - Maximum number of credential IDs to return
///
/// # Returns
/// A vector of at most `limit` credential IDs, empty once `start` is past the
/// end of the learner's credential list.
///
/// # Panics
/// * If `limit` is zero
/// * If `limit` exceeds `MAX_CREDENTIALS_PAGE_SIZE`
pub fn get_credentials_for(env: &Env, learner: &Address, start: u32, limit: u32) -> Vec<u64> {
    if limit == 0 {
        panic!("limit must be greater than zero");
    }
    if limit > MAX_CREDENTIALS_PAGE_SIZE {
        panic!(
            "limit {} exceeds maximum page size {}",
            limit, MAX_CREDENTIALS_PAGE_SIZE
        );
    }

    let credentials = learner_credentials(env, learner);
    let total = credentials.len();
    if start >= total {
        return Vec::new(env);
    }

    // `start < total` here, so the end of the page is clamped to the list length.
    let end = start.saturating_add(limit).min(total);
    credentials.slice(start..end)
}

/// Count the credentials belonging to a learner.
///
/// # Arguments
/// * `env` - Soroban environment
/// * `learner` - The learner address
///
/// # Returns
/// The number of active (non-revoked) credentials the learner holds.
///
/// Revoked credentials are pruned from the learner index (#104), so they are
/// not counted here. Lifetime issuance is `get_total_credentials_count`, and
/// the revoked IDs are discoverable through `credential_revoked` events (#742).
pub fn get_credential_count(env: &Env, learner: &Address) -> u32 {
    learner_credentials(env, learner).len()
}

/// Check whether a credential is valid (exists, not revoked, and not expired).
///
/// Existence is checked with `has()`, the revoked flag is read from its
/// own single-bool entry, and expiration is checked against the current
/// ledger height (#193).
///
/// # Arguments
/// * `env` - Soroban environment
/// * `credential_id` - The unique credential identifier
///
/// # Returns
/// `true` if the credential exists, is not revoked, and has not expired.
pub fn is_credential_valid(env: &Env, credential_id: u64) -> bool {
    if !env
        .storage()
        .persistent()
        .has(&CredentialDataKey::Credential(credential_id))
    {
        return false;
    }
    if env
        .storage()
        .persistent()
        .get::<CredentialDataKey, bool>(&CredentialDataKey::Revoked(credential_id))
        .unwrap_or(false)
    {
        return false;
    }
    // Check expiration (#193)
    let info: CredentialInfo = env
        .storage()
        .persistent()
        .get(&CredentialDataKey::Credential(credential_id))
        .expect("credential not found");
    if info.expires_at > 0 && env.ledger().sequence() > info.expires_at {
        return false;
    }
    true
}

/// Shared revocation path for [`revoke_credential`] and
/// [`revoke_credential_with_reason`]: authorizes the admin, marks the
/// credential revoked and prunes it from the learner and course indexes.
///
/// Kept as a single non-inlined helper so both entry points share one copy
/// of this logic in the compiled WASM instead of duplicating it.
#[inline(never)]
fn revoke_and_prune(env: &Env, credential_id: u64) -> Result<(Address, CredentialInfo), ContractError> {
    let admin: Address = env
        .storage()
        .persistent()
        .get(&CredentialDataKey::Admin)
        .expect("not initialized");
    admin.require_auth();

    let mut info: CredentialInfo = env
        .storage()
        .persistent()
        .get(&CredentialDataKey::Credential(credential_id))
        .ok_or(ContractError::NotFound)?;

    if info.revoked {
        return Err(ContractError::AlreadyRevoked); // already revoked
    }

    info.revoked = true;
    crate::metadata::write_entry(env, &CredentialDataKey::Credential(credential_id), &info);
    // Kept in sync with `info.revoked` so `is_credential_valid` can check
    // revocation without deserializing the full `CredentialInfo` (#109).
    crate::metadata::write_entry(env, &CredentialDataKey::Revoked(credential_id), &true);
    // Revocation attribution (#749): when and by whom.
    crate::metadata::write_entry(
        env,
        &CredentialDataKey::RevocationRecord(credential_id),
        &crate::metadata::RevocationRecord {
            revoked_at: env.ledger().timestamp(),
            revoked_by: admin.clone(),
        },
    );

    // Remember the revocation per (learner, course). The CourseCredential
    // dedup key is removed below, so without this marker generate_certificate
    // would fall back to tracker eligibility and could still certify a revoked
    // learner (#741). Cleared again when a new credential is minted (mint.rs).
    crate::metadata::write_entry(
        env,
        &CredentialDataKey::CourseRevoked(info.learner.clone(), info.course_id.clone()),
        &true,
    );

    // #104 — prune from learner's credential list and course credential index
    remove_id_from_list(
        env,
        &CredentialDataKey::LearnerCredentials(info.learner.clone()),
        credential_id,
    );
    remove_id_from_list(
        env,
        &CredentialDataKey::CourseCredentials(info.course_id.clone()),
        credential_id,
    );
    env.storage()
        .persistent()
        .remove(&CredentialDataKey::CourseCredential(
            info.learner.clone(),
            info.course_id.clone(),
        ));

    Ok((admin, info))
}

/// Remove `credential_id` from the `Vec<u64>` stored under `key`, writing the
/// list back only if the ID was present. Uses the host-side
/// `first_index_of` lookup rather than iterating element by element in WASM.
fn remove_id_from_list(env: &Env, key: &CredentialDataKey, credential_id: u64) {
    let mut list: Vec<u64> = env.storage().persistent().get(key).unwrap_or(Vec::new(env));
    if let Some(pos) = list.first_index_of(credential_id) {
        list.remove(pos);
        // Drop the key once its last ID is pruned, so emptied indexes do not
        // keep taking storage and rent (#739).
        if list.is_empty() {
            crate::metadata::remove_entry(env, key);
        } else {
            crate::metadata::write_entry(env, key, &list);
        }
    }
}

/// Revoke a credential. Admin only.
///
/// # Arguments
/// * `env` - Soroban environment
/// * `credential_id` - The credential to revoke
///
/// On revocation the credential ID is pruned from both the learner's
/// credential list and the course's credential index (#104). This keeps
/// those lists free of stale revoked entries.
pub fn revoke_credential(env: &Env, credential_id: u64) -> Result<(), ContractError> {
    let (admin, info) = revoke_and_prune(env, credential_id)?;
    crate::events::credential_revoked(
        env,
        &info.learner,
        &info.course_id,
        credential_id,
        &admin,
    );
    Ok(())
}

/// Revoke a credential with a reason. Admin only (#194).
///
/// # Arguments
/// * `env` - Soroban environment
/// * `credential_id` - The credential to revoke
/// * `reason` - The reason for revocation
pub fn revoke_credential_with_reason(env: &Env, credential_id: u64, reason: Symbol) -> Result<(), ContractError> {
    // An empty reason would be stored as if it were a real one (#749).
    if reason == Symbol::new(env, "") {
        return Err(ContractError::InvalidReason);
    }
    let (admin, info) = revoke_and_prune(env, credential_id)?;
    crate::metadata::write_entry(
        env,
        &CredentialDataKey::RevocationReason(credential_id),
        &reason,
    );

    crate::events::credential_revoked_with_reason(
        env,
        &info.learner,
        &info.course_id,
        credential_id,
        &admin,
        &reason,
    );
    Ok(())
}

/// Get the reason a credential was revoked (#194).
///
/// # Arguments
/// * `env` - Soroban environment
/// * `credential_id` - The credential to query
///
/// # Returns
/// The revocation reason. `None` means either the credential was never revoked
/// or it was revoked without a reason. Use [`get_revocation_info`] to tell them apart.
pub fn get_revocation_reason(env: &Env, credential_id: u64) -> Option<Symbol> {
    env.storage()
        .persistent()
        .get(&CredentialDataKey::RevocationReason(credential_id))
}

/// Who revoked a credential and when (#749). `None` if it was never revoked.
pub fn get_revocation_info(env: &Env, credential_id: u64) -> Option<crate::metadata::RevocationRecord> {
    env.storage()
        .persistent()
        .get(&CredentialDataKey::RevocationRecord(credential_id))
}

/// Renew a credential's expiration (#193). Admin only.
///
/// # Arguments
/// * `env` - Soroban environment
/// * `credential_id` - The credential to renew
/// * `new_expiry` - The new expiration ledger height (0 = no expiration)
pub fn renew_credential(env: &Env, credential_id: u64, new_expiry: u32) -> Result<(), ContractError> {
    let admin: Address = env
        .storage()
        .persistent()
        .get(&CredentialDataKey::Admin)
        .expect("not initialized");
    admin.require_auth();

    let mut info: CredentialInfo = env
        .storage()
        .persistent()
        .get(&CredentialDataKey::Credential(credential_id))
        .ok_or(ContractError::NotFound)?;

    if info.revoked {
        return Err(ContractError::CredentialRevoked); // cannot renew revoked credential
    }
    if new_expiry != 0 && new_expiry <= env.ledger().sequence() {
        return Err(ContractError::InvalidExpiry);
    }

    info.expires_at = new_expiry;
    crate::metadata::write_entry(env, &CredentialDataKey::Credential(credential_id), &info);

    crate::events::credential_renewed(env, &admin, credential_id, new_expiry);
    Ok(())
}
