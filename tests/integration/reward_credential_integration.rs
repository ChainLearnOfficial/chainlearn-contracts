//! Integration tests verifying reward claiming and credential minting
//! can occur in the same session without interference.

mod fixtures;
use fixtures::{setup_chainlearn_env, create_sample_course, complete_full_course};

use learn_token::LearnTokenClient;
use credential_nft::CredentialNftClient;
use progress_tracker::ProgressTrackerClient;
use soroban_sdk::Symbol;

#[test]
fn test_claim_reward_then_mint_credential_no_interference() {
    let env_context = setup_chainlearn_env();
    let env = &env_context.env;
    let admin = &env_context.admin;
    let learner = &env_context.learner;

    let token_client = LearnTokenClient::new(env, &env_context.token_contract_id);
    let credential_client = CredentialNftClient::new(env, &env_context.credential_contract_id);
    let progress_client = ProgressTrackerClient::new(env, &env_context.progress_contract_id);

    env.mock_all_auths();

    // Setup: Create course and complete it
    let course_id = create_sample_course(env, &progress_client);
    complete_full_course(env, learner, &course_id, &progress_client);

    // Verify learner is eligible for both operations
    assert!(progress_client.is_eligible_for_credential(learner, &course_id));

    // Record initial state
    let initial_balance = token_client.balance(learner);
    let initial_supply = token_client.total_supply();
    assert_eq!(initial_balance, 0);
    assert_eq!(initial_supply, 0);

    // Step 1: Claim rewards for both quizzes
    token_client.claim_reward(learner, &course_id, &Symbol::new(env, "quiz_midterm"));
    let balance_after_first = token_client.balance(learner);
    let supply_after_first = token_client.total_supply();
    // Quiz midterm score: 85 * 100 = 8500
    assert_eq!(balance_after_first, 8500);
    assert_eq!(supply_after_first, 8500);

    token_client.claim_reward(learner, &course_id, &Symbol::new(env, "quiz_final"));
    let balance_after_second = token_client.balance(learner);
    let supply_after_second = token_client.total_supply();
    // Quiz final score: 75 * 100 = 7500, Total: 8500 + 7500 = 16000
    assert_eq!(balance_after_second, 16000);
    assert_eq!(supply_after_second, 16000);

    // Step 2: Mint credential after claiming rewards
    let course_score = progress_client.get_course_score(learner, &course_id);
    let cred_id = credential_client.mint_credential(
        admin,
        learner,
        &course_id,
        &course_score,
        &Symbol::new(env, "ipfs_QmCredentialAfterReward"),
    );

    // Verify credential was minted successfully
    let info = credential_client.verify_credential(&cred_id);
    assert_eq!(info.learner, *learner);
    assert_eq!(info.course_id, course_id);
    assert_eq!(info.score, 80); // Average of 85 and 75
    assert!(!info.revoked);
    assert_eq!(credential_client.get_credential_count(learner), 1);

    // Verify token state remains consistent - no interference
    assert_eq!(token_client.balance(learner), 16000);
    assert_eq!(token_client.total_supply(), 16000);
}

#[test]
fn test_mint_credential_then_claim_reward_no_interference() {
    let env_context = setup_chainlearn_env();
    let env = &env_context.env;
    let admin = &env_context.admin;
    let learner = &env_context.learner;

    let token_client = LearnTokenClient::new(env, &env_context.token_contract_id);
    let credential_client = CredentialNftClient::new(env, &env_context.credential_contract_id);
    let progress_client = ProgressTrackerClient::new(env, &env_context.progress_contract_id);

    env.mock_all_auths();

    // Setup: Create course and complete it
    let course_id = create_sample_course(env, &progress_client);
    complete_full_course(env, learner, &course_id, &progress_client);

    // Verify learner is eligible for both operations
    assert!(progress_client.is_eligible_for_credential(learner, &course_id));

    // Record initial state
    let initial_balance = token_client.balance(learner);
    let initial_supply = token_client.total_supply();
    let initial_cred_count = credential_client.get_credential_count(learner);
    assert_eq!(initial_balance, 0);
    assert_eq!(initial_supply, 0);
    assert_eq!(initial_cred_count, 0);

    // Step 1: Mint credential first
    let course_score = progress_client.get_course_score(learner, &course_id);
    let cred_id = credential_client.mint_credential(
        admin,
        learner,
        &course_id,
        &course_score,
        &Symbol::new(env, "ipfs_QmCredentialBeforeReward"),
    );

    // Verify credential was minted successfully
    let info = credential_client.verify_credential(&cred_id);
    assert_eq!(info.learner, *learner);
    assert_eq!(info.score, 80); // Average of 85 and 75
    assert_eq!(credential_client.get_credential_count(learner), 1);

    // Step 2: Claim rewards after minting credential
    token_client.claim_reward(learner, &course_id, &Symbol::new(env, "quiz_midterm"));
    let balance_after_first = token_client.balance(learner);
    let supply_after_first = token_client.total_supply();
    // Quiz midterm score: 85 * 100 = 8500
    assert_eq!(balance_after_first, 8500);
    assert_eq!(supply_after_first, 8500);

    token_client.claim_reward(learner, &course_id, &Symbol::new(env, "quiz_final"));
    let balance_after_second = token_client.balance(learner);
    let supply_after_second = token_client.total_supply();
    // Quiz final score: 75 * 100 = 7500, Total: 8500 + 7500 = 16000
    assert_eq!(balance_after_second, 16000);
    assert_eq!(supply_after_second, 16000);

    // Verify credential state remains consistent - no interference
    let info_after = credential_client.verify_credential(&cred_id);
    assert_eq!(info_after, info); // Credential unchanged
    assert_eq!(credential_client.get_credential_count(learner), 1);
}

#[test]
fn test_interleaved_operations_in_same_session_supply_consistency() {
    let env_context = setup_chainlearn_env();
    let env = &env_context.env;
    let admin = &env_context.admin;
    let learner = &env_context.learner;

    let token_client = LearnTokenClient::new(env, &env_context.token_contract_id);
    let credential_client = CredentialNftClient::new(env, &env_context.credential_contract_id);
    let progress_client = ProgressTrackerClient::new(env, &env_context.progress_contract_id);

    env.mock_all_auths();

    // Setup: Create course and complete it
    let course_id = create_sample_course(env, &progress_client);
    complete_full_course(env, learner, &course_id, &progress_client);

    // Record initial state
    let initial_balance = token_client.balance(learner);
    let initial_supply = token_client.total_supply();
    let initial_cred_count = credential_client.get_credential_count(learner);
    assert_eq!(initial_balance, 0);
    assert_eq!(initial_supply, 0);
    assert_eq!(initial_cred_count, 0);

    // Operation 1: Claim first quiz reward
    token_client.claim_reward(learner, &course_id, &Symbol::new(env, "quiz_midterm"));
    assert_eq!(token_client.balance(learner), 8500);
    assert_eq!(token_client.total_supply(), 8500);

    // Operation 2: Mint credential (interleaved with reward claims)
    let course_score = progress_client.get_course_score(learner, &course_id);
    let cred_id = credential_client.mint_credential(
        admin,
        learner,
        &course_id,
        &course_score,
        &Symbol::new(env, "ipfs_QmInterleavedOps"),
    );
    
    // Verify credential minting didn't affect token state
    assert_eq!(token_client.balance(learner), 8500);
    assert_eq!(token_client.total_supply(), 8500);
    assert_eq!(credential_client.get_credential_count(learner), 1);

    // Operation 3: Claim second quiz reward
    token_client.claim_reward(learner, &course_id, &Symbol::new(env, "quiz_final"));
    assert_eq!(token_client.balance(learner), 16000);
    assert_eq!(token_client.total_supply(), 16000);

    // Final verification: Both systems are in consistent state
    // Token system
    assert_eq!(token_client.balance(learner), 16000);
    assert_eq!(token_client.total_supply(), 16000);
    
    // Credential system
    let info = credential_client.verify_credential(&cred_id);
    assert_eq!(info.learner, *learner);
    assert_eq!(info.course_id, course_id);
    assert_eq!(info.score, 80);
    assert!(!info.revoked);
    assert_eq!(credential_client.get_credential_count(learner), 1);
    
    // Progress tracker state remains consistent
    assert!(progress_client.is_eligible_for_credential(learner, &course_id));
    assert_eq!(progress_client.get_course_score(learner, &course_id), 80);
}
