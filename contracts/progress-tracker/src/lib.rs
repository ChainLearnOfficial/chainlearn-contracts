#![no_std]

mod events;
mod rewards;
pub mod types;

use chainlearn_shared::ContractMetadata;
use soroban_sdk::{
    contract, contracterror, contractimpl, panic_with_error, Address, Bytes, BytesN, Env, Symbol,
    Vec,
};
pub use types::{
    Achievement, AchievementType, AdminRole, Course, LearnerStats, ProgressExport, ProgressInfo,
    ProgressTrackerDataKey, QuizResult, RoleKey, VersionedContractMetadata,
};

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum ContractError {
    AlreadyInitialized = 0,
    /// Caller does not have the required role (#551).
    NotAuthorized = 1,
    ContractPaused = 2,
    NotFound = 3,
    AlreadyEnrolled = 4,
    DuplicateModule = 5,
    DuplicateQuiz = 6,
    InvalidScore = 7,
    OutOfOrder = 8,
    AlreadyExists = 9,
    InvalidInput = 10,
    AlreadyCompleted = 11,
    AlreadySubmitted = 12,
    Archived = 13,
    PrerequisiteNotCompleted = 14,
    ContentHashMismatch = 15,
    InvalidState = 16,
    InvalidAddress = 17,
    DelayNotElapsed = 18,
}

/// On-chain learning progress tracker for ChainLearn.
///
/// Tracks learner enrollment, module completion, and quiz scores.
/// Provides progress calculation and credential eligibility checks.
///
/// # Role -> capability matrix (#754)
///
/// | Capability | Who may call it |
/// |---|---|
/// | `create_course`, `archive_course`, `unarchive_course`, `set_course_content_hash`, `set_course_difficulty`, `set_course_tags`, `update_course_version`, `set_prerequisites` | primary admin key |
/// | `submit_quiz_score`, `batch_submit_quiz_score`, `retake_quiz` | primary admin key |
/// | `transfer_admin`, `cancel_admin_transfer`, `set_admin_transfer_delay` | primary admin key |
/// | `upgrade`, `grant_role`, `revoke_role` | primary admin key |
/// | `pause`, `unpause` | primary admin, `AdminRole::Admin` or `AdminRole::Pauser` holders |
/// | `submit_quiz_score_for`, `batch_submit_quiz_score_for`, `retake_quiz_for` (grader entry points) | primary admin, `AdminRole::Admin` or `AdminRole::Minter` holders |
///
/// Every configuration and upgrade entry point shares one predicate: the
/// primary admin key. Granted roles only delegate the operational
/// capabilities above (pausing and grading), never configuration or upgrades.
///
/// Pause exemptions: `revoke_role` and `upgrade` remain callable while paused
/// for emergency remediation. Role grants and ordinary state-changing entry
/// points remain blocked until unpause.
#[contract]
pub struct ProgressTracker;

/// Keep the per-learner course index bounded because Soroban stores it as one Vec.
const MAX_LEARNER_COURSES: u32 = 1_000;

#[contractimpl]
impl ProgressTracker {
    /// Initialize the progress tracker with an admin.
    pub fn initialize(env: Env, admin: Address) -> Result<(), ContractError> {
        if env
            .storage()
            .persistent()
            .has(&ProgressTrackerDataKey::Admin)
        {
            return Err(ContractError::AlreadyInitialized);
        }
        let zero_address = chainlearn_shared::zero_address(&env);
        if admin == zero_address {
            return Err(ContractError::InvalidAddress);
        }
        types::write_entry(&env, &ProgressTrackerDataKey::Admin, &admin);
        // Grant Admin role to the initial admin (#551).
        types::grant_role(&env, &admin, &types::AdminRole::Admin);
        types::write_entry(
            &env,
            &ProgressTrackerDataKey::Metadata,
            &ContractMetadata::new(&env, "progress-tracker"),
        );
        // On-chain upgrade counter, separate from the crate's semantic
        // version above (#219). Starts at zero for a freshly initialized
        // contract; bumped whenever the contract is upgraded in place.
        types::write_entry(&env, &ProgressTrackerDataKey::Version, &0u32);
        Ok(())
    }

    /// Get the contract's on-chain name, semantic version, and upgrade
    /// counter (#107, #219).
    ///
    /// Lets external tools (indexers, block explorers, upgrade tooling)
    /// identify which contract and release is deployed, and how many times
    /// it has been upgraded in place via [`Self::upgrade`], without inferring
    /// it from behavior.
    pub fn contract_metadata(env: Env) -> VersionedContractMetadata {
        let metadata = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Metadata)
            .expect("not initialized");
        let version = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Version)
            .expect("not initialized");

        VersionedContractMetadata { metadata, version }
    }

    /// Get the contract's on-chain upgrade counter on its own (#219).
    ///
    /// Starts at `0` for a never-upgraded contract and is incremented by
    /// [`Self::upgrade`] on every in-place upgrade.
    pub fn contract_version(env: Env) -> u32 {
        env.storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Version)
            .expect("not initialized")
    }

    /// Returns whether the contract has been initialized (#240).
    ///
    /// Read-only: performs a single storage existence check and never
    /// mutates state. Lets deployment scripts confirm `initialize()` has
    /// already run before calling admin-only setup steps, instead of
    /// discovering an uninitialized contract only when some other call
    /// panics with "not initialized".
    pub fn is_initialized(env: Env) -> bool {
        env.storage()
            .persistent()
            .has(&ProgressTrackerDataKey::Admin)
    }

    /// Returns the number of persistent storage entries this contract has
    /// written (#239).
    ///
    /// Maintained as a running counter updated on every persistent write,
    /// since Soroban has no API to enumerate or count a contract's storage
    /// entries at runtime. Read-only and O(1): reads one counter entry.
    pub fn get_storage_size(env: Env) -> u64 {
        types::get_storage_size(&env)
    }

    /// Register a new course with its modules and quizzes.
    ///
    /// # Arguments
    /// * `course_id` - Unique course identifier
    /// * `total_modules` - Number of modules in the course
    /// * `total_quizzes` - Number of quizzes in the course
    /// * `module_ids` - List of module identifiers (must not contain duplicates)
    /// * `quiz_ids` - List of valid quiz identifiers (must not contain duplicates)
    ///
    /// # Examples
    ///
    /// ```ignore
    /// let env = Env::default();
    /// let admin = Address::generate(&env);
    /// let client = ProgressTrackerClient::new(&env, &contract_id);
    /// client.initialize(&admin);
    ///
    /// let mut modules = Vec::new(&env);
    /// modules.push_back(Symbol::new(&env, "basics"));
    /// modules.push_back(Symbol::new(&env, "ownership"));
    /// let mut quizzes = Vec::new(&env);
    /// quizzes.push_back(Symbol::new(&env, "quiz_1"));
    ///
    /// client.create_course(&Symbol::new(&env, "rust_101"), &2, &1, &modules, &quizzes);
    /// ```
    pub fn create_course(
        env: Env,
        course_id: Symbol,
        total_modules: u32,
        total_quizzes: u32,
        module_ids: Vec<Symbol>,
        quiz_ids: Vec<Symbol>,
    ) {
        Self::require_not_paused(&env);
        Self::require_stored_admin_auth(&env);

        if env
            .storage()
            .persistent()
            .has(&ProgressTrackerDataKey::Course(course_id.clone()))
        {
            panic!("course already exists");
        }

        if total_modules == 0 {
            panic!("total_modules must be greater than zero");
        }

        if total_modules > chainlearn_shared::MAX_MODULES_PER_COURSE {
            panic!("total_modules exceeds maximum modules per course");
        }

        if total_quizzes == 0 {
            panic!("total_quizzes must be greater than zero");
        }

        // Quizzes are capped like modules (#751): the duplicate scans below are
        // O(n^2), and the whole `Course` is read on every learner action.
        if total_quizzes > chainlearn_shared::MAX_QUIZZES_PER_COURSE {
            panic!("total_quizzes exceeds maximum quizzes per course");
        }

        if module_ids.len() != total_modules {
            panic!("module_ids length must match total_modules");
        }

        if quiz_ids.len() != total_quizzes {
            panic!("quiz_ids length must match total_quizzes");
        }

        for i in 0..module_ids.len() {
            for j in (i + 1)..module_ids.len() {
                if module_ids.get(i) == module_ids.get(j) {
                    panic!("duplicate module_id found");
                }
            }
        }

        for i in 0..quiz_ids.len() {
            for j in (i + 1)..quiz_ids.len() {
                if quiz_ids.get(i) == quiz_ids.get(j) {
                    panic!("duplicate quiz_id found");
                }
            }
        }

        let course = Course {
            course_id: course_id.clone(),
            total_modules,
            total_quizzes,
            module_ids: module_ids.clone(),
            quiz_ids: quiz_ids.clone(),
            archived: false,
            // No content hash by default; set later via `set_course_content_hash` (#235).
            content_hash: None,
            prerequisites: Vec::new(&env),
            // Start at version 1; updated via `update_course_version` (#245).
            version: 1,
            // Freshly created course is stamped with the current time (#265).
            updated_at: env.ledger().timestamp(),
            // Immutable creation timestamp (#264).
            created_at: env.ledger().timestamp(),
            // Default to beginner difficulty (0); configurable via `set_course_difficulty` (#259).
            difficulty: 0,
            // No tags by default; configurable via `set_course_tags` (#260).
            tags: Vec::new(&env),
        };

        types::write_entry(
            &env,
            &ProgressTrackerDataKey::Course(course_id.clone()),
            &course,
        );

        for tag in course.tags.iter() {
            Self::add_course_to_tag_index(&env, &tag, &course_id);
        }

        events::course_created(
            &env,
            &course_id,
            total_modules,
            total_quizzes,
            module_ids.clone(),
        );
    }

    /// Enroll a learner in a course.
    ///
    /// # Arguments
    /// * `learner` - The learner address (must authorize)
    /// * `course_id` - The course to enroll in
    ///
    /// # Examples
    ///
    /// ```ignore
    /// let learner = Address::generate(&env);
    /// env.mock_all_auths();
    /// client.enroll(&learner, &Symbol::new(&env, "rust_101"));
    /// let progress = client.get_progress(&learner, &Symbol::new(&env, "rust_101"));
    /// assert_eq!(progress.overall_progress, 0);
    /// assert!(!progress.eligible_for_credential);
    /// ```
    pub fn enroll(env: Env, learner: Address, course_id: Symbol) {
        Self::require_not_paused(&env);
        Self::enroll_checked(env, learner, course_id, None);
    }

    pub fn enroll_checked(
        env: Env,
        learner: Address,
        course_id: Symbol,
        expected_content_hash: Option<Bytes>,
    ) {
        Self::require_not_paused(&env);
        learner.require_auth();

        // Verify course exists
        let course: Course = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Course(course_id.clone()))
            .expect("course not found");

        // Reject archived courses (#210)
        if course.archived {
            panic!("course is archived");
        }

        // Verify course has at least one module (#80)
        if course.total_modules == 0 {
            panic!("course has no modules");
        }

        // Enforce prerequisites: every prerequisite course must be completed
        // by this learner before enrollment is allowed (#231).
        for prerequisite in course.prerequisites.iter() {
            let prerequisite_progress: Option<ProgressInfo> =
                env.storage()
                    .persistent()
                    .get(&ProgressTrackerDataKey::Progress(
                        learner.clone(),
                        prerequisite.clone(),
                    ));

            match prerequisite_progress {
                Some(progress) if progress.eligible_for_credential => {}
                _ => panic!("prerequisite not completed"),
            }
        }

        // Content hash verification is optional (#235): it only runs when the
        // course has a hash set and the caller supplied one to check against.
        if let (Some(expected), Some(actual)) = (expected_content_hash, &course.content_hash) {
            if *actual != expected {
                panic!("course content hash mismatch");
            }
        }

        // Check not already enrolled
        let key = ProgressTrackerDataKey::Progress(learner.clone(), course_id.clone());
        if env.storage().persistent().has(&key) {
            panic!("already enrolled");
        }

        let progress = ProgressInfo {
            enrolled_at: env.ledger().timestamp(),
            modules_completed_bitmap: 0,
            quizzes_submitted: 0,
            total_quiz_score: 0,
            overall_progress: 0,
            eligible_for_credential: false,
            completed_version: None,
        };

        types::write_entry(&env, &key, &progress);

        // Index the enrollment so learner-wide aggregates can be computed
        // without scanning every course in the contract (#232).
        let courses_key = ProgressTrackerDataKey::LearnerCourses(learner.clone());
        let mut courses: Vec<Symbol> = env
            .storage()
            .persistent()
            .get(&courses_key)
            .unwrap_or_else(|| Vec::new(&env));
        if courses.len() >= MAX_LEARNER_COURSES {
            panic!("learner course limit reached");
        }
        courses.push_back(course_id.clone());
        types::write_entry(&env, &courses_key, &courses);

        events::enrolled(&env, &learner, &course_id, progress.enrolled_at);
    }

    /// Mark a module as completed for a learner.
    ///
    /// # Arguments
    /// * `learner` - The learner address (must authorize)
    /// * `course_id` - The course the module belongs to
    /// * `module_id` - The module to mark complete
    ///
    /// # Examples
    ///
    /// ```ignore
    /// env.mock_all_auths();
    /// let learner = Address::generate(&env);
    /// let course_id = Symbol::new(&env, "rust_101");
    /// client.enroll(&learner, &course_id);
    /// client.complete_module(&learner, &course_id, &Symbol::new(&env, "basics"));
    /// let progress = client.get_progress(&learner, &course_id);
    /// assert!(progress.overall_progress > 0);
    /// ```
    pub fn complete_module(env: Env, learner: Address, course_id: Symbol, module_id: Symbol) {
        Self::require_not_paused(&env);
        learner.require_auth();

        // Verify enrollment
        let mut progress: ProgressInfo = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Progress(
                learner.clone(),
                course_id.clone(),
            ))
            .expect("not enrolled");

        let course: Course = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Course(course_id.clone()))
            .expect("course not found");

        Self::complete_module_in_place(
            &env,
            &learner,
            &course_id,
            &course,
            &mut progress,
            module_id,
        );

        types::write_entry(
            &env,
            &ProgressTrackerDataKey::Progress(learner.clone(), course_id.clone()),
            &progress,
        );
    }

    /// Complete several modules for a learner in one call (#220).
    ///
    /// Reuses the exact same per-module validation and completion logic as
    /// [`Self::complete_module`] via [`Self::complete_module_in_place`], applied
    /// once per entry in `module_ids`, in order.
    ///
    /// Atomic: each module is validated in turn (must exist in the course,
    /// must not already be completed, and its predecessor in course order
    /// must already be completed), and any failure panics immediately. Since
    /// Soroban transactions revert all storage writes on panic, a single
    /// invalid module id anywhere in the batch aborts the whole call --
    /// nothing from the batch is partially applied. This matches the
    /// ordered, sequential nature of module completion (contrast with
    /// [`Self::batch_submit_quiz_score`], where quizzes are independent
    /// facts and a bad entry is skipped rather than aborting the batch).
    ///
    /// # Arguments
    /// * `learner` - The learner address (must authorize)
    /// * `course_id` - The course the modules belong to
    /// * `module_ids` - The modules to mark complete, in the order to apply them
    ///
    /// # Examples
    ///
    /// ```ignore
    /// env.mock_all_auths();
    /// let mut modules = Vec::new(&env);
    /// modules.push_back(Symbol::new(&env, "mod_1"));
    /// modules.push_back(Symbol::new(&env, "mod_2"));
    /// client.batch_complete_module(&learner, &course_id, &modules);
    /// ```
    ///
    /// # Panics
    /// * If the learner is not enrolled in the course
    /// * If any module id does not exist in the course
    /// * If any module is already completed
    /// * If any module's predecessor in course order has not been completed
    pub fn batch_complete_module(
        env: Env,
        learner: Address,
        course_id: Symbol,
        module_ids: Vec<Symbol>,
    ) {
        Self::require_not_paused(&env);
        learner.require_auth();

        let mut progress: ProgressInfo = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Progress(
                learner.clone(),
                course_id.clone(),
            ))
            .expect("not enrolled");

        let course: Course = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Course(course_id.clone()))
            .expect("course not found");

        for module_id in module_ids.iter() {
            Self::complete_module_in_place(
                &env,
                &learner,
                &course_id,
                &course,
                &mut progress,
                module_id,
            );
        }

        types::write_entry(
            &env,
            &ProgressTrackerDataKey::Progress(learner.clone(), course_id.clone()),
            &progress,
        );
    }

    /// Shared core of [`Self::complete_module`] and [`Self::batch_complete_module`]:
    /// validates and applies a single module completion against an
    /// already-loaded `course`/`progress` pair, mutating `progress` in place
    /// and publishing the same events `complete_module` always has. Callers
    /// are responsible for the single storage write of `progress` once all
    /// modules in a call have been applied.
    fn complete_module_in_place(
        env: &Env,
        learner: &Address,
        course_id: &Symbol,
        course: &Course,
        progress: &mut ProgressInfo,
        module_id: Symbol,
    ) {
        // Check not already completed
        let completed_key = ProgressTrackerDataKey::ModuleCompleted(
            learner.clone(),
            course_id.clone(),
            module_id.clone(),
        );
        if env.storage().persistent().has(&completed_key) {
            panic!("module already completed");
        }

        // Verify module exists in course and get its index
        let mut module_index: Option<u32> = None;
        for (i, m) in course.module_ids.iter().enumerate() {
            if m == module_id {
                module_index = Some(i as u32);
                break;
            }
        }
        let idx = module_index.expect("module not found in course");
        if idx >= 64 {
            panic!("module index exceeds bitmap capacity");
        }

        // Enforce sequential ordering: module at index N requires module N-1 completed
        if idx > 0 {
            let prev_module = course.module_ids.get(idx - 1).unwrap();
            let prev_key = ProgressTrackerDataKey::ModuleCompleted(
                learner.clone(),
                course_id.clone(),
                prev_module.clone(),
            );
            if !env.storage().persistent().has(&prev_key) {
                panic!("previous module not completed");
            }
        }

        // Mark module as completed
        types::write_entry(&env, &completed_key, &true);
        progress.modules_completed_bitmap |= 1 << idx;

        let was_eligible = progress.eligible_for_credential;

        progress.overall_progress = rewards::calculate_progress(&course, &progress);
        progress.eligible_for_credential = rewards::is_eligible_for_credential(&course, &progress);

        // Record the course version at the moment eligibility is reached (#245).
        if !was_eligible && progress.eligible_for_credential {
            progress.completed_version = Some(course.version);
        }

        events::module_completed(
            env,
            learner,
            course_id,
            &module_id,
            progress.overall_progress,
        );

        // Notify indexers the moment eligibility flips to true, instead of
        // requiring them to poll get_progress (#96).
        if !was_eligible && progress.eligible_for_credential {
            Self::award_eligibility_achievements(env, learner, course_id);
        }
    }

    fn award_eligibility_achievements(env: &Env, learner: &Address, course_id: &Symbol) {
        events::credential_eligible(env, learner, course_id);

        Self::earn_achievement(
            env,
            learner,
            AchievementType::FirstCourse,
            Some(course_id.clone()),
        );

        let completed_key = ProgressTrackerDataKey::LearnerCoursesCompleted(learner.clone());
        // Seed once for learners who had eligible courses before this counter
        // existed. This legacy backfill is bounded by MAX_LEARNER_COURSES.
        let prior_completed = env
            .storage()
            .persistent()
            .get(&completed_key)
            .unwrap_or_else(|| {
                Self::get_learner_stats(env.clone(), learner.clone()).courses_completed
            });
        let completed = prior_completed + 1;
        types::write_entry(env, &completed_key, &completed);
        if completed >= 5 {
            Self::earn_achievement(env, learner, AchievementType::CourseMaster, None);
        }
    }

    /// Submit a quiz score for a learner.
    ///
    /// # Arguments
    /// * `learner` - The learner address (must authorize)
    /// * `course_id` - The course the quiz belongs to
    /// * `quiz_id` - The quiz identifier
    /// * `score` - The score achieved (0-100)
    ///
    /// # Examples
    ///
    /// ```ignore
    /// env.mock_all_auths();
    /// let learner = Address::generate(&env);
    /// let course_id = Symbol::new(&env, "rust_101");
    /// client.enroll(&learner, &course_id);
    /// client.submit_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_1"), &85);
    /// let progress = client.get_progress(&learner, &course_id);
    /// assert_eq!(progress.quizzes_submitted, 1);
    /// assert_eq!(progress.total_quiz_score, 85);
    /// ```
    pub fn submit_quiz_score(
        env: Env,
        learner: Address,
        course_id: Symbol,
        quiz_id: Symbol,
        score: u32,
    ) {
        Self::require_not_paused(&env);
        Self::require_stored_admin_auth(&env);

        // Verify enrollment
        let mut progress: ProgressInfo = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Progress(
                learner.clone(),
                course_id.clone(),
            ))
            .expect("not enrolled");

        let course: Course = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Course(course_id.clone()))
            .expect("course not found");

        // A single submission always validates strictly (`strict: true`) and
        // panics with its original, specific message on any problem, unlike
        // batch_submit_quiz_score's per-quiz skip -- see
        // submit_quiz_score_in_place's doc comment for why.
        Self::submit_quiz_score_in_place(
            &env,
            &learner,
            &course_id,
            &course,
            &mut progress,
            quiz_id,
            score,
            true,
        );

        types::write_entry(
            &env,
            &ProgressTrackerDataKey::Progress(learner.clone(), course_id.clone()),
            &progress,
        );
    }

    /// Submit several quiz scores for a learner in one call (#221).
    ///
    /// Reuses the exact same per-quiz validation and submission logic as
    /// [`Self::submit_quiz_score`] via [`Self::submit_quiz_score_in_place`],
    /// applied once per `(quiz_id, score)` pair in `quiz_scores`.
    ///
    /// Processed independently: unlike [`Self::batch_complete_module`], where
    /// modules form an ordered sequence and one bad entry must abort the
    /// whole batch, each quiz score here is an independent fact about a
    /// different quiz -- submitting quiz A never depends on quiz B. So an
    /// invalid entry (already submitted, score above the maximum, or a
    /// quiz id not in the course) is skipped rather than aborting the rest
    /// of the batch, mirroring the existing independent-batch precedent in
    /// this codebase, `learn_token::batch_claim_reward`. The returned `Vec`
    /// lists exactly the quiz ids that were successfully submitted, in the
    /// order they were processed, so callers can tell which entries (if
    /// any) were skipped.
    ///
    /// # Arguments
    /// * `learner` - The learner address (must authorize)
    /// * `course_id` - The course the quizzes belong to
    /// * `quiz_scores` - `(quiz_id, score)` pairs to submit
    ///
    /// # Returns
    /// The quiz ids that were successfully submitted.
    ///
    /// # Examples
    ///
    /// ```ignore
    /// env.mock_all_auths();
    /// let mut scores = Vec::new(&env);
    /// scores.push_back((Symbol::new(&env, "quiz_1"), 80));
    /// scores.push_back((Symbol::new(&env, "quiz_2"), 90));
    /// let submitted = client.batch_submit_quiz_score(&learner, &course_id, &scores);
    /// assert_eq!(submitted.len(), 2);
    /// ```
    ///
    /// # Panics
    /// * If the learner is not enrolled in the course
    pub fn batch_submit_quiz_score(
        env: Env,
        learner: Address,
        course_id: Symbol,
        quiz_scores: Vec<(Symbol, u32)>,
    ) -> Vec<Symbol> {
        Self::require_not_paused(&env);
        Self::require_stored_admin_auth(&env);

        let mut progress: ProgressInfo = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Progress(
                learner.clone(),
                course_id.clone(),
            ))
            .expect("not enrolled");

        let course: Course = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Course(course_id.clone()))
            .expect("course not found");

        let mut submitted = Vec::new(&env);
        for (quiz_id, score) in quiz_scores.iter() {
            let ok = Self::submit_quiz_score_in_place(
                &env,
                &learner,
                &course_id,
                &course,
                &mut progress,
                quiz_id.clone(),
                score,
                false,
            );
            if ok {
                submitted.push_back(quiz_id);
            }
        }

        types::write_entry(
            &env,
            &ProgressTrackerDataKey::Progress(learner.clone(), course_id.clone()),
            &progress,
        );

        submitted
    }

    /// Shared core of [`Self::submit_quiz_score`] and
    /// [`Self::batch_submit_quiz_score`]: validates and applies a single quiz
    /// submission against an already-loaded `course`/`progress` pair,
    /// mutating `progress` in place and publishing the same events
    /// `submit_quiz_score` always has.
    ///
    /// When `strict` is `true` (the single-call path), panics with the same
    /// specific messages `submit_quiz_score` has always used. When `strict`
    /// is `false` (the batch path), returns `false` instead of panicking on
    /// the same three conditions (score above the maximum, quiz already
    /// submitted, or quiz id not found in the course), so the batch caller
    /// can skip a bad entry without aborting the rest -- quiz scores are
    /// independent facts about different quizzes (#221), unlike
    /// batch_complete_module's ordered, all-or-nothing modules (#220).
    ///
    /// Callers are responsible for the single storage write of `progress`
    /// once every quiz in a call has been applied.
    fn submit_quiz_score_in_place(
        env: &Env,
        learner: &Address,
        course_id: &Symbol,
        course: &Course,
        progress: &mut ProgressInfo,
        quiz_id: Symbol,
        score: u32,
        strict: bool,
    ) -> bool {
        if score > chainlearn_shared::MAX_QUIZ_SCORE {
            if strict {
                panic!("score exceeds maximum");
            }
            return false;
        }

        // Check not already submitted
        let quiz_key =
            ProgressTrackerDataKey::QuizResult(learner.clone(), course_id.clone(), quiz_id.clone());
        if env.storage().persistent().has(&quiz_key) {
            if strict {
                panic!("quiz already submitted");
            }
            return false;
        }

        // Verify quiz_id belongs to the course
        if !course.quiz_ids.contains(&quiz_id) {
            if strict {
                panic!("quiz_id not found in course");
            }
            return false;
        }

        // The quiz result is stored once, under its own key (#83). ProgressInfo
        // keeps only the aggregates needed for progress and eligibility, so the
        // result is never duplicated into a growing Vec.
        let result = QuizResult {
            quiz_id: quiz_id.clone(),
            course_id: course_id.clone(),
            score,
            submitted_at: env.ledger().timestamp(),
        };

        types::write_entry(&env, &quiz_key, &result);

        progress.quizzes_submitted += 1;
        progress.total_quiz_score += score as u64;

        let was_eligible = progress.eligible_for_credential;

        // Recalculate from the updated in-memory aggregates, so everything is
        // known before the single storage write below.
        progress.overall_progress = rewards::calculate_progress(&course, &progress);
        progress.eligible_for_credential = rewards::is_eligible_for_credential(&course, &progress);

        // Record the course version at the moment eligibility is reached (#245).
        if !was_eligible && progress.eligible_for_credential {
            progress.completed_version = Some(course.version);
        }

        // Single write with all updated fields
        types::write_entry(
            &env,
            &ProgressTrackerDataKey::Progress(learner.clone(), course_id.clone()),
            progress,
        );

        events::quiz_submitted(env, learner, course_id, &quiz_id, score);

        if score == 100 {
            Self::earn_achievement(
                env,
                learner,
                AchievementType::PerfectScore,
                Some(course_id.clone()),
            );
        }

        // Notify indexers the moment eligibility flips to true, instead of
        // requiring them to poll get_progress (#96).
        if !was_eligible && progress.eligible_for_credential {
            Self::award_eligibility_achievements(env, learner, course_id);
        }

        true
    }

    /// Retake a quiz with a higher score (#234).
    ///
    /// Quiz scores were final once submitted, so a learner who under-performed
    /// could never improve their course average or reach credential
    /// eligibility. A retake replaces the stored [`QuizResult`] in place and
    /// adjusts the running aggregates by the difference, so the quiz is still
    /// counted exactly once.
    ///
    /// The new score must beat the recorded one: a retake can only ever move a
    /// learner's average up, so a learner cannot lower their own score, and
    /// nobody can replay an old submission to undo an improvement.
    ///
    /// # Arguments
    /// * `learner` - The learner address (must authorize)
    /// * `course_id` - The course the quiz belongs to
    /// * `quiz_id` - The quiz being retaken
    /// * `new_score` - The improved score (0-100, strictly greater than the
    ///   score already recorded)
    ///
    /// # Examples
    ///
    /// ```ignore
    /// env.mock_all_auths();
    /// client.submit_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_1"), &55);
    /// client.retake_quiz(&learner, &course_id, &Symbol::new(&env, "quiz_1"), &90);
    /// assert_eq!(client.get_course_score(&learner, &course_id), 90);
    /// ```
    ///
    /// # Panics
    /// * If `new_score` exceeds `MAX_QUIZ_SCORE`
    /// * If the learner is not enrolled in the course
    /// * If the quiz has not been submitted yet
    /// * If `new_score` is not strictly higher than the recorded score
    pub fn retake_quiz(
        env: Env,
        learner: Address,
        course_id: Symbol,
        quiz_id: Symbol,
        new_score: u32,
    ) {
        Self::require_not_paused(&env);
        Self::require_stored_admin_auth(&env);
        Self::retake_quiz_in_place(&env, &learner, &course_id, quiz_id, new_score);
    }

    /// Shared core of [`Self::retake_quiz`] and [`Self::retake_quiz_for`]:
    /// validates and applies a single quiz retake, including its own
    /// storage reads/writes (a retake only ever touches one quiz, so unlike
    /// the batch helpers there is no benefit to hoisting `course`/`progress`
    /// loads out to a caller) and the same events `retake_quiz` always had.
    ///
    /// Note on credential score divergence (intentional): `CredentialNft`
    /// snapshots `get_course_score` at mint time as an immutable record, while
    /// `retake_quiz` remains raise-only on the progress tracker so learners can
    /// still improve their tracked mastery after minting.
    fn retake_quiz_in_place(
        env: &Env,
        learner: &Address,
        course_id: &Symbol,
        quiz_id: Symbol,
        new_score: u32,
    ) {
        if new_score == 0 {
            panic!("score must be greater than 0");
        }
        if new_score > chainlearn_shared::MAX_QUIZ_SCORE {
            panic!("score exceeds maximum");
        }

        let mut progress: ProgressInfo = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Progress(
                learner.clone(),
                course_id.clone(),
            ))
            .expect("not enrolled");

        // A retake only makes sense for a quiz that was actually taken; a
        // first attempt still goes through submit_quiz_score.
        let quiz_key =
            ProgressTrackerDataKey::QuizResult(learner.clone(), course_id.clone(), quiz_id.clone());
        let mut result: QuizResult = env
            .storage()
            .persistent()
            .get(&quiz_key)
            .expect("quiz not submitted");

        if new_score <= result.score {
            panic!("new score must be higher");
        }

        let course: Course = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Course(course_id.clone()))
            .expect("course not found");

        let previous_score = result.score;

        // Replace the result in place and move the running sum by the
        // difference, so quizzes_submitted -- and therefore the average's
        // divisor -- is unchanged by a retake.
        result.score = new_score;
        result.submitted_at = env.ledger().timestamp();
        types::write_entry(&env, &quiz_key, &result);

        progress.total_quiz_score += (new_score - previous_score) as u64;

        let was_eligible = progress.eligible_for_credential;

        progress.overall_progress = rewards::calculate_progress(&course, &progress);
        progress.eligible_for_credential = rewards::is_eligible_for_credential(&course, &progress);

        // Record the course version at the moment eligibility is reached (#245).
        if !was_eligible && progress.eligible_for_credential {
            progress.completed_version = Some(course.version);
        }

        types::write_entry(
            &env,
            &ProgressTrackerDataKey::Progress(learner.clone(), course_id.clone()),
            &progress,
        );

        events::quiz_retaken(env, learner, course_id, &quiz_id, previous_score, new_score);

        if new_score == 100 {
            Self::earn_achievement(
                env,
                learner,
                AchievementType::PerfectScore,
                Some(course_id.clone()),
            );
        }

        // Notify indexers the moment eligibility flips to true, instead of
        // requiring them to poll get_progress (#96).
        if !was_eligible && progress.eligible_for_credential {
            Self::award_eligibility_achievements(env, learner, course_id);
        }
    }

    /// Get a learner's progress in a course.
    ///
    /// Read-only: the arguments are moved straight into the storage key, so
    /// nothing is cloned. (Contract entry points cannot take `&Address` --
    /// `#[contractimpl]` rejects reference arguments -- so avoiding clones is
    /// what keeps a read cheap.)
    ///
    /// # Arguments
    /// * `learner` - The learner address
    /// * `course_id` - The course identifier
    ///
    /// # Returns
    /// The `ProgressInfo` for the learner in the given course.
    ///
    /// # Examples
    ///
    /// ```ignore
    /// env.mock_all_auths();
    /// let learner = Address::generate(&env);
    /// let course_id = Symbol::new(&env, "rust_101");
    /// client.enroll(&learner, &course_id);
    /// client.complete_module(&learner, &course_id, &Symbol::new(&env, "mod_1"));
    /// client.submit_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_1"), &85);
    /// let progress = client.get_progress(&learner, &course_id);
    /// assert!(progress.overall_progress > 0);
    /// assert_eq!(progress.quizzes_submitted, 1);
    /// ```
    pub fn get_progress(env: Env, learner: Address, course_id: Symbol) -> ProgressInfo {
        env.storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Progress(learner, course_id))
            .expect("not enrolled")
    }

    /// Get just a learner's progress percentage in a course (#233).
    ///
    /// Frontends that only render a progress bar do not need the whole
    /// [`ProgressInfo`], so this returns the stored `overall_progress` on its
    /// own. The value is maintained on every write that can change it
    /// (`complete_module`, `submit_quiz_score`, `retake_quiz`), so this is a
    /// single storage read with no recomputation and no state change.
    ///
    /// # Arguments
    /// * `learner` - The learner address
    /// * `course_id` - The course identifier
    ///
    /// # Returns
    /// The progress percentage (0-100).
    ///
    /// # Examples
    ///
    /// ```ignore
    /// env.mock_all_auths();
    /// client.enroll(&learner, &course_id);
    /// assert_eq!(client.get_completion_percentage(&learner, &course_id), 0);
    /// ```
    ///
    /// # Panics
    /// * If the learner is not enrolled in the course
    pub fn get_completion_percentage(env: Env, learner: Address, course_id: Symbol) -> u32 {
        let progress: ProgressInfo = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Progress(learner, course_id))
            .expect("not enrolled");

        progress.overall_progress
    }

    /// Export a learner's complete progress for a course in a single call (#196).
    ///
    /// Aggregates data that otherwise lives under several storage keys —
    /// enrollment, every submitted quiz result, and the [`ProgressInfo`]
    /// aggregates — into one [`ProgressExport`], for external tools that need
    /// the full picture without walking each quiz individually via
    /// [`Self::get_quiz_score`].
    ///
    /// # Arguments
    /// * `learner` - The learner address
    /// * `course_id` - The course to export progress for
    ///
    /// # Panics
    /// * If the learner is not enrolled in the course
    /// * If the course does not exist
    ///
    /// Cost is bounded: it reads one `QuizResult` per course quiz, and a
    /// course has at most `MAX_QUIZZES_PER_COURSE` quizzes (#751).
    pub fn export_progress(env: Env, learner: Address, course_id: Symbol) -> ProgressExport {
        let progress: ProgressInfo = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Progress(
                learner.clone(),
                course_id.clone(),
            ))
            .expect("not enrolled");

        let course: Course = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Course(course_id.clone()))
            .expect("course not found");

        let mut quiz_scores = Vec::new(&env);
        for quiz_id in course.quiz_ids.iter() {
            let key = ProgressTrackerDataKey::QuizResult(
                learner.clone(),
                course_id.clone(),
                quiz_id.clone(),
            );
            let existing: Option<QuizResult> = env.storage().persistent().get(&key);
            if let Some(result) = existing {
                quiz_scores.push_back(result);
            }
        }

        ProgressExport {
            enrolled: true,
            enrolled_at: progress.enrolled_at,
            modules_completed_bitmap: progress.modules_completed_bitmap,
            total_modules: course.total_modules,
            quiz_scores,
            quizzes_submitted: progress.quizzes_submitted,
            total_quiz_score: progress.total_quiz_score,
            overall_progress: progress.overall_progress,
            eligible_for_credential: progress.eligible_for_credential,
            completed_version: progress.completed_version,
        }
    }

    /// Non-trapping variant of [`Self::get_quiz_score`] for cross-contract
    /// callers (#755).
    ///
    /// Returns `None` when there is nothing to verify: the quiz was never
    /// submitted, the course does not exist, the quiz does not belong to the
    /// course, or the stored result is for another course. Never panics, so a
    /// caller such as learn-token can turn "not submitted" into a typed error
    /// (or skip the quiz in a batch) instead of aborting its own transaction.
    ///
    /// # Arguments
    /// * `learner` - The learner address
    /// * `course_id` - The course the quiz belongs to
    /// * `quiz_id` - The quiz identifier
    pub fn find_quiz_score(
        env: Env,
        learner: Address,
        course_id: Symbol,
        quiz_id: Symbol,
    ) -> Option<u32> {
        let result: QuizResult =
            env.storage()
                .persistent()
                .get(&ProgressTrackerDataKey::QuizResult(
                    learner,
                    course_id.clone(),
                    quiz_id.clone(),
                ))?;

        let course: Course = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Course(course_id.clone()))?;

        if !course.quiz_ids.contains(&quiz_id) || result.course_id != course_id {
            return None;
        }

        Some(result.score)
    }

    /// Get a verified quiz score for a learner.
    ///
    /// Returns the score if the quiz was submitted, or panics if not found.
    /// Used by the token contract to verify scores before minting rewards.
    /// Read-only and clone-free, like [`Self::get_progress`].
    ///
    /// # Arguments
    /// * `learner` - The learner address
    /// * `course_id` - The course the quiz belongs to
    /// * `quiz_id` - The quiz identifier
    ///
    /// # Returns
    /// The verified quiz score (0-100).
    pub fn get_quiz_score(env: Env, learner: Address, course_id: Symbol, quiz_id: Symbol) -> u32 {
        let result: QuizResult = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::QuizResult(
                learner,
                course_id.clone(),
                quiz_id.clone(),
            ))
            .expect("quiz not submitted");

        let course: Course = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Course(course_id.clone()))
            .expect("course not found");

        if !course.quiz_ids.contains(&quiz_id) {
            panic!("quiz_id not found in course");
        }

        if result.course_id != course_id {
            panic!("course_id does not match quiz");
        }

        result.score
    }

    /// Get a learner's verified course score: the average across every quiz
    /// they have submitted for the course, floored to a whole number.
    ///
    /// This is the on-chain source of truth for the score recorded on a
    /// credential. The credential contract calls it before minting so a caller
    /// cannot claim a score the learner never earned (#34).
    ///
    /// The aggregates it divides (`total_quiz_score`, `quizzes_submitted`) are
    /// already maintained on every submission, so this stays a single read.
    ///
    /// # Arguments
    /// * `learner` - The learner address
    /// * `course_id` - The course identifier
    ///
    /// # Returns
    /// The average submitted quiz score (0-100).
    ///
    /// # Panics
    /// * If the learner is not enrolled in the course
    pub fn get_course_score(env: Env, learner: Address, course_id: Symbol) -> u32 {
        let progress: ProgressInfo = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Progress(learner, course_id))
            .expect("not enrolled");

        // An enrolled learner with no submitted quizzes has a score of zero.
        if progress.quizzes_submitted == 0 {
            return 0;
        }

        // Both aggregates are bounded (score <= MAX_QUIZ_SCORE per quiz), so the
        // average always fits back into u32.
        (progress.total_quiz_score / progress.quizzes_submitted as u64) as u32
    }

    /// Check if a learner is eligible for a credential.
    ///
    /// `eligible_for_credential` is kept up to date on every write that could
    /// change it (`complete_module`, `submit_quiz_score`), so the stored
    /// `ProgressInfo` already carries the answer -- no need to re-derive it
    /// from `Course` and the `ModuleCompleted` keys on every read (#98).
    ///
    /// # Arguments
    /// * `learner` - The learner address
    /// * `course_id` - The course identifier
    ///
    /// # Returns
    /// `true` if the learner qualifies for a credential.
    ///
    /// # Examples
    ///
    /// ```ignore
    /// env.mock_all_auths();
    /// let learner = Address::generate(&env);
    /// let course_id = Symbol::new(&env, "rust_101");
    /// client.enroll(&learner, &course_id);
    /// assert!(!client.is_eligible_for_credential(&learner, &course_id));
    ///
    /// client.complete_module(&learner, &course_id, &Symbol::new(&env, "mod_1"));
    /// client.complete_module(&learner, &course_id, &Symbol::new(&env, "mod_2"));
    /// client.submit_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_1"), &75);
    /// client.submit_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_2"), &75);
    /// assert!(client.is_eligible_for_credential(&learner, &course_id));
    /// ```
    ///
    /// # Panics
    /// * If the learner is not enrolled in the course
    pub fn is_eligible_for_credential(env: Env, learner: Address, course_id: Symbol) -> bool {
        let progress: ProgressInfo = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Progress(
                learner.clone(),
                course_id.clone(),
            ))
            .expect("not enrolled");

        if !progress.eligible_for_credential {
            return false;
        }

        if let Some(course) = env
            .storage()
            .persistent()
            .get::<_, Course>(&ProgressTrackerDataKey::Course(course_id))
        {
            for prerequisite in course.prerequisites.iter() {
                let prereq_progress: Option<ProgressInfo> =
                    env.storage()
                        .persistent()
                        .get(&ProgressTrackerDataKey::Progress(
                            learner.clone(),
                            prerequisite,
                        ));
                match prereq_progress {
                    Some(p) if p.eligible_for_credential => {}
                    _ => return false,
                }
            }
        }

        true
    }

    /// Get course configuration.
    ///
    /// # Arguments
    /// * `course_id` - The course identifier
    pub fn get_course(env: Env, course_id: Symbol) -> Course {
        env.storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Course(course_id))
            .expect("course not found")
    }

    /// Archive a course, preventing new enrollments (#210). Admin only.
    ///
    /// Archived courses preserve all existing progress but reject new enrollments.
    ///
    /// # Arguments
    /// * `course_id` - The course to archive
    pub fn archive_course(env: Env, course_id: Symbol) {
        Self::require_not_paused(&env);
        Self::require_stored_admin_auth(&env);

        let mut course: Course = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Course(course_id.clone()))
            .expect("course not found");

        if course.archived {
            panic!("course already archived");
        }

        course.archived = true;
        course.updated_at = env.ledger().timestamp();
        types::write_entry(
            &env,
            &ProgressTrackerDataKey::Course(course_id.clone()),
            &course,
        );

        events::course_archived(&env, &course_id);
    }

    /// Unarchive a course, re-allowing new enrollments (#762). Admin only.
    ///
    /// Reverses [`Self::archive_course`]. Existing progress is untouched.
    ///
    /// # Arguments
    /// * `course_id` - The course to unarchive
    ///
    /// # Panics
    /// * If the course is not currently archived
    pub fn unarchive_course(env: Env, course_id: Symbol) {
        Self::require_not_paused(&env);
        Self::require_stored_admin_auth(&env);

        let mut course: Course = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Course(course_id.clone()))
            .expect("course not found");

        if !course.archived {
            panic!("course not archived");
        }

        course.archived = false;
        course.updated_at = env.ledger().timestamp();
        types::write_entry(
            &env,
            &ProgressTrackerDataKey::Course(course_id.clone()),
            &course,
        );

        events::course_unarchived(&env, &course_id);
    }

    /// Set or update the content hash for a course. Admin only (#235).
    ///
    /// The hash lets clients verify that off-chain course content matches what
    /// the course was published with. Setting it to `none` disables
    /// verification again.
    ///
    /// The hash is stored as raw bytes, so any standard digest fits: a 32-byte
    /// SHA-256, the bytes of a CIDv0/CIDv1 string, or a hex/base64 string's
    /// bytes. Integrators pick one encoding and use it consistently; the
    /// contract only compares bytes. "Unset" is `None`, so no hash value can
    /// collide with it.
    ///
    /// # Arguments
    /// * `course_id` - The course to update
    /// * `content_hash` - Hash bytes (1 to `MAX_CONTENT_HASH_LEN`), or `None` to unset
    ///
    /// # Panics
    /// * `InvalidInput` if the hash is empty or longer than `MAX_CONTENT_HASH_LEN`
    pub fn set_course_content_hash(env: Env, course_id: Symbol, content_hash: Option<Bytes>) {
        Self::require_not_paused(&env);
        Self::require_stored_admin_auth(&env);

        if let Some(hash) = &content_hash {
            if hash.is_empty() || hash.len() > chainlearn_shared::MAX_CONTENT_HASH_LEN {
                panic_with_error!(&env, ContractError::InvalidInput);
            }
        }

        let mut course: Course = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Course(course_id.clone()))
            .expect("course not found");

        course.content_hash = content_hash.clone();
        course.updated_at = env.ledger().timestamp();
        types::write_entry(
            &env,
            &ProgressTrackerDataKey::Course(course_id.clone()),
            &course,
        );

        events::content_hash_set(&env, &course_id, &content_hash);
    }

    /// Set the difficulty level for a course. Admin only (#259).
    ///
    /// # Arguments
    /// * `course_id` - The course to update
    /// * `difficulty` - Difficulty level (0=beginner, 1=intermediate, 2=advanced)
    ///
    /// # Panics
    /// * If the course does not exist
    /// * If difficulty is not 0, 1, or 2
    pub fn set_course_difficulty(env: Env, course_id: Symbol, difficulty: u32) {
        Self::require_not_paused(&env);
        Self::require_stored_admin_auth(&env);

        if difficulty > 2 {
            panic!("difficulty must be 0 (beginner), 1 (intermediate), or 2 (advanced)");
        }

        let mut course: Course = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Course(course_id.clone()))
            .expect("course not found");

        course.difficulty = difficulty;
        course.updated_at = env.ledger().timestamp();
        types::write_entry(
            &env,
            &ProgressTrackerDataKey::Course(course_id.clone()),
            &course,
        );

        events::course_difficulty_set(&env, &course_id, difficulty);
    }

    /// Get the difficulty level for a course (#259).
    ///
    /// # Arguments
    /// * `course_id` - The course identifier
    ///
    /// # Returns
    /// Difficulty level (0=beginner, 1=intermediate, 2=advanced)
    pub fn get_course_difficulty(env: Env, course_id: Symbol) -> u32 {
        let course: Course = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Course(course_id))
            .expect("course not found");
        course.difficulty
    }

    /// Get the creation timestamp for a course (#264).
    ///
    /// Returns the immutable ledger timestamp when the course was created.
    ///
    /// # Arguments
    /// * `course_id` - The course identifier
    pub fn get_course_created_at(env: Env, course_id: Symbol) -> u64 {
        let course: Course = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Course(course_id))
            .expect("course not found");
        course.created_at
    }

    /// Set tags for a course. Admin only (#260).
    ///
    /// Replaces any previously configured tags. Passing an empty list clears them.
    ///
    /// # Arguments
    /// * `course_id` - The course to update
    /// * `tags` - List of tags for categorization
    ///
    /// # Panics
    /// * If the course does not exist
    /// * If more than `MAX_TAGS_PER_COURSE` tags are supplied (#757)
    ///
    /// # TagIndex growth
    /// Each tag keeps a `TagIndex(tag)` vector of the course IDs carrying it.
    /// A course adds itself once per tag and removes itself when the tag is
    /// dropped, so a vector's length is the number of live courses with that
    /// tag and never accumulates stale entries. The per-course cap bounds the
    /// index writes and nested scans of a single call; the number of courses
    /// per tag is bounded only by the number of courses the admin creates.
    fn add_course_to_tag_index(env: &Env, tag: &Symbol, course_id: &Symbol) {
        let key = ProgressTrackerDataKey::TagIndex(tag.clone());
        let mut courses: Vec<Symbol> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| Vec::new(env));
        let mut exists = false;
        for c in courses.iter() {
            if c == *course_id {
                exists = true;
                break;
            }
        }
        if !exists {
            courses.push_back(course_id.clone());
            types::write_entry(env, &key, &courses);
        }
    }

    fn remove_course_from_tag_index(env: &Env, tag: &Symbol, course_id: &Symbol) {
        let key = ProgressTrackerDataKey::TagIndex(tag.clone());
        if let Some(courses) = env.storage().persistent().get::<_, Vec<Symbol>>(&key) {
            let mut new_courses = Vec::new(env);
            for c in courses.iter() {
                if c != *course_id {
                    new_courses.push_back(c);
                }
            }
            types::write_entry(env, &key, &new_courses);
        }
    }

    pub fn set_course_tags(env: Env, course_id: Symbol, tags: Vec<Symbol>) {
        Self::require_not_paused(&env);
        Self::require_stored_admin_auth(&env);

        if tags.len() > chainlearn_shared::MAX_TAGS_PER_COURSE {
            panic!("tags exceed maximum tags per course");
        }

        let mut course: Course = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Course(course_id.clone()))
            .expect("course not found");

        let old_tags = course.tags.clone();

        // Remove course from tags that are no longer in the new tags list
        for old_tag in old_tags.iter() {
            let mut still_present = false;
            for new_tag in tags.iter() {
                if old_tag == new_tag {
                    still_present = true;
                    break;
                }
            }
            if !still_present {
                Self::remove_course_from_tag_index(&env, &old_tag, &course_id);
            }
        }

        // Add course to new tags that were not in the old tags list
        for new_tag in tags.iter() {
            let mut was_present = false;
            for old_tag in old_tags.iter() {
                if new_tag == old_tag {
                    was_present = true;
                    break;
                }
            }
            if !was_present {
                Self::add_course_to_tag_index(&env, &new_tag, &course_id);
            }
        }

        course.tags = tags.clone();
        course.updated_at = env.ledger().timestamp();
        types::write_entry(
            &env,
            &ProgressTrackerDataKey::Course(course_id.clone()),
            &course,
        );

        events::course_tags_set(&env, &course_id, tags);
    }

    /// Get the tags for a course (#260).
    ///
    /// Returns an empty list when the course has no tags.
    ///
    /// # Arguments
    /// * `course_id` - The course identifier
    pub fn get_course_tags(env: Env, course_id: Symbol) -> Vec<Symbol> {
        let course: Course = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Course(course_id))
            .expect("course not found");
        course.tags
    }

    /// Get all courses that have a specific tag (#260, #419).
    ///
    /// Returns an empty list when no courses have the given tag.
    ///
    /// # Arguments
    /// * `tag` - The tag to search for
    ///
    /// # Returns
    /// List of course IDs that have the specified tag
    pub fn get_courses_by_tag(env: Env, tag: Symbol) -> Vec<Symbol> {
        let key = ProgressTrackerDataKey::TagIndex(tag);
        env.storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| Vec::new(&env))
    }

    /// Update the version of a course. Admin only (#245).
    ///
    /// # Arguments
    /// * `course_id` - The course to update
    /// * `new_version` - The new version number
    pub fn update_course_version(env: Env, course_id: Symbol, new_version: u32) {
        Self::require_not_paused(&env);
        Self::require_stored_admin_auth(&env);

        let mut course: Course = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Course(course_id.clone()))
            .expect("course not found");

        if new_version <= course.version {
            panic!("new course version must be greater than current version");
        }

        course.version = new_version;
        course.updated_at = env.ledger().timestamp();
        types::write_entry(
            &env,
            &ProgressTrackerDataKey::Course(course_id.clone()),
            &course,
        );

        events::course_version_updated(&env, &course_id, new_version);
    }

    /// Returns the content hash for a course (#235).
    ///
    /// Returns the `none` sentinel when no hash has been set.
    ///
    /// # Arguments
    /// * `course_id` - The course identifier
    pub fn get_course_content_hash(env: Env, course_id: Symbol) -> Option<Bytes> {
        let course: Course = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Course(course_id))
            .expect("course not found");
        course.content_hash
    }

    /// Set the courses that must be completed before enrolling in `course_id` (#231).
    /// Admin only.
    ///
    /// Replaces any previously configured prerequisites. Passing an empty list
    /// clears them. Existing enrollments are unaffected -- prerequisites are
    /// only checked at [`Self::enroll`] time.
    ///
    /// # Arguments
    /// * `course_id` - The course to configure
    /// * `prerequisites` - Course IDs that must be completed first
    ///
    /// # Panics
    /// * If the course does not exist
    /// * If any prerequisite course does not exist
    /// * If a course is listed as its own prerequisite
    /// * If the list contains duplicates
    /// * If the update would create a prerequisite cycle (#753)
    /// * If more than `MAX_PREREQUISITES_PER_COURSE` are supplied (#757); this
    ///   bounds the per-prerequisite storage reads in `enroll_checked`
    ///
    /// # Examples
    ///
    /// ```ignore
    /// env.mock_all_auths();
    /// let mut prereqs = Vec::new(&env);
    /// prereqs.push_back(Symbol::new(&env, "rust_101"));
    /// client.set_prerequisites(&Symbol::new(&env, "rust_201"), &prereqs);
    /// assert_eq!(client.get_prerequisites(&Symbol::new(&env, "rust_201")), prereqs);
    /// ```
    pub fn set_prerequisites(env: Env, course_id: Symbol, prerequisites: Vec<Symbol>) {
        Self::require_not_paused(&env);
        Self::require_stored_admin_auth(&env);

        let mut course: Course = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Course(course_id.clone()))
            .expect("course not found");

        if prerequisites.len() > chainlearn_shared::MAX_PREREQUISITES_PER_COURSE {
            panic!("prerequisites exceed maximum prerequisites per course");
        }

        for i in 0..prerequisites.len() {
            let prerequisite = prerequisites.get(i).unwrap();

            if prerequisite == course_id {
                panic!("course cannot be its own prerequisite");
            }

            if !env
                .storage()
                .persistent()
                .has(&ProgressTrackerDataKey::Course(prerequisite.clone()))
            {
                panic!("prerequisite course not found");
            }

            for j in (i + 1)..prerequisites.len() {
                if prerequisites.get(i) == prerequisites.get(j) {
                    panic!("duplicate prerequisite found");
                }
            }
        }

        // Reject updates that would close a cycle (#753): a cycle makes every
        // course on it permanently unenrollable.
        if Self::reaches_course(&env, &prerequisites, &course_id) {
            panic!("prerequisite cycle detected");
        }

        course.prerequisites = prerequisites.clone();
        course.updated_at = env.ledger().timestamp();
        types::write_entry(
            &env,
            &ProgressTrackerDataKey::Course(course_id.clone()),
            &course,
        );

        events::prerequisites_set(&env, &course_id, prerequisites);
    }

    /// Whether `target` is reachable from `starts` by following stored
    /// prerequisite edges (#753). Iterative DFS with a visited list, so the
    /// walk is bounded by the number of courses reachable from `starts`
    /// (each has at most `MAX_PREREQUISITES_PER_COURSE` edges).
    fn reaches_course(env: &Env, starts: &Vec<Symbol>, target: &Symbol) -> bool {
        let mut visited: Vec<Symbol> = Vec::new(env);
        let mut stack: Vec<Symbol> = starts.clone();
        while let Some(current) = stack.pop_back() {
            if current == *target {
                return true;
            }
            if visited.contains(&current) {
                continue;
            }
            visited.push_back(current.clone());
            let course: Option<Course> = env
                .storage()
                .persistent()
                .get(&ProgressTrackerDataKey::Course(current));
            if let Some(course) = course {
                for next in course.prerequisites.iter() {
                    stack.push_back(next);
                }
            }
        }
        false
    }

    /// Get the prerequisite courses for a course (#231).
    ///
    /// Returns an empty list when the course has no prerequisites.
    ///
    /// # Arguments
    /// * `course_id` - The course identifier
    ///
    /// # Panics
    /// * If the course does not exist
    pub fn get_prerequisites(env: Env, course_id: Symbol) -> Vec<Symbol> {
        let course: Course = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Course(course_id))
            .expect("course not found");

        course.prerequisites
    }

    /// Get every course a learner has enrolled in, in enrollment order (#232).
    ///
    /// Returns an empty list for a learner who has never enrolled in anything.
    /// The index is capped at [`MAX_LEARNER_COURSES`] enrollments per learner;
    /// clients can fetch the complete bounded list in one call.
    ///
    /// # Arguments
    /// * `learner` - The learner address
    pub fn get_learner_courses(env: Env, learner: Address) -> Vec<Symbol> {
        env.storage()
            .persistent()
            .get(&ProgressTrackerDataKey::LearnerCourses(learner))
            .unwrap_or_else(|| Vec::new(&env))
    }

    /// Get a learner's aggregate statistics across every enrolled course (#232).
    ///
    /// Dashboards need totals -- courses enrolled, courses completed, average
    /// score, and potential reward value -- that otherwise require one
    /// `get_progress` call per course. This walks the learner's course index once and returns
    /// everything in a single [`LearnerStats`]. The underlying course index is
    /// capped at [`MAX_LEARNER_COURSES`] enrollments per learner, so this getter
    /// has a documented finite upper bound and does not require pagination.
    ///
    /// A learner who has never enrolled gets an all-zero result rather than a
    /// panic, so callers can render a new learner without a special case.
    ///
    /// # Arguments
    /// * `learner` - The learner address
    ///
    /// # Examples
    ///
    /// ```ignore
    /// env.mock_all_auths();
    /// client.enroll(&learner, &course_id);
    /// client.submit_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_1"), &80);
    ///
    /// let stats = client.get_learner_stats(&learner);
    /// assert_eq!(stats.courses_enrolled, 1);
    /// assert_eq!(stats.average_score, 80);
    /// ```
    pub fn get_learner_stats(env: Env, learner: Address) -> LearnerStats {
        let courses: Vec<Symbol> = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::LearnerCourses(learner.clone()))
            .unwrap_or_else(|| Vec::new(&env));

        let mut courses_completed = 0u32;
        let mut total_quizzes_submitted = 0u32;
        let mut total_quiz_score = 0u64;

        for course_id in courses.iter() {
            let Some(progress) = env.storage().persistent().get::<_, ProgressInfo>(
                &ProgressTrackerDataKey::Progress(learner.clone(), course_id.clone()),
            ) else {
                // Progress entries can expire independently of the course index.
                continue;
            };

            if progress.eligible_for_credential {
                courses_completed += 1;
            }
            total_quizzes_submitted += progress.quizzes_submitted;
            total_quiz_score += progress.total_quiz_score;
        }

        // Every score is bounded by MAX_QUIZ_SCORE, so the average always fits
        // back into u32.
        let average_score = if total_quizzes_submitted == 0 {
            0
        } else {
            (total_quiz_score / total_quizzes_submitted as u64) as u32
        };

        LearnerStats {
            courses_enrolled: courses.len(),
            courses_completed,
            total_quizzes_submitted,
            total_quiz_score,
            average_score,
            potential_rewards: total_quiz_score as i128 * chainlearn_shared::BASE_REWARD_PER_POINT,
        }
    }

    /// Earn an achievement for a learner.
    ///
    /// Internal function that checks if an achievement has already been earned
    /// before awarding it. Achievements are stored per learner and can be
    /// queried via `get_achievements`.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `learner` - The learner address
    /// * `achievement_type` - Type of achievement to award
    /// * `course_id` - Optional course ID associated with the achievement
    fn earn_achievement(
        env: &Env,
        learner: &Address,
        achievement_type: AchievementType,
        course_id: Option<Symbol>,
    ) {
        // Check if achievement already earned
        let achievement_key =
            ProgressTrackerDataKey::AchievementEarned(learner.clone(), achievement_type.clone());
        if env.storage().persistent().has(&achievement_key) {
            return; // Already earned, skip
        }

        let timestamp = env.ledger().timestamp();
        let achievement = Achievement {
            achievement_type: achievement_type.clone(),
            earned_at: timestamp,
            course_id: course_id.clone(),
        };

        // Store that this achievement type has been earned
        types::write_entry(env, &achievement_key, &true);

        // Add to learner's achievements list
        let achievements_key = ProgressTrackerDataKey::Achievements(learner.clone());
        let mut achievements: Vec<Achievement> = env
            .storage()
            .persistent()
            .get(&achievements_key)
            .unwrap_or_else(|| Vec::new(env));
        achievements.push_back(achievement);
        types::write_entry(env, &achievements_key, &achievements);

        // Emit achievement earned event
        events::achievement_earned(env, learner, achievement_type, course_id, timestamp);
    }

    /// Get all achievements earned by a learner.
    ///
    /// Returns achievements in chronological order (oldest first).
    ///
    /// # Arguments
    /// * `learner` - The learner address
    ///
    /// # Returns
    /// List of achievements earned by the learner.
    pub fn get_achievements(env: Env, learner: Address) -> Vec<Achievement> {
        env.storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Achievements(learner))
            .unwrap_or_else(|| Vec::new(&env))
    }

    /// Check whether a learner has earned a specific achievement type.
    ///
    /// # Arguments
    /// * `learner` - The learner address
    /// * `achievement_type` - Type of achievement to check
    ///
    /// # Returns
    /// `true` if the learner has earned the achievement.
    pub fn has_achievement(env: Env, learner: Address, achievement_type: AchievementType) -> bool {
        env.storage()
            .persistent()
            .has(&ProgressTrackerDataKey::AchievementEarned(
                learner,
                achievement_type,
            ))
    }

    /// Check whether a course has been registered via `create_course` (#108).
    ///
    /// A cheap existence check -- unlike `get_course`, it never deserializes
    /// the `Course` struct -- so other contracts (e.g. credential-nft) can
    /// validate a `course_id` before acting on it.
    ///
    /// # Arguments
    /// * `course_id` - The course identifier
    pub fn course_exists(env: Env, course_id: Symbol) -> bool {
        env.storage()
            .persistent()
            .has(&ProgressTrackerDataKey::Course(course_id))
    }

    // ── Emergency Pause (#189) ────────────────────────────────────────────

    fn is_paused(env: &Env) -> bool {
        env.storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Paused)
            .unwrap_or(false)
    }

    fn require_not_paused(env: &Env) {
        if Self::is_paused(env) {
            panic!("contract is paused");
        }
    }

    /// Pause all state-changing operations. Admin or Pauser role required (#551).
    pub fn pause(env: Env, caller: Address) {
        caller.require_auth();
        if !types::has_role(&env, &caller, &types::AdminRole::Pauser) {
            panic_with_error!(&env, ContractError::NotAuthorized);
        }
        if Self::is_paused(&env) {
            panic!("already paused");
        }
        types::write_entry(&env, &ProgressTrackerDataKey::Paused, &true);
        events::paused(&env, &caller, env.ledger().timestamp());
    }

    /// Unpause state-changing operations. Admin or Pauser role required (#551).
    pub fn unpause(env: Env, caller: Address) {
        caller.require_auth();
        if !types::has_role(&env, &caller, &types::AdminRole::Pauser) {
            panic_with_error!(&env, ContractError::NotAuthorized);
        }
        if !Self::is_paused(&env) {
            panic!("not paused");
        }
        types::write_entry(&env, &ProgressTrackerDataKey::Paused, &false);
        events::unpaused(&env, &caller, env.ledger().timestamp());
    }

    /// Returns the admin address.
    pub fn admin(env: Env) -> Address {
        env.storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Admin)
            .expect("not initialized")
    }

    /// Initiate a delayed transfer of admin rights to a new address (#423).
    ///
    /// This does **not** change the admin immediately. It records `new_admin`
    /// as pending; the transfer only takes effect once `new_admin` calls
    /// [`Self::accept_admin`] after [`Self::admin_transfer_delay`] has elapsed.
    /// The current admin can call [`Self::cancel_admin_transfer`] any time
    /// before acceptance to abort it.
    ///
    /// # Why a delay
    /// The previous immediate transfer meant a single compromised admin key
    /// could hand control to an attacker-controlled address in one
    /// transaction, with no window to notice or react. This now matches
    /// `learn-token`, which already used the delayed pattern.
    ///
    /// Calling this again before a pending transfer is accepted overwrites it
    /// with the new candidate and restarts the delay from now.
    ///
    /// # Arguments
    /// * `new_admin` - The new admin address
    ///
    /// # Panics
    /// * If the caller is not the current admin
    /// * If `new_admin` is the zero address
    pub fn transfer_admin(env: Env, new_admin: Address) {
        let admin = Self::require_stored_admin_auth(&env);

        let zero_address = chainlearn_shared::zero_address(&env);
        if new_admin == zero_address {
            panic!("cannot transfer admin to zero address");
        }

        let initiated_at = env.ledger().timestamp();
        let delay = Self::admin_transfer_delay(env.clone());
        types::write_entry(
            &env,
            &ProgressTrackerDataKey::PendingAdmin,
            &types::PendingAdminTransfer {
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
    }

    /// Complete a pending admin transfer once its delay has elapsed (#423).
    ///
    /// Must be called by the pending `new_admin` address, proving control of
    /// that key before it's granted admin rights.
    ///
    /// # Panics
    /// * If there is no pending admin transfer
    /// * If the caller is not the pending `new_admin`
    /// * If the delay has not yet elapsed
    pub fn accept_admin(env: Env) {
        let pending: types::PendingAdminTransfer = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::PendingAdmin)
            .expect("no pending admin transfer");
        pending.new_admin.require_auth();

        let delay = Self::admin_transfer_delay(env.clone());
        let ready_at = pending.initiated_at.saturating_add(delay);
        if env.ledger().timestamp() < ready_at {
            panic!("admin transfer delay has not elapsed");
        }

        let previous_admin: Address = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Admin)
            .expect("not initialized");
        types::write_entry(&env, &ProgressTrackerDataKey::Admin, &pending.new_admin);
        types::remove_entry(&env, &ProgressTrackerDataKey::PendingAdmin);

        // Hand over for real (#752): the outgoing admin's role entries (the
        // `Admin` grant from `initialize` plus any Pauser/Minter grant) go with
        // the key, so a compromised key keeps no residual power. Explicit
        // grants to *other* addresses survive a transfer; the new admin
        // manages them through the `Admin` key path in `has_role`.
        for role in [
            types::AdminRole::Admin,
            types::AdminRole::Minter,
            types::AdminRole::Pauser,
        ] {
            if types::has_explicit_role(&env, &previous_admin, &role) {
                types::revoke_role(&env, &previous_admin, &role);
                events::role_revoked(&env, &previous_admin, &role);
            }
        }

        events::admin_transfer_accepted(&env, &previous_admin, &pending.new_admin);
    }

    /// Cancel a pending admin transfer before it is accepted (#423).
    ///
    /// Admin only. The primary safeguard against a compromised admin key: the
    /// legitimate admin can abort an unauthorized `transfer_admin` call any
    /// time before the pending `new_admin` accepts it.
    ///
    /// # Panics
    /// * If the caller is not the current admin
    /// * If there is no pending admin transfer
    pub fn cancel_admin_transfer(env: Env) {
        let admin = Self::require_stored_admin_auth(&env);

        let pending: types::PendingAdminTransfer = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::PendingAdmin)
            .expect("no pending admin transfer");
        types::remove_entry(&env, &ProgressTrackerDataKey::PendingAdmin);

        events::admin_transfer_cancelled(&env, &admin, &pending.new_admin);
    }

    /// Returns the in-flight pending admin transfer, if any (#423).
    pub fn pending_admin(env: Env) -> Option<types::PendingAdminTransfer> {
        env.storage()
            .persistent()
            .get(&ProgressTrackerDataKey::PendingAdmin)
    }

    /// Returns the current admin-transfer delay, in seconds (#423).
    ///
    /// Clamped to [`types::MIN_ADMIN_TRANSFER_DELAY_SECONDS`] so a value
    /// stored before the minimum was enforced can never shorten the handoff
    /// guard below one hour, matching `learn-token` (#547).
    pub fn admin_transfer_delay(env: Env) -> u64 {
        env.storage()
            .persistent()
            .get(&ProgressTrackerDataKey::AdminTransferDelay)
            .unwrap_or(types::DEFAULT_ADMIN_TRANSFER_DELAY_SECONDS)
            .max(types::MIN_ADMIN_TRANSFER_DELAY_SECONDS)
    }

    /// Set the admin-transfer delay, in seconds. Admin only (#423).
    ///
    /// Applies to transfers initiated after this call; it does not change the
    /// deadline of a transfer already pending.
    ///
    /// # Panics
    /// * If the caller is not the current admin
    /// * If `delay_seconds` is below
    ///   [`types::MIN_ADMIN_TRANSFER_DELAY_SECONDS`] (3,600s): a zero or
    ///   near-zero delay would let a compromised admin key hand control to an
    ///   attacker before anyone monitoring the contract could react, which is
    ///   exactly what the two-step transfer exists to prevent (#547)
    pub fn set_admin_transfer_delay(env: Env, delay_seconds: u64) {
        Self::require_stored_admin_auth(&env);

        if delay_seconds < types::MIN_ADMIN_TRANSFER_DELAY_SECONDS {
            panic!("admin transfer delay is below the minimum");
        }

        types::write_entry(
            &env,
            &ProgressTrackerDataKey::AdminTransferDelay,
            &delay_seconds,
        );
    }

    // ── Progress Delegation (#222) ───────────────────────────────────────

    /// Delegate progress tracking for `learner` to `delegate`. Learner only.
    ///
    /// Once delegated, `delegate` may call the state-changing progress
    /// functions (`complete_module`, `batch_complete_module`,
    /// `submit_quiz_score`, `batch_submit_quiz_score`, `retake_quiz`) on
    /// `learner`'s behalf, authorizing with their own key instead of the
    /// learner's. This does not extend to enrollment (`enroll`) or to admin
    /// actions -- it is scoped to reporting progress a learner has already
    /// made, e.g. via a wallet-less companion app or an LMS integration
    /// acting for the learner.
    ///
    /// Calling this again while a delegation is already active replaces it
    /// with the new delegate.
    ///
    /// # Arguments
    /// * `learner` - The learner address (must authorize)
    /// * `delegate` - The address allowed to submit progress for `learner`
    ///
    /// # Examples
    ///
    /// ```ignore
    /// env.mock_all_auths();
    /// client.delegate_progress(&learner, &delegate);
    /// client.complete_module(&delegate, &course_id, &Symbol::new(&env, "mod_1"));
    /// ```
    pub fn delegate_progress(env: Env, learner: Address, delegate: Address) {
        Self::require_not_paused(&env);
        learner.require_auth();

        if delegate == learner || delegate == chainlearn_shared::zero_address(&env) {
            panic!("delegate must be a nonzero address different from learner");
        }

        types::write_entry(
            &env,
            &ProgressTrackerDataKey::DelegatedTo(learner.clone()),
            &delegate,
        );

        events::progress_delegated(&env, &learner, &delegate);
    }

    /// Revoke `learner`'s active progress delegation, if any. Learner only.
    ///
    /// After this, only `learner` themselves may call the state-changing
    /// progress functions for their own progress. A no-op is not treated as
    /// an error: revoking when there is no active delegation simply leaves
    /// the key absent.
    ///
    /// # Arguments
    /// * `learner` - The learner address (must authorize)
    ///
    /// # Examples
    ///
    /// ```ignore
    /// env.mock_all_auths();
    /// client.delegate_progress(&learner, &delegate);
    /// client.revoke_delegation(&learner);
    /// ```
    pub fn revoke_delegation(env: Env, learner: Address) {
        learner.require_auth();

        types::remove_entry(&env, &ProgressTrackerDataKey::DelegatedTo(learner.clone()));

        events::delegation_revoked(&env, &learner);
    }

    /// Returns the address `learner` has delegated progress tracking to, if
    /// any (#222).
    ///
    /// # Arguments
    /// * `learner` - The learner address
    pub fn delegated_to(env: Env, learner: Address) -> Option<Address> {
        env.storage()
            .persistent()
            .get(&ProgressTrackerDataKey::DelegatedTo(learner))
    }

    /// Authorize a state-changing progress call made by `caller` on behalf
    /// of `learner` (#222).
    ///
    /// `caller` always has to authorize -- this is unconditional, exactly
    /// like every other `require_auth()` call in this contract. What
    /// delegation changes is *whose* address is allowed to be `caller`:
    /// either `learner` themselves, or whoever `learner` has currently
    /// delegated to via [`Self::delegate_progress`]. Soroban's SDK has no
    /// way to ask "did address X authorize this call?" without panicking if
    /// the answer is no, so unlike the learner-only entry points
    /// (`complete_module` et al., unchanged), the delegate-aware entry
    /// points below take `caller` as an explicit argument -- the same
    /// shape this codebase already uses for `learn_token::transfer_from`'s
    /// `spender` and `learn_token::mint`'s `caller`.
    ///
    /// # Panics
    /// * If `caller` does not authorize the call
    /// * If `caller` is neither `learner` nor `learner`'s active delegate
    /// The single authorization predicate for primary-admin operations (#754):
    /// the stored `Admin` key must authorize the call.
    fn require_stored_admin_auth(env: &Env) -> Address {
        let admin: Address = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Admin)
            .expect("not initialized");
        admin.require_auth();
        admin
    }

    /// Same predicate as [`Self::require_stored_admin_auth`] for entry points
    /// that take an explicit `caller` (`upgrade`, `grant_role`, `revoke_role`):
    /// `caller` must authorize and be the primary admin (#754).
    fn require_primary_admin(env: &Env, caller: &Address) {
        caller.require_auth();
        let admin: Address = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Admin)
            .expect("not initialized");
        if *caller != admin {
            panic_with_error!(env, ContractError::NotAuthorized);
        }
    }

    fn require_quiz_grader(env: &Env, caller: &Address) {
        caller.require_auth();
        if !types::has_role(env, caller, &types::AdminRole::Admin)
            && !types::has_role(env, caller, &types::AdminRole::Minter)
        {
            panic_with_error!(env, ContractError::NotAuthorized);
        }
    }

    fn require_learner_or_delegate(env: &Env, caller: &Address, learner: &Address) {
        caller.require_auth();

        if caller == learner {
            return;
        }

        let delegated_to: Option<Address> = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::DelegatedTo(learner.clone()));

        match delegated_to {
            Some(delegate) if delegate == *caller => {}
            _ => panic!("caller is not the learner or their delegate"),
        }
    }

    /// Complete a module for `learner`, authorized by `caller` (#222).
    ///
    /// Identical to [`Self::complete_module`] except that the authorizing
    /// party is passed explicitly as `caller` and may be either `learner`
    /// or `learner`'s currently delegated address (see
    /// [`Self::require_learner_or_delegate`]). `complete_module` itself is
    /// unchanged and continues to require the learner's own signature.
    ///
    /// # Arguments
    /// * `caller` - The authorizing address: `learner` or their delegate
    /// * `learner` - The learner whose progress this updates
    /// * `course_id` - The course the module belongs to
    /// * `module_id` - The module to mark complete
    ///
    /// # Panics
    /// See [`Self::complete_module`] and [`Self::require_learner_or_delegate`].
    pub fn complete_module_for(
        env: Env,
        caller: Address,
        learner: Address,
        course_id: Symbol,
        module_id: Symbol,
    ) {
        Self::require_not_paused(&env);
        Self::require_learner_or_delegate(&env, &caller, &learner);

        let mut progress: ProgressInfo = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Progress(
                learner.clone(),
                course_id.clone(),
            ))
            .expect("not enrolled");

        let course: Course = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Course(course_id.clone()))
            .expect("course not found");

        Self::complete_module_in_place(
            &env,
            &learner,
            &course_id,
            &course,
            &mut progress,
            module_id,
        );

        types::write_entry(
            &env,
            &ProgressTrackerDataKey::Progress(learner.clone(), course_id.clone()),
            &progress,
        );
    }

    /// Batch-complete modules for `learner`, authorized by `caller` (#222).
    ///
    /// Identical to [`Self::batch_complete_module`] except that the
    /// authorizing party is passed explicitly as `caller` and may be either
    /// `learner` or `learner`'s currently delegated address. Same atomicity
    /// as `batch_complete_module`: any invalid module aborts the whole call.
    ///
    /// # Arguments
    /// * `caller` - The authorizing address: `learner` or their delegate
    /// * `learner` - The learner whose progress this updates
    /// * `course_id` - The course the modules belong to
    /// * `module_ids` - The modules to mark complete, in the order to apply them
    pub fn batch_complete_module_for(
        env: Env,
        caller: Address,
        learner: Address,
        course_id: Symbol,
        module_ids: Vec<Symbol>,
    ) {
        Self::require_not_paused(&env);
        Self::require_learner_or_delegate(&env, &caller, &learner);

        let mut progress: ProgressInfo = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Progress(
                learner.clone(),
                course_id.clone(),
            ))
            .expect("not enrolled");

        let course: Course = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Course(course_id.clone()))
            .expect("course not found");

        for module_id in module_ids.iter() {
            Self::complete_module_in_place(
                &env,
                &learner,
                &course_id,
                &course,
                &mut progress,
                module_id,
            );
        }

        types::write_entry(
            &env,
            &ProgressTrackerDataKey::Progress(learner.clone(), course_id.clone()),
            &progress,
        );
    }

    /// Submit a quiz score for `learner`, authorized by `caller` (#222).
    ///
    /// Identical to [`Self::submit_quiz_score`] except that the authorizing
    /// party is passed explicitly as `caller` and may be either `learner`
    /// or `learner`'s currently delegated address.
    ///
    /// # Arguments
    /// * `caller` - The authorizing address: `learner` or their delegate
    /// * `learner` - The learner whose progress this updates
    /// * `course_id` - The course the quiz belongs to
    /// * `quiz_id` - The quiz identifier
    /// * `score` - The score achieved (0-100)
    pub fn submit_quiz_score_for(
        env: Env,
        caller: Address,
        learner: Address,
        course_id: Symbol,
        quiz_id: Symbol,
        score: u32,
    ) {
        Self::require_not_paused(&env);
        Self::require_quiz_grader(&env, &caller);

        let mut progress: ProgressInfo = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Progress(
                learner.clone(),
                course_id.clone(),
            ))
            .expect("not enrolled");

        let course: Course = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Course(course_id.clone()))
            .expect("course not found");

        Self::submit_quiz_score_in_place(
            &env,
            &learner,
            &course_id,
            &course,
            &mut progress,
            quiz_id,
            score,
            true,
        );

        types::write_entry(
            &env,
            &ProgressTrackerDataKey::Progress(learner.clone(), course_id.clone()),
            &progress,
        );
    }

    /// Batch-submit quiz scores for `learner`, authorized by `caller` (#222).
    ///
    /// Identical to [`Self::batch_submit_quiz_score`] except that the
    /// authorizing party is passed explicitly as `caller` and may be either
    /// `learner` or `learner`'s currently delegated address. Same
    /// independent-processing semantics as `batch_submit_quiz_score`: an
    /// invalid entry is skipped rather than aborting the batch.
    ///
    /// # Arguments
    /// * `caller` - The authorizing address: `learner` or their delegate
    /// * `learner` - The learner whose progress this updates
    /// * `course_id` - The course the quizzes belong to
    /// * `quiz_scores` - `(quiz_id, score)` pairs to submit
    ///
    /// # Returns
    /// The quiz ids that were successfully submitted.
    pub fn batch_submit_quiz_score_for(
        env: Env,
        caller: Address,
        learner: Address,
        course_id: Symbol,
        quiz_scores: Vec<(Symbol, u32)>,
    ) -> Vec<Symbol> {
        Self::require_not_paused(&env);
        Self::require_quiz_grader(&env, &caller);

        let mut progress: ProgressInfo = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Progress(
                learner.clone(),
                course_id.clone(),
            ))
            .expect("not enrolled");

        let course: Course = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Course(course_id.clone()))
            .expect("course not found");

        let mut submitted = Vec::new(&env);
        for (quiz_id, score) in quiz_scores.iter() {
            let ok = Self::submit_quiz_score_in_place(
                &env,
                &learner,
                &course_id,
                &course,
                &mut progress,
                quiz_id.clone(),
                score,
                false,
            );
            if ok {
                submitted.push_back(quiz_id);
            }
        }

        types::write_entry(
            &env,
            &ProgressTrackerDataKey::Progress(learner.clone(), course_id.clone()),
            &progress,
        );

        submitted
    }

    /// Retake a quiz for `learner`, authorized by `caller` (#222).
    ///
    /// Identical to [`Self::retake_quiz`] except that the authorizing party
    /// is passed explicitly as `caller` and may be either `learner` or
    /// `learner`'s currently delegated address.
    ///
    /// # Arguments
    /// * `caller` - The authorizing address: `learner` or their delegate
    /// * `learner` - The learner whose progress this updates
    /// * `course_id` - The course the quiz belongs to
    /// * `quiz_id` - The quiz being retaken
    /// * `new_score` - The improved score (0-100, strictly greater than the
    ///   score already recorded)
    pub fn retake_quiz_for(
        env: Env,
        caller: Address,
        learner: Address,
        course_id: Symbol,
        quiz_id: Symbol,
        new_score: u32,
    ) {
        Self::require_not_paused(&env);
        Self::require_quiz_grader(&env, &caller);
        Self::retake_quiz_in_place(&env, &learner, &course_id, quiz_id, new_score);
    }

    // ── Upgradeability ────────────────────────────────────────────────────────

    /// Upgrade the contract to a new Wasm code. Primary admin only (#551, #754).
    ///
    /// # Arguments
    /// * `caller` - The admin performing the upgrade (must authorize)
    /// * `new_wasm_hash` - Hash of the already-uploaded wasm to install
    pub fn upgrade(env: Env, caller: Address, new_wasm_hash: BytesN<32>) {
        // Emergency upgrades remain available while paused.
        Self::require_primary_admin(&env, &caller);

        env.deployer()
            .update_current_contract_wasm(new_wasm_hash.clone());

        types::write_entry(&env, &ProgressTrackerDataKey::WasmHash, &new_wasm_hash);

        let mut version: u32 = env
            .storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Version)
            .unwrap_or(0);
        version += 1;
        types::write_entry(&env, &ProgressTrackerDataKey::Version, &version);

        events::upgraded(&env, &new_wasm_hash, version);
    }

    /// Grant a role to an address. Primary admin only (#551, #754).
    ///
    /// # Arguments
    /// * `caller` - The admin granting the role (must authorize)
    /// * `address` - The address to receive the role
    /// * `role` - The role to grant
    pub fn grant_role(env: Env, caller: Address, address: Address, role: types::AdminRole) {
        Self::require_not_paused(&env);
        Self::require_primary_admin(&env, &caller);
        types::grant_role(&env, &address, &role);
        events::role_granted(&env, &address, &role);
    }

    /// Revoke a role from an address. Primary admin only (#551, #754).
    ///
    /// # Arguments
    /// * `caller` - The admin revoking the role (must authorize)
    /// * `address` - The address to lose the role
    /// * `role` - The role to revoke
    pub fn revoke_role(env: Env, caller: Address, address: Address, role: types::AdminRole) {
        // Role revocation remains available while paused for incident response.
        Self::require_primary_admin(&env, &caller);
        types::revoke_role(&env, &address, &role);
        events::role_revoked(&env, &address, &role);
    }

    /// Check whether an address has a specific role (#551).
    ///
    /// # Arguments
    /// * `address` - The address to check
    /// * `role` - The role to check
    pub fn has_role(env: Env, address: Address, role: types::AdminRole) -> bool {
        types::has_role(&env, &address, &role)
    }

    /// Wasm hash the contract was most recently upgraded to, or `None` if
    /// it has never been upgraded.
    pub fn wasm_hash(env: Env) -> Option<BytesN<32>> {
        env.storage()
            .persistent()
            .get(&ProgressTrackerDataKey::WasmHash)
    }

    /// Number of times the contract has been upgraded via `upgrade()`.
    /// Starts at `0` for a never-upgraded contract.
    pub fn upgrade_version(env: Env) -> u32 {
        env.storage()
            .persistent()
            .get(&ProgressTrackerDataKey::Version)
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::{
        testutils::{Address as _, Events as _, Ledger as _},
        vec, IntoVal,
    };

    fn setup_contract(env: &Env) -> (Address, Address) {
        let admin = Address::generate(env);
        let contract_id = env.register_contract(None, ProgressTracker);
        let client = ProgressTrackerClient::new(env, &contract_id);
        client.initialize(&admin);
        (admin, contract_id)
    }

    fn create_test_course(env: &Env, client: &ProgressTrackerClient) -> Symbol {
        let course_id = Symbol::new(env, "rust_101");
        let mut module_ids = Vec::new(env);
        module_ids.push_back(Symbol::new(env, "mod_1"));
        module_ids.push_back(Symbol::new(env, "mod_2"));
        module_ids.push_back(Symbol::new(env, "mod_3"));
        let mut quiz_ids = Vec::new(env);
        quiz_ids.push_back(Symbol::new(env, "quiz_1"));
        quiz_ids.push_back(Symbol::new(env, "quiz_2"));
        client.create_course(&course_id, &3, &2, &module_ids, &quiz_ids);
        course_id
    }

    // ── Issue #107: initialize() stores contract name/version metadata ──────

    #[test]
    fn test_initialize_rejects_zero_address() {
        let env = Env::default();
        let contract_id = env.register_contract(None, ProgressTracker);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        let zero = chainlearn_shared::zero_address(&env);
        assert_eq!(
            client.try_initialize(&zero),
            Ok(Err(ContractError::InvalidAddress))
        );
    }

    #[test]
    fn test_initialize_stores_contract_metadata() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        let metadata = client.contract_metadata();
        assert_eq!(
            metadata.metadata.name,
            soroban_sdk::String::from_str(&env, "progress-tracker")
        );
        assert_eq!(
            metadata.metadata.version,
            soroban_sdk::String::from_str(&env, chainlearn_shared::CONTRACT_VERSION)
        );
    }

    // ── Issue #219: on-chain upgrade counter ─────────────────────────────

    #[test]
    fn test_contract_version_starts_at_zero() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        assert_eq!(client.contract_version(), 0);
    }

    #[test]
    fn test_contract_metadata_includes_version() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        let metadata = client.contract_metadata();
        assert_eq!(metadata.version, 0);
        assert_eq!(metadata.version, client.contract_version());
    }

    // ── Issue #108: course_exists lets other contracts validate course_id ───

    #[test]
    fn test_course_exists() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        assert!(!client.course_exists(&Symbol::new(&env, "ghost_course")));

        let course_id = create_test_course(&env, &client);
        assert!(client.course_exists(&course_id));
    }

    // ── Issue #235: course content hash verification ─────────────────────

    #[test]
    fn test_course_content_hash_defaults_to_unset() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);

        assert_eq!(client.get_course_content_hash(&course_id), None);
    }

    #[test]
    fn test_set_and_query_course_content_hash() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let hash = Bytes::from_slice(&env, b"abc123");

        client.set_course_content_hash(&course_id, &Some(hash.clone()));

        assert_eq!(
            client.get_course_content_hash(&course_id),
            Some(hash.clone())
        );
        assert_eq!(client.get_course(&course_id).content_hash, Some(hash));
    }

    #[test]
    fn test_course_content_hash_can_be_updated() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);

        client.set_course_content_hash(&course_id, &Some(Bytes::from_slice(&env, b"v1")));
        client.set_course_content_hash(&course_id, &Some(Bytes::from_slice(&env, b"v2")));

        assert_eq!(
            client.get_course_content_hash(&course_id),
            Some(Bytes::from_slice(&env, b"v2"))
        );
    }

    #[test]
    fn test_enroll_without_hash_is_unaffected_by_verification() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        client.set_course_content_hash(&course_id, &Some(Bytes::from_slice(&env, b"abc123")));

        // Plain `enroll` never verifies, so a set hash does not block it.
        let learner = Address::generate(&env);
        client.enroll(&learner, &course_id);

        assert_eq!(
            client.get_progress(&learner, &course_id).overall_progress,
            0
        );
    }

    #[test]
    fn test_enroll_checked_accepts_matching_hash() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let hash = Bytes::from_slice(&env, b"abc123");
        client.set_course_content_hash(&course_id, &Some(hash.clone()));

        let learner = Address::generate(&env);
        client.enroll_checked(&learner, &course_id, &Some(hash));

        assert_eq!(
            client.get_progress(&learner, &course_id).overall_progress,
            0
        );
    }

    #[test]
    #[should_panic(expected = "course content hash mismatch")]
    fn test_enroll_checked_rejects_mismatched_hash() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        client.set_course_content_hash(&course_id, &Some(Bytes::from_slice(&env, b"abc123")));

        let learner = Address::generate(&env);
        client.enroll_checked(
            &learner,
            &course_id,
            &Some(Bytes::from_slice(&env, b"wrong")),
        );
    }

    #[test]
    fn test_enroll_checked_skips_verification_when_hash_unset() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);

        // Course has no hash set, so verification is skipped even though the
        // caller supplied one -- verification is optional.
        let learner = Address::generate(&env);
        client.enroll_checked(
            &learner,
            &course_id,
            &Some(Bytes::from_slice(&env, b"anything")),
        );

        assert_eq!(
            client.get_progress(&learner, &course_id).overall_progress,
            0
        );
    }

    #[test]
    fn test_enroll_checked_with_none_skips_verification() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        client.set_course_content_hash(&course_id, &Some(Bytes::from_slice(&env, b"abc123")));

        let learner = Address::generate(&env);
        client.enroll_checked(&learner, &course_id, &None);

        assert_eq!(
            client.get_progress(&learner, &course_id).overall_progress,
            0
        );
    }

    #[test]
    #[should_panic(expected = "contract is paused")]
    fn test_enroll_checked_panics_when_paused() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);

        client.pause(&admin);
        client.enroll_checked(&learner, &course_id, &None);
    }

    // ── Issue #265: course last updated timestamp ───────────────────────

    #[test]
    fn test_course_updated_at_defaults_to_creation_time() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        env.ledger().with_mut(|l| l.timestamp = 42_000);
        let course_id = create_test_course(&env, &client);

        // Fresh courses are stamped with the block time at creation (#265).
        assert_eq!(client.get_course(&course_id).updated_at, 42_000);
    }

    #[test]
    fn test_course_updated_at_changes_on_modification() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);

        let created_at = client.get_course(&course_id).updated_at;

        // Version bump refreshes the timestamp (#245 + #265).
        env.ledger().with_mut(|l| l.timestamp = created_at + 1000);
        client.update_course_version(&course_id, &2);
        let after_version = client.get_course(&course_id).updated_at;
        assert_eq!(after_version, created_at + 1000);
        assert!(after_version > created_at);

        // Content hash update refreshes the timestamp (#235 + #265).
        env.ledger()
            .with_mut(|l| l.timestamp = after_version + 1000);
        client.set_course_content_hash(&course_id, &Some(Bytes::from_slice(&env, b"abc123")));
        let after_hash = client.get_course(&course_id).updated_at;
        assert!(after_hash > after_version);

        // Prerequisite changes refresh the timestamp (#231 + #265).
        env.ledger().with_mut(|l| l.timestamp = after_hash + 1000);
        client.set_prerequisites(&course_id, &Vec::new(&env));
        let after_prereqs = client.get_course(&course_id).updated_at;
        assert!(after_prereqs > after_hash);

        // Archiving refreshes the timestamp (#210 + #265).
        env.ledger()
            .with_mut(|l| l.timestamp = after_prereqs + 1000);
        client.archive_course(&course_id);
        let after_archive = client.get_course(&course_id).updated_at;
        assert!(after_archive > after_prereqs);
    }

    #[test]
    fn test_course_updated_at_is_queryable_via_get_course() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        env.ledger().with_mut(|l| l.timestamp = 77_000);
        let course_id = create_test_course(&env, &client);

        // Course queries surface the freshness signal (#265).
        assert_eq!(client.get_course(&course_id).updated_at, 77_000);
    }

    // ── Issue #34: verified course score ─────────────────────────────────

    #[test]
    fn test_get_course_score_single_quiz() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);
        client.enroll(&learner, &course_id);
        client.submit_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_1"), &73);

        assert_eq!(client.get_course_score(&learner, &course_id), 73);
    }

    #[test]
    fn test_get_course_score_averages_submitted_quizzes() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);
        client.enroll(&learner, &course_id);
        client.submit_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_1"), &80);
        client.submit_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_2"), &90);

        assert_eq!(client.get_course_score(&learner, &course_id), 85);
    }

    #[test]
    fn test_get_course_score_floors_the_average() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);
        client.enroll(&learner, &course_id);
        // (80 + 91) / 2 = 85.5 -> 85
        client.submit_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_1"), &80);
        client.submit_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_2"), &91);

        assert_eq!(client.get_course_score(&learner, &course_id), 85);
    }

    #[test]
    fn test_get_course_score_is_per_learner() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let strong = Address::generate(&env);
        let weak = Address::generate(&env);

        client.enroll(&strong, &course_id);
        client.enroll(&weak, &course_id);
        client.submit_quiz_score(&strong, &course_id, &Symbol::new(&env, "quiz_1"), &95);
        client.submit_quiz_score(&weak, &course_id, &Symbol::new(&env, "quiz_1"), &55);

        assert_eq!(client.get_course_score(&strong, &course_id), 95);
        assert_eq!(client.get_course_score(&weak, &course_id), 55);
    }

    #[test]
    fn test_get_course_score_returns_zero_without_submissions() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);
        client.enroll(&learner, &course_id);

        assert_eq!(client.get_course_score(&learner, &course_id), 0);
    }

    #[test]
    #[should_panic(expected = "not enrolled")]
    fn test_get_course_score_for_unenrolled_learner_panics() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let stranger = Address::generate(&env);

        client.get_course_score(&stranger, &course_id);
    }

    #[test]
    fn test_enroll_and_get_progress() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);

        client.enroll(&learner, &course_id);
        let progress = client.get_progress(&learner, &course_id);

        assert_eq!(progress.overall_progress, 0);
        assert!(!progress.eligible_for_credential);
    }

    #[test]
    fn test_complete_module() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);

        client.enroll(&learner, &course_id);
        client.complete_module(&learner, &course_id, &Symbol::new(&env, "mod_1"));

        let progress = client.get_progress(&learner, &course_id);
        assert!(progress.overall_progress > 0);
    }

    #[test]
    fn test_submit_quiz_score() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);

        client.enroll(&learner, &course_id);
        client.submit_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_1"), &85);

        let progress = client.get_progress(&learner, &course_id);
        assert_eq!(progress.quizzes_submitted, 1);
        assert_eq!(progress.total_quiz_score, 85);
        assert_eq!(
            client.get_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_1")),
            85
        );
    }

    #[test]
    fn test_export_progress() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);

        client.enroll(&learner, &course_id);
        client.complete_module(&learner, &course_id, &Symbol::new(&env, "mod_1"));
        client.submit_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_1"), &85);

        let export = client.export_progress(&learner, &course_id);

        assert!(export.enrolled);
        assert_eq!(export.total_modules, 3);
        assert_eq!(export.modules_completed_bitmap, 1);
        assert_eq!(export.quizzes_submitted, 1);
        assert_eq!(export.total_quiz_score, 85);
        assert_eq!(export.quiz_scores.len(), 1);
        assert_eq!(
            export.quiz_scores.get(0).unwrap().quiz_id,
            Symbol::new(&env, "quiz_1")
        );
        assert_eq!(export.quiz_scores.get(0).unwrap().score, 85);
        assert!(!export.eligible_for_credential);

        let progress = client.get_progress(&learner, &course_id);
        assert_eq!(export.overall_progress, progress.overall_progress);
        assert_eq!(export.enrolled_at, progress.enrolled_at);
    }

    #[test]
    fn test_export_progress_omits_unsubmitted_quizzes() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);

        client.enroll(&learner, &course_id);
        client.submit_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_1"), &70);
        // quiz_2 is never submitted.

        let export = client.export_progress(&learner, &course_id);

        assert_eq!(export.quiz_scores.len(), 1);
        assert_eq!(
            export.quiz_scores.get(0).unwrap().quiz_id,
            Symbol::new(&env, "quiz_1")
        );
    }

    #[test]
    #[should_panic(expected = "not enrolled")]
    fn test_export_progress_not_enrolled() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);

        client.export_progress(&learner, &course_id);
    }

    #[test]
    fn test_eligibility_after_completion() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);

        client.enroll(&learner, &course_id);

        // Complete all modules
        client.complete_module(&learner, &course_id, &Symbol::new(&env, "mod_1"));
        client.complete_module(&learner, &course_id, &Symbol::new(&env, "mod_2"));
        client.complete_module(&learner, &course_id, &Symbol::new(&env, "mod_3"));

        // Submit all quizzes with passing scores
        client.submit_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_1"), &80);
        client.submit_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_2"), &70);

        let progress = client.get_progress(&learner, &course_id);
        assert!(progress.eligible_for_credential);
        assert_eq!(progress.overall_progress, 92);
    }

    #[test]
    #[should_panic(expected = "not enrolled")]
    fn test_get_progress_not_enrolled() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);

        client.get_progress(&learner, &course_id);
    }

    #[test]
    #[should_panic(expected = "already enrolled")]
    fn test_double_enroll() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);

        client.enroll(&learner, &course_id);
        client.enroll(&learner, &course_id); // should panic
    }

    #[test]
    #[should_panic(expected = "course already exists")]
    fn test_create_course_rejects_duplicate() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);

        // Try to create a course with the same ID — should panic
        let mut module_ids = Vec::new(&env);
        module_ids.push_back(Symbol::new(&env, "mod_a"));
        let mut quiz_ids = Vec::new(&env);
        quiz_ids.push_back(Symbol::new(&env, "quiz_a"));
        client.create_course(&course_id, &1, &1, &module_ids, &quiz_ids);
    }

    /// #425: the same quiz ID listed twice makes score submission ambiguous.
    #[test]
    #[should_panic(expected = "duplicate quiz_id found")]
    fn test_create_course_rejects_duplicate_quiz_ids() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let mut module_ids = Vec::new(&env);
        module_ids.push_back(Symbol::new(&env, "mod_a"));
        let mut quiz_ids = Vec::new(&env);
        quiz_ids.push_back(Symbol::new(&env, "quiz_a"));
        quiz_ids.push_back(Symbol::new(&env, "quiz_b"));
        quiz_ids.push_back(Symbol::new(&env, "quiz_a"));
        client.create_course(
            &Symbol::new(&env, "dup_quiz"),
            &1,
            &3,
            &module_ids,
            &quiz_ids,
        );
    }

    #[test]
    fn test_create_course_accepts_distinct_quiz_ids() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let mut module_ids = Vec::new(&env);
        module_ids.push_back(Symbol::new(&env, "mod_a"));
        let mut quiz_ids = Vec::new(&env);
        quiz_ids.push_back(Symbol::new(&env, "quiz_a"));
        quiz_ids.push_back(Symbol::new(&env, "quiz_b"));
        let course_id = Symbol::new(&env, "distinct");
        client.create_course(&course_id, &1, &2, &module_ids, &quiz_ids);
        assert_eq!(client.get_course(&course_id).quiz_ids, quiz_ids);
    }

    /// #83: a quiz result is written once, under its own key. ProgressInfo
    /// only carries the aggregates derived from it.
    #[test]
    fn test_quiz_result_not_duplicated_in_progress() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);

        client.enroll(&learner, &course_id);
        client.submit_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_1"), &60);
        client.submit_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_2"), &90);

        // Each result is still retrievable from its own storage key.
        assert_eq!(
            client.get_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_1")),
            60
        );
        assert_eq!(
            client.get_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_2")),
            90
        );

        let progress = client.get_progress(&learner, &course_id);
        assert_eq!(progress.quizzes_submitted, 2);
        assert_eq!(progress.total_quiz_score, 150);
        // Average 75 → 75 * 30 / 100 = 22, no modules completed.
        assert_eq!(progress.overall_progress, 22);
    }

    /// #86: eligibility requires enrollment, checked before course data.
    #[test]
    #[should_panic(expected = "not enrolled")]
    fn test_is_eligible_rejects_unenrolled_learner() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);

        client.is_eligible_for_credential(&learner, &course_id);
    }

    #[test]
    fn test_is_eligible_for_enrolled_learner() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);

        client.enroll(&learner, &course_id);
        assert!(!client.is_eligible_for_credential(&learner, &course_id));

        client.complete_module(&learner, &course_id, &Symbol::new(&env, "mod_1"));
        client.complete_module(&learner, &course_id, &Symbol::new(&env, "mod_2"));
        client.complete_module(&learner, &course_id, &Symbol::new(&env, "mod_3"));
        client.submit_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_1"), &80);
        client.submit_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_2"), &70);

        assert!(client.is_eligible_for_credential(&learner, &course_id));
    }

    /// #94: course_created event must include module_ids so indexers can
    /// reconstruct the full course structure without extra storage reads.
    #[test]
    fn test_create_course_event_emitted() {
        let env = Env::default();
        env.mock_all_auths();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        let course_id = Symbol::new(&env, "sol_201");
        let mut module_ids = Vec::new(&env);
        module_ids.push_back(Symbol::new(&env, "mod_a"));
        module_ids.push_back(Symbol::new(&env, "mod_b"));
        let mut quiz_ids = Vec::new(&env);
        quiz_ids.push_back(Symbol::new(&env, "quiz_a"));

        client.create_course(&course_id, &2, &1, &module_ids, &quiz_ids);

        // Verify at least one event was emitted (the course_created event).
        // The event now carries (course_id, total_modules, total_quizzes, module_ids)
        // so indexers can reconstruct the full module list without additional reads.
        let events = env.events().all();
        assert!(!events.is_empty(), "course_created event must be emitted");
    }

    /// #85: get_quiz_score reads without cloning; an unsubmitted quiz panics.
    #[test]
    #[should_panic(expected = "quiz not submitted")]
    fn test_get_quiz_score_unsubmitted() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);

        client.enroll(&learner, &course_id);
        client.get_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_1"));
    }

    /// #95: enroll's event carries the enrollment timestamp, so indexers
    /// don't have to follow up with a get_progress call to learn it.
    #[test]
    fn test_enroll_event_includes_timestamp() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);

        env.ledger().with_mut(|l| l.timestamp = 12345);
        client.enroll(&learner, &course_id);

        let progress = client.get_progress(&learner, &course_id);
        assert_eq!(progress.enrolled_at, 12345);

        let all = env.events().all();
        let last = all.last().expect("no events emitted");
        assert_eq!(
            vec![&env, last],
            vec![
                &env,
                (
                    contract_id,
                    (
                        Symbol::new(&env, "enrolled"),
                        learner.clone(),
                        course_id.clone()
                    )
                        .into_val(&env),
                    (12345u64,).into_val(&env),
                )
            ]
        );
    }

    /// #96: credential_eligible fires exactly on the false -> true flip, not
    /// on every write, so indexers don't have to poll get_progress.
    #[test]
    fn test_credential_eligible_event_emitted_on_flip_to_true() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);

        client.enroll(&learner, &course_id);
        client.complete_module(&learner, &course_id, &Symbol::new(&env, "mod_1"));
        client.complete_module(&learner, &course_id, &Symbol::new(&env, "mod_2"));

        // Not yet eligible (mod_3 and both quizzes still missing) -- the last
        // event so far must be module_completed, not credential_eligible.
        let all = env.events().all();
        let last = all.last().expect("no events emitted");
        assert_eq!(
            vec![&env, last],
            vec![
                &env,
                (
                    contract_id.clone(),
                    (
                        Symbol::new(&env, "module_completed"),
                        learner.clone(),
                        course_id.clone()
                    )
                        .into_val(&env),
                    (Symbol::new(&env, "mod_2"), 46u32).into_val(&env),
                )
            ]
        );
        let events_before_eligible = all.len();

        client.complete_module(&learner, &course_id, &Symbol::new(&env, "mod_3"));
        client.submit_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_1"), &80);
        // The submission that completes every requirement must publish
        // credential_eligible as the final event.
        client.submit_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_2"), &70);

        let all = env.events().all();
        let last = all.last().expect("no events emitted");
        assert_eq!(
            vec![&env, last],
            vec![
                &env,
                (
                    contract_id,
                    (
                        Symbol::new(&env, "credential_eligible"),
                        learner.clone(),
                        course_id.clone()
                    )
                        .into_val(&env),
                    ().into_val(&env),
                )
            ]
        );
        // module_completed + quiz_submitted x2 + credential_eligible = 4 new events.
        assert_eq!(all.len(), events_before_eligible + 4);
    }

    /// #97: Course carries module_ids (mirroring quiz_ids), so complete_module
    /// only reads one storage key for course configuration instead of two.
    #[test]
    fn test_course_carries_module_ids() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);

        let course = client.get_course(&course_id);
        assert_eq!(course.module_ids.len(), 3);
        assert_eq!(
            course.module_ids.get(0).unwrap(),
            Symbol::new(&env, "mod_1")
        );
        assert_eq!(
            course.module_ids.get(2).unwrap(),
            Symbol::new(&env, "mod_3")
        );

        let learner = Address::generate(&env);
        client.enroll(&learner, &course_id);
        client.complete_module(&learner, &course_id, &Symbol::new(&env, "mod_1"));
        let progress = client.get_progress(&learner, &course_id);
        assert!(progress.overall_progress > 0);
    }

    /// #98: is_eligible_for_credential serves the cached field on ProgressInfo
    /// instead of re-deriving it from Course + ModuleCompleted on every read.
    #[test]
    fn test_is_eligible_for_credential_returns_cached_field() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);

        client.enroll(&learner, &course_id);
        assert!(!client.is_eligible_for_credential(&learner, &course_id));

        // Flip the cached field directly, without completing any module or
        // quiz. If the getter recomputed from scratch it would still report
        // false; it must report the cached field instead.
        let mut progress = client.get_progress(&learner, &course_id);
        progress.eligible_for_credential = true;
        env.as_contract(&contract_id, || {
            env.storage().persistent().set(
                &ProgressTrackerDataKey::Progress(learner.clone(), course_id.clone()),
                &progress,
            );
        });

        assert!(client.is_eligible_for_credential(&learner, &course_id));
    }

    // ── Issue #231: course prerequisites ──────────────────────────────────

    /// Register a second, single-module/single-quiz course, used as a
    /// prerequisite in the tests below.
    fn create_prereq_course(env: &Env, client: &ProgressTrackerClient, name: &str) -> Symbol {
        let course_id = Symbol::new(env, name);
        let mut module_ids = Vec::new(env);
        module_ids.push_back(Symbol::new(env, "p_mod_1"));
        let mut quiz_ids = Vec::new(env);
        quiz_ids.push_back(Symbol::new(env, "p_quiz_1"));
        client.create_course(&course_id, &1, &1, &module_ids, &quiz_ids);
        course_id
    }

    /// Take `learner` all the way to credential eligibility in a course built
    /// by [`create_prereq_course`].
    fn complete_prereq_course(
        client: &ProgressTrackerClient,
        env: &Env,
        learner: &Address,
        course_id: &Symbol,
    ) {
        client.enroll(learner, course_id);
        client.complete_module(learner, course_id, &Symbol::new(env, "p_mod_1"));
        client.submit_quiz_score(learner, course_id, &Symbol::new(env, "p_quiz_1"), &90);
        assert!(client.is_eligible_for_credential(learner, course_id));
    }

    #[test]
    fn test_courses_have_no_prerequisites_by_default() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);

        assert_eq!(client.get_prerequisites(&course_id).len(), 0);
        assert_eq!(client.get_course(&course_id).prerequisites.len(), 0);
    }

    #[test]
    fn test_set_and_get_prerequisites() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let advanced = create_test_course(&env, &client);
        let basics = create_prereq_course(&env, &client, "rust_basics");

        let mut prereqs = Vec::new(&env);
        prereqs.push_back(basics.clone());
        client.set_prerequisites(&advanced, &prereqs);

        assert_eq!(client.get_prerequisites(&advanced), prereqs);
        // Prerequisites are queryable from the Course struct too.
        assert_eq!(client.get_course(&advanced).prerequisites, prereqs);
    }

    #[test]
    fn test_set_prerequisites_emits_event() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let advanced = create_test_course(&env, &client);
        let basics = create_prereq_course(&env, &client, "rust_basics");

        let mut prereqs = Vec::new(&env);
        prereqs.push_back(basics);
        client.set_prerequisites(&advanced, &prereqs);

        let events = env.events().all();
        let (_, topics, _) = events.last().unwrap();
        assert_eq!(
            topics,
            (Symbol::new(&env, "prerequisites_set"), advanced).into_val(&env)
        );
    }

    #[test]
    fn test_set_prerequisites_replaces_previous_list() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let advanced = create_test_course(&env, &client);
        let basics = create_prereq_course(&env, &client, "rust_basics");

        let mut prereqs = Vec::new(&env);
        prereqs.push_back(basics);
        client.set_prerequisites(&advanced, &prereqs);
        assert_eq!(client.get_prerequisites(&advanced).len(), 1);

        // An empty list clears the requirement.
        client.set_prerequisites(&advanced, &Vec::new(&env));
        assert_eq!(client.get_prerequisites(&advanced).len(), 0);
    }

    #[test]
    #[should_panic(expected = "prerequisite not completed")]
    fn test_enroll_rejects_learner_without_prerequisite() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let advanced = create_test_course(&env, &client);
        let basics = create_prereq_course(&env, &client, "rust_basics");

        let mut prereqs = Vec::new(&env);
        prereqs.push_back(basics);
        client.set_prerequisites(&advanced, &prereqs);

        // Never enrolled in the prerequisite at all.
        let learner = Address::generate(&env);
        client.enroll(&learner, &advanced);
    }

    #[test]
    #[should_panic(expected = "prerequisite not completed")]
    fn test_enroll_rejects_learner_with_incomplete_prerequisite() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let advanced = create_test_course(&env, &client);
        let basics = create_prereq_course(&env, &client, "rust_basics");

        let mut prereqs = Vec::new(&env);
        prereqs.push_back(basics.clone());
        client.set_prerequisites(&advanced, &prereqs);

        // Enrolled in the prerequisite but not finished: the module is done
        // and the quiz is not, so eligibility is still false.
        let learner = Address::generate(&env);
        client.enroll(&learner, &basics);
        client.complete_module(&learner, &basics, &Symbol::new(&env, "p_mod_1"));

        client.enroll(&learner, &advanced);
    }

    #[test]
    fn test_enroll_allows_learner_who_completed_prerequisite() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let advanced = create_test_course(&env, &client);
        let basics = create_prereq_course(&env, &client, "rust_basics");

        let mut prereqs = Vec::new(&env);
        prereqs.push_back(basics.clone());
        client.set_prerequisites(&advanced, &prereqs);

        let learner = Address::generate(&env);
        complete_prereq_course(&client, &env, &learner, &basics);

        client.enroll(&learner, &advanced);
        assert_eq!(client.get_progress(&learner, &advanced).overall_progress, 0);
    }

    #[test]
    #[should_panic(expected = "prerequisite not completed")]
    fn test_enroll_requires_every_prerequisite() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let advanced = create_test_course(&env, &client);
        let basics = create_prereq_course(&env, &client, "rust_basics");

        // A second prerequisite the learner never touches.
        let extra = Symbol::new(&env, "rust_extra");
        let mut extra_modules = Vec::new(&env);
        extra_modules.push_back(Symbol::new(&env, "e_mod_1"));
        let mut extra_quizzes = Vec::new(&env);
        extra_quizzes.push_back(Symbol::new(&env, "e_quiz_1"));
        client.create_course(&extra, &1, &1, &extra_modules, &extra_quizzes);

        let mut prereqs = Vec::new(&env);
        prereqs.push_back(basics.clone());
        prereqs.push_back(extra);
        client.set_prerequisites(&advanced, &prereqs);

        let learner = Address::generate(&env);
        complete_prereq_course(&client, &env, &learner, &basics);

        client.enroll(&learner, &advanced);
    }

    #[test]
    #[should_panic(expected = "prerequisite not completed")]
    fn test_enroll_rejects_course_with_nonexistent_prerequisite() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let advanced = create_test_course(&env, &client);

        // set_prerequisites validates that every prerequisite course exists,
        // so a nonexistent one can't be set through the public API (#636).
        // Write the bogus prerequisite directly into storage to exercise
        // enrollment's own defensive check.
        let mut course = client.get_course(&advanced);
        course
            .prerequisites
            .push_back(Symbol::new(&env, "ghost_course"));
        env.as_contract(&contract_id, || {
            types::write_entry(
                &env,
                &ProgressTrackerDataKey::Course(advanced.clone()),
                &course,
            );
        });

        let learner = Address::generate(&env);
        client.enroll(&learner, &advanced);
    }

    #[test]
    fn test_enroll_unaffected_when_course_has_no_prerequisites() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);

        client.enroll(&learner, &course_id);
        assert_eq!(
            client.get_progress(&learner, &course_id).overall_progress,
            0
        );
    }

    // ── Course archiving edge cases (#637) ────────────────────────────────

    #[test]
    #[should_panic(expected = "course already archived")]
    fn test_archiving_already_archived_course_panics() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);

        client.archive_course(&course_id);
        client.archive_course(&course_id);
    }

    #[test]
    #[should_panic(expected = "course is archived")]
    fn test_enrolling_in_archived_course_panics() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        client.archive_course(&course_id);

        let learner = Address::generate(&env);
        client.enroll(&learner, &course_id);
    }

    #[test]
    fn test_completing_modules_in_archived_course_still_works() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);

        // Enroll before the course is archived.
        client.enroll(&learner, &course_id);
        client.archive_course(&course_id);

        // Existing progress is preserved: module completion still works for
        // an already-enrolled learner even after the course is archived.
        client.complete_module(&learner, &course_id, &Symbol::new(&env, "mod_1"));
        assert!(client.get_progress(&learner, &course_id).overall_progress > 0);
    }

    #[test]
    fn test_submitting_quiz_scores_in_archived_course_still_works() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);

        client.enroll(&learner, &course_id);
        client.archive_course(&course_id);

        client.submit_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_1"), &90);
        assert_eq!(
            client.get_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_1")),
            90
        );
    }

    #[test]
    fn test_archive_course_emits_course_archived_event() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);

        client.archive_course(&course_id);

        let events = env.events().all();
        let (_, topics, _) = events.last().unwrap();
        assert_eq!(
            topics,
            (Symbol::new(&env, "course_archived"), course_id).into_val(&env)
        );
    }

    // ─── Issue #762: unarchive_course ───────────────────────────────────

    #[test]
    fn test_unarchive_course_restores_enrollment() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        client.archive_course(&course_id);

        let learner = Address::generate(&env);
        assert!(client.try_enroll(&learner, &course_id).is_err());

        client.unarchive_course(&course_id);
        client.enroll(&learner, &course_id);
    }

    #[test]
    #[should_panic(expected = "course not archived")]
    fn test_unarchiving_non_archived_course_panics() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        client.unarchive_course(&course_id);
    }

    #[test]
    fn test_unarchive_course_emits_course_unarchived_event() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        client.archive_course(&course_id);
        client.unarchive_course(&course_id);

        let events = env.events().all();
        let (_, topics, _) = events.last().unwrap();
        assert_eq!(
            topics,
            (Symbol::new(&env, "course_unarchived"), course_id).into_val(&env)
        );
    }

    #[test]
    #[should_panic(expected = "prerequisite course not found")]
    fn test_set_prerequisites_rejects_unknown_course() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let advanced = create_test_course(&env, &client);

        let mut prereqs = Vec::new(&env);
        prereqs.push_back(Symbol::new(&env, "ghost_course"));
        client.set_prerequisites(&advanced, &prereqs);
    }

    #[test]
    #[should_panic(expected = "course cannot be its own prerequisite")]
    fn test_set_prerequisites_rejects_self_reference() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);

        let mut prereqs = Vec::new(&env);
        prereqs.push_back(course_id.clone());
        client.set_prerequisites(&course_id, &prereqs);
    }

    #[test]
    #[should_panic(expected = "duplicate prerequisite found")]
    fn test_set_prerequisites_rejects_duplicates() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let advanced = create_test_course(&env, &client);
        let basics = create_prereq_course(&env, &client, "rust_basics");

        let mut prereqs = Vec::new(&env);
        prereqs.push_back(basics.clone());
        prereqs.push_back(basics);
        client.set_prerequisites(&advanced, &prereqs);
    }

    #[test]
    #[should_panic(expected = "course not found")]
    fn test_set_prerequisites_on_unknown_course_panics() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        client.set_prerequisites(&Symbol::new(&env, "ghost_course"), &Vec::new(&env));
    }

    #[test]
    #[should_panic(expected = "course not found")]
    fn test_get_prerequisites_on_unknown_course_panics() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        client.get_prerequisites(&Symbol::new(&env, "ghost_course"));
    }

    // ── Issue #232: learner statistics aggregation ────────────────────────

    /// Register a second three-module/two-quiz course so aggregates can be
    /// checked across more than one enrollment.
    fn create_second_course(env: &Env, client: &ProgressTrackerClient) -> Symbol {
        let course_id = Symbol::new(env, "rust_202");
        let mut module_ids = Vec::new(env);
        module_ids.push_back(Symbol::new(env, "s_mod_1"));
        module_ids.push_back(Symbol::new(env, "s_mod_2"));
        let mut quiz_ids = Vec::new(env);
        quiz_ids.push_back(Symbol::new(env, "s_quiz_1"));
        client.create_course(&course_id, &2, &1, &module_ids, &quiz_ids);
        course_id
    }

    #[test]
    fn test_many_enrollments_complete_with_missing_progress_entry() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();
        let learner = Address::generate(&env);
        let mut course_ids = Vec::new(&env);

        let course_names = [
            "course_0",
            "course_1",
            "course_2",
            "course_3",
            "course_4",
            "course_5",
            "course_6",
            "course_7",
            "course_8",
            "course_9",
            "course_10",
            "course_11",
        ];
        for name in course_names.iter() {
            let course_id = Symbol::new(&env, name);
            let module_id = Symbol::new(&env, "only_module");
            let modules = soroban_sdk::vec![&env, module_id.clone()];
            client.create_course(&course_id, &1, &0, &modules, &Vec::new(&env));
            client.enroll(&learner, &course_id);
            course_ids.push_back(course_id);
        }

        let missing_course = course_ids.get(0).unwrap();
        env.as_contract(&contract_id, || {
            env.storage()
                .persistent()
                .remove(&ProgressTrackerDataKey::Progress(
                    learner.clone(),
                    missing_course.clone(),
                ));
        });

        let completing_course = course_ids.get(11).unwrap();
        client.complete_module(
            &learner,
            &completing_course,
            &Symbol::new(&env, "only_module"),
        );
        let stats = client.get_learner_stats(&learner);
        assert_eq!(stats.courses_enrolled, 12);
        assert_eq!(stats.courses_completed, 1);
    }

    #[test]
    fn test_learner_stats_for_learner_with_no_enrollments() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        let stranger = Address::generate(&env);
        let stats = client.get_learner_stats(&stranger);

        assert_eq!(stats.courses_enrolled, 0);
        assert_eq!(stats.courses_completed, 0);
        assert_eq!(stats.total_quizzes_submitted, 0);
        assert_eq!(stats.total_quiz_score, 0);
        assert_eq!(stats.average_score, 0);
        assert_eq!(stats.potential_rewards, 0);
    }

    #[test]
    fn test_learner_stats_counts_enrollments() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let first = create_test_course(&env, &client);
        let second = create_second_course(&env, &client);
        let learner = Address::generate(&env);

        client.enroll(&learner, &first);
        client.enroll(&learner, &second);

        let stats = client.get_learner_stats(&learner);
        assert_eq!(stats.courses_enrolled, 2);
        assert_eq!(stats.courses_completed, 0);
    }

    #[test]
    fn test_learner_stats_aggregates_across_courses() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let first = create_test_course(&env, &client);
        let second = create_second_course(&env, &client);
        let learner = Address::generate(&env);

        client.enroll(&learner, &first);
        client.submit_quiz_score(&learner, &first, &Symbol::new(&env, "quiz_1"), &80);
        client.submit_quiz_score(&learner, &first, &Symbol::new(&env, "quiz_2"), &90);

        client.enroll(&learner, &second);
        client.submit_quiz_score(&learner, &second, &Symbol::new(&env, "s_quiz_1"), &70);

        let stats = client.get_learner_stats(&learner);
        assert_eq!(stats.courses_enrolled, 2);
        assert_eq!(stats.total_quizzes_submitted, 3);
        assert_eq!(stats.total_quiz_score, 240);
        // (80 + 90 + 70) / 3 = 80
        assert_eq!(stats.average_score, 80);
        // 240 points * BASE_REWARD_PER_POINT (100)
        assert_eq!(stats.potential_rewards, 24_000);
    }

    #[test]
    fn test_learner_stats_floors_the_average() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);

        client.enroll(&learner, &course_id);
        // (80 + 91) / 2 = 85.5 -> 85
        client.submit_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_1"), &80);
        client.submit_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_2"), &91);

        assert_eq!(client.get_learner_stats(&learner).average_score, 85);
    }

    #[test]
    fn test_learner_stats_counts_completed_courses() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let first = create_test_course(&env, &client);
        let second = create_second_course(&env, &client);
        let learner = Address::generate(&env);

        // Finish the first course outright.
        client.enroll(&learner, &first);
        client.complete_module(&learner, &first, &Symbol::new(&env, "mod_1"));
        client.complete_module(&learner, &first, &Symbol::new(&env, "mod_2"));
        client.complete_module(&learner, &first, &Symbol::new(&env, "mod_3"));
        client.submit_quiz_score(&learner, &first, &Symbol::new(&env, "quiz_1"), &80);
        client.submit_quiz_score(&learner, &first, &Symbol::new(&env, "quiz_2"), &80);

        // Only start the second.
        client.enroll(&learner, &second);
        client.complete_module(&learner, &second, &Symbol::new(&env, "s_mod_1"));

        let stats = client.get_learner_stats(&learner);
        assert_eq!(stats.courses_enrolled, 2);
        assert_eq!(stats.courses_completed, 1);
    }

    #[test]
    fn test_learner_stats_is_per_learner() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let strong = Address::generate(&env);
        let weak = Address::generate(&env);

        client.enroll(&strong, &course_id);
        client.enroll(&weak, &course_id);
        client.submit_quiz_score(&strong, &course_id, &Symbol::new(&env, "quiz_1"), &95);
        client.submit_quiz_score(&weak, &course_id, &Symbol::new(&env, "quiz_1"), &55);

        assert_eq!(client.get_learner_stats(&strong).average_score, 95);
        assert_eq!(client.get_learner_stats(&weak).average_score, 55);
        assert_eq!(client.get_learner_stats(&strong).courses_enrolled, 1);
    }

    #[test]
    fn test_learner_stats_ignores_quizless_courses_in_average() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let first = create_test_course(&env, &client);
        let second = create_second_course(&env, &client);
        let learner = Address::generate(&env);

        client.enroll(&learner, &first);
        client.submit_quiz_score(&learner, &first, &Symbol::new(&env, "quiz_1"), &60);
        // Enrolled but never submitted a quiz: must not drag the average to 30.
        client.enroll(&learner, &second);

        let stats = client.get_learner_stats(&learner);
        assert_eq!(stats.courses_enrolled, 2);
        assert_eq!(stats.total_quizzes_submitted, 1);
        assert_eq!(stats.average_score, 60);
    }

    #[test]
    fn test_get_learner_courses_lists_enrollments_in_order() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let first = create_test_course(&env, &client);
        let second = create_second_course(&env, &client);
        let learner = Address::generate(&env);

        assert_eq!(client.get_learner_courses(&learner).len(), 0);

        client.enroll(&learner, &first);
        client.enroll(&learner, &second);

        let courses = client.get_learner_courses(&learner);
        assert_eq!(courses.len(), 2);
        assert_eq!(courses.get(0).unwrap(), first);
        assert_eq!(courses.get(1).unwrap(), second);
    }

    // ── Issue #233: lightweight completion percentage query ───────────────

    #[test]
    fn test_completion_percentage_starts_at_zero() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);

        client.enroll(&learner, &course_id);
        assert_eq!(client.get_completion_percentage(&learner, &course_id), 0);
    }

    #[test]
    fn test_completion_percentage_matches_stored_progress() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);

        client.enroll(&learner, &course_id);
        client.complete_module(&learner, &course_id, &Symbol::new(&env, "mod_1"));
        client.submit_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_1"), &80);

        let full = client.get_progress(&learner, &course_id);
        assert_eq!(
            client.get_completion_percentage(&learner, &course_id),
            full.overall_progress
        );
    }

    #[test]
    fn test_completion_percentage_reaches_one_hundred() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);

        client.enroll(&learner, &course_id);
        client.complete_module(&learner, &course_id, &Symbol::new(&env, "mod_1"));
        client.complete_module(&learner, &course_id, &Symbol::new(&env, "mod_2"));
        client.complete_module(&learner, &course_id, &Symbol::new(&env, "mod_3"));
        client.submit_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_1"), &100);
        client.submit_quiz_score(&learner, &course_id, &Symbol::new(&env, "quiz_2"), &100);

        assert_eq!(client.get_completion_percentage(&learner, &course_id), 100);
    }

    #[test]
    fn test_completion_percentage_does_not_change_state() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);

        client.enroll(&learner, &course_id);
        client.complete_module(&learner, &course_id, &Symbol::new(&env, "mod_1"));

        let before = client.get_progress(&learner, &course_id);
        client.get_completion_percentage(&learner, &course_id);
        client.get_completion_percentage(&learner, &course_id);
        let after = client.get_progress(&learner, &course_id);

        assert_eq!(before, after);
    }

    #[test]
    fn test_completion_percentage_is_per_learner_and_course() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let first = create_test_course(&env, &client);
        let second = create_second_course(&env, &client);
        let ahead = Address::generate(&env);
        let behind = Address::generate(&env);

        client.enroll(&ahead, &first);
        client.enroll(&ahead, &second);
        client.enroll(&behind, &first);
        client.complete_module(&ahead, &first, &Symbol::new(&env, "mod_1"));

        assert!(client.get_completion_percentage(&ahead, &first) > 0);
        assert_eq!(client.get_completion_percentage(&ahead, &second), 0);
        assert_eq!(client.get_completion_percentage(&behind, &first), 0);
    }

    #[test]
    #[should_panic(expected = "not enrolled")]
    fn test_completion_percentage_for_unenrolled_learner_panics() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let stranger = Address::generate(&env);

        client.get_completion_percentage(&stranger, &course_id);
    }

    // ── Issue #422: pause/unpause must be observable ─────────────────────

    #[test]
    fn test_pause_emits_paused_event() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        env.ledger().with_mut(|l| l.timestamp = 42_000);

        client.pause(&admin);

        let all = env.events().all();
        let last = all.last().expect("no event emitted");
        assert_eq!(
            vec![&env, last],
            vec![
                &env,
                (
                    contract_id,
                    (Symbol::new(&env, "paused"),).into_val(&env),
                    (admin, 42_000u64).into_val(&env),
                )
            ]
        );
    }

    #[test]
    fn test_unpause_emits_unpaused_event() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        env.ledger().with_mut(|l| l.timestamp = 43_500);

        client.pause(&admin);
        env.events().all(); // discard the pause event

        client.unpause(&admin);

        let all = env.events().all();
        let last = all.last().expect("no event emitted");
        assert_eq!(
            vec![&env, last],
            vec![
                &env,
                (
                    contract_id,
                    (Symbol::new(&env, "unpaused"),).into_val(&env),
                    (admin, 43_500u64).into_val(&env),
                )
            ]
        );
    }

    #[test]
    #[should_panic(expected = "already paused")]
    fn test_pause_rejects_double_pause() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();

        client.pause(&admin);
        client.pause(&admin);
    }

    #[test]
    #[should_panic(expected = "not paused")]
    fn test_unpause_rejects_when_not_paused() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();

        client.unpause(&admin);
    }

    // ── Issue #423: delayed two-step admin transfer ──────────────────────

    #[test]
    fn test_transfer_admin_defers_the_handover() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        let new_admin = Address::generate(&env);

        env.mock_all_auths();
        client.transfer_admin(&new_admin);

        // The whole point of the delay: admin is unchanged until acceptance.
        assert_eq!(client.admin(), admin);
        let pending = client.pending_admin().expect("no pending transfer");
        assert_eq!(pending.new_admin, new_admin);
    }

    #[test]
    fn test_accept_admin_completes_the_transfer_after_the_delay() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        let new_admin = Address::generate(&env);

        env.mock_all_auths();
        client.transfer_admin(&new_admin);
        // Advance past the default 48h delay.
        env.ledger().with_mut(|l| l.timestamp += 172_801);
        client.accept_admin();

        assert_eq!(client.admin(), new_admin);
        assert!(client.pending_admin().is_none());
    }

    #[test]
    #[should_panic(expected = "admin transfer delay has not elapsed")]
    fn test_accept_admin_panics_before_the_delay_elapses() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        let new_admin = Address::generate(&env);

        env.mock_all_auths();
        client.transfer_admin(&new_admin);
        // One second short of the 48h delay.
        env.ledger().with_mut(|l| l.timestamp += 172_799);
        client.accept_admin();
    }

    #[test]
    fn test_cancel_admin_transfer_aborts_the_handover() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        let new_admin = Address::generate(&env);

        env.mock_all_auths();
        client.transfer_admin(&new_admin);
        client.cancel_admin_transfer();

        assert!(client.pending_admin().is_none());
        assert_eq!(client.admin(), admin);
    }

    #[test]
    #[should_panic(expected = "no pending admin transfer")]
    fn test_accept_admin_panics_after_cancellation() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        let new_admin = Address::generate(&env);

        env.mock_all_auths();
        client.set_admin_transfer_delay(&3_600);
        client.transfer_admin(&new_admin);
        client.cancel_admin_transfer();
        client.accept_admin();
    }

    #[test]
    fn test_pending_transfer_is_overwritten_by_a_later_candidate() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        let first = Address::generate(&env);
        let second = Address::generate(&env);

        env.mock_all_auths();
        client.transfer_admin(&first);
        client.transfer_admin(&second);

        // A second call replaces the candidate rather than queueing, so the
        // first address can never accept.
        let pending = client.pending_admin().expect("no pending transfer");
        assert_eq!(pending.new_admin, second);
    }

    #[test]
    fn test_default_admin_transfer_delay_matches_learn_token() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        assert_eq!(client.admin_transfer_delay(), 172_800);
    }

    #[test]
    #[should_panic(expected = "admin transfer delay is below the minimum")]
    fn test_set_admin_transfer_delay_rejects_zero() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        // Zero would collapse the two-step transfer into a single-step one,
        // defeating the handoff guard the delay exists for (#547).
        client.set_admin_transfer_delay(&0);
    }

    #[test]
    #[should_panic(expected = "admin transfer delay is below the minimum")]
    fn test_set_admin_transfer_delay_rejects_below_one_hour() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        client.set_admin_transfer_delay(&3_599);
    }

    #[test]
    fn test_set_admin_transfer_delay_accepts_one_hour_minimum() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        client.set_admin_transfer_delay(&3_600);
        assert_eq!(client.admin_transfer_delay(), 3_600);
    }

    #[test]
    #[should_panic(expected = "admin transfer delay has not elapsed")]
    fn test_accept_admin_honors_the_configured_minimum_delay() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        let new_admin = Address::generate(&env);

        env.mock_all_auths();
        client.set_admin_transfer_delay(&3_600);
        client.transfer_admin(&new_admin);
        // One second short of the configured minimum must still be rejected.
        env.ledger().with_mut(|l| l.timestamp += 3_599);
        client.accept_admin();
    }

    #[test]
    fn test_set_admin_transfer_delay_requires_admin_auth() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        // No authorization is mocked, so the admin-only call must be rejected
        // before the minimum-delay check ever runs.
        assert!(client.try_set_admin_transfer_delay(&3_600).is_err());
    }

    // ── Issue #538: admin transfer unit tests (events, auth, lifecycle) ───

    #[test]
    fn test_transfer_admin_emits_initiated_event() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        let new_admin = Address::generate(&env);

        env.mock_all_auths();
        client.transfer_admin(&new_admin);

        let events = env.events().all();
        let (_, topics, data) = events.last().unwrap();
        assert_eq!(
            topics,
            (
                Symbol::new(&env, "admin_transfer_initiated"),
                new_admin.clone()
            )
                .into_val(&env)
        );
        // Data: (current_admin, initiated_at, accept_after). The ledger starts
        // at timestamp 0 and the default delay is 48h, so accept_after is the
        // default delay exactly.
        let data_vec: soroban_sdk::Vec<soroban_sdk::Val> = data.into_val(&env);
        assert_eq!(data_vec.len(), 3);
        let data_admin: Address = data_vec.get(0).unwrap().into_val(&env);
        let initiated_at: u64 = data_vec.get(1).unwrap().into_val(&env);
        let accept_after: u64 = data_vec.get(2).unwrap().into_val(&env);
        assert_eq!(data_admin, admin);
        assert_eq!(initiated_at, 0);
        assert_eq!(accept_after, 172_800);
    }

    #[test]
    fn test_transfer_admin_requires_admin_auth() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        let new_admin = Address::generate(&env);

        // No authorization is mocked, so the admin-only call must be rejected
        // and no pending transfer may be recorded.
        assert!(client.try_transfer_admin(&new_admin).is_err());
        assert!(client.pending_admin().is_none());
    }

    #[test]
    #[should_panic(expected = "cannot transfer admin to zero address")]
    fn test_transfer_admin_rejects_zero_address() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        client.transfer_admin(&chainlearn_shared::zero_address(&env));
    }

    #[test]
    fn test_cancel_admin_transfer_emits_cancelled_event() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        let new_admin = Address::generate(&env);

        env.mock_all_auths();
        client.transfer_admin(&new_admin);
        client.cancel_admin_transfer();

        let events = env.events().all();
        let (_, topics, data) = events.last().unwrap();
        assert_eq!(
            topics,
            (
                Symbol::new(&env, "admin_transfer_cancelled"),
                new_admin.clone()
            )
                .into_val(&env)
        );
        // Data: (current_admin,).
        let data_vec: soroban_sdk::Vec<soroban_sdk::Val> = data.into_val(&env);
        assert_eq!(data_vec.len(), 1);
        let data_admin: Address = data_vec.get(0).unwrap().into_val(&env);
        assert_eq!(data_admin, admin);
    }

    #[test]
    fn test_cancel_admin_transfer_requires_admin_auth() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        let new_admin = Address::generate(&env);

        // Seed a pending transfer directly so the only thing that can reject
        // an unauthenticated cancel is the admin auth check itself.
        env.as_contract(&contract_id, || {
            types::write_entry(
                &env,
                &ProgressTrackerDataKey::PendingAdmin,
                &types::PendingAdminTransfer {
                    new_admin: new_admin.clone(),
                    initiated_at: 0,
                },
            );
        });

        assert!(client.try_cancel_admin_transfer().is_err());
        // The pending transfer and the admin are both untouched.
        assert_eq!(client.admin(), admin);
        let pending = client.pending_admin().expect("no pending transfer");
        assert_eq!(pending.new_admin, new_admin);
    }

    #[test]
    fn test_accept_admin_emits_accepted_event() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        let new_admin = Address::generate(&env);

        env.mock_all_auths();
        client.transfer_admin(&new_admin);
        // Advance past the default 48h delay.
        env.ledger().with_mut(|l| l.timestamp += 172_801);
        client.accept_admin();

        let events = env.events().all();
        let (_, topics, data) = events.last().unwrap();
        assert_eq!(
            topics,
            (
                Symbol::new(&env, "admin_transfer_accepted"),
                new_admin.clone()
            )
                .into_val(&env)
        );
        // Data: (previous_admin,).
        let data_vec: soroban_sdk::Vec<soroban_sdk::Val> = data.into_val(&env);
        assert_eq!(data_vec.len(), 1);
        let data_admin: Address = data_vec.get(0).unwrap().into_val(&env);
        assert_eq!(data_admin, admin);
    }

    #[test]
    fn test_accept_admin_requires_pending_new_admin_auth() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        let new_admin = Address::generate(&env);

        // Seed a pending transfer whose delay has fully elapsed, without any
        // auth mocking for the accept call, so the only thing that can reject
        // it is the pending candidate's require_auth.
        env.ledger().with_mut(|l| l.timestamp += 172_801);
        env.as_contract(&contract_id, || {
            types::write_entry(
                &env,
                &ProgressTrackerDataKey::PendingAdmin,
                &types::PendingAdminTransfer {
                    new_admin: new_admin.clone(),
                    initiated_at: 0,
                },
            );
        });

        assert!(client.try_accept_admin().is_err());
        // The admin is unchanged and the pending transfer survives.
        assert_eq!(client.admin(), admin);
        let pending = client.pending_admin().expect("no pending transfer");
        assert_eq!(pending.new_admin, new_admin);
    }

    #[test]
    fn test_pending_admin_reports_the_full_lifecycle() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        let new_admin = Address::generate(&env);

        // Absent before any transfer is initiated.
        assert!(client.pending_admin().is_none());

        env.mock_all_auths();
        client.transfer_admin(&new_admin);

        // Present after transfer_admin, stamped with the initiation time.
        let pending = client.pending_admin().expect("no pending transfer");
        assert_eq!(pending.new_admin, new_admin);
        assert_eq!(pending.initiated_at, env.ledger().timestamp());

        // Absent again once the current admin cancels.
        client.cancel_admin_transfer();
        assert!(client.pending_admin().is_none());

        // And absent again after a completed transfer.
        client.transfer_admin(&new_admin);
        env.ledger().with_mut(|l| l.timestamp += 172_801);
        client.accept_admin();
        assert!(client.pending_admin().is_none());
        assert_eq!(client.admin(), new_admin);
    }

    #[test]
    fn test_set_admin_transfer_delay_accepts_larger_values() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        client.set_admin_transfer_delay(&86_400);
        assert_eq!(client.admin_transfer_delay(), 86_400);

        // The configured delay applies to transfers initiated after the change.
        let new_admin = Address::generate(&env);
        client.transfer_admin(&new_admin);
        env.ledger().with_mut(|l| l.timestamp += 86_399);
        assert!(client.try_accept_admin().is_err());
        env.ledger().with_mut(|l| l.timestamp += 1);
        client.accept_admin();
        assert_eq!(client.admin(), new_admin);
    }

    // ── Issue #457: course mutations must respect the pause state ───────

    fn paused_course(env: &Env) -> (Address, Symbol) {
        let (admin, contract_id) = setup_contract(env);
        let client = ProgressTrackerClient::new(env, &contract_id);
        env.mock_all_auths();
        let course_id = create_test_course(env, &client);
        client.pause(&admin);
        (contract_id, course_id)
    }

    #[test]
    #[should_panic(expected = "contract is paused")]
    fn test_set_course_content_hash_panics_when_paused() {
        let env = Env::default();
        let (contract_id, course_id) = paused_course(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        client.set_course_content_hash(&course_id, &Some(Bytes::from_slice(&env, b"hash")));
    }

    #[test]
    #[should_panic(expected = "contract is paused")]
    fn test_set_course_difficulty_panics_when_paused() {
        let env = Env::default();
        let (contract_id, course_id) = paused_course(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        client.set_course_difficulty(&course_id, &2);
    }

    #[test]
    #[should_panic(expected = "contract is paused")]
    fn test_set_course_tags_panics_when_paused() {
        let env = Env::default();
        let (contract_id, course_id) = paused_course(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        client.set_course_tags(&course_id, &Vec::new(&env));
    }

    #[test]
    #[should_panic(expected = "contract is paused")]
    fn test_update_course_version_panics_when_paused() {
        let env = Env::default();
        let (contract_id, course_id) = paused_course(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        client.update_course_version(&course_id, &2);
    }

    #[test]
    #[should_panic(expected = "contract is paused")]
    fn test_set_prerequisites_panics_when_paused() {
        let env = Env::default();
        let (contract_id, course_id) = paused_course(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        client.set_prerequisites(&course_id, &Vec::new(&env));
    }

    #[test]
    fn test_course_mutations_succeed_after_unpause() {
        let env = Env::default();
        let (contract_id, course_id) = paused_course(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        let admin = client.admin();
        client.unpause(&admin);

        let content_hash = Bytes::from_slice(&env, b"new_hash");
        client.set_course_content_hash(&course_id, &Some(content_hash.clone()));
        client.set_course_difficulty(&course_id, &2);
        client.set_course_tags(&course_id, &Vec::new(&env));
        client.update_course_version(&course_id, &2);
        client.set_prerequisites(&course_id, &Vec::new(&env));

        let course = client.get_course(&course_id);
        assert_eq!(course.content_hash, Some(content_hash));
        assert_eq!(course.difficulty, 2);
        assert_eq!(course.version, 2);
    }

    // ── Issue #421: retakes must respect the pause state ─────────────────

    #[test]
    #[should_panic(expected = "contract is paused")]
    fn test_retake_quiz_panics_when_paused() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);
        let quiz_1 = Symbol::new(&env, "quiz_1");

        client.enroll(&learner, &course_id);
        client.submit_quiz_score(&learner, &course_id, &quiz_1, &55);

        client.pause(&admin);
        // The learner has to be able to retry for real once the pause lifts
        // (covered below), so this must be the pause rejecting the call and
        // not some other guard firing first.
        client.retake_quiz(&learner, &course_id, &quiz_1, &90);
    }

    #[test]
    #[should_panic(expected = "contract is paused")]
    fn test_retake_quiz_for_panics_when_paused() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);
        let delegate = Address::generate(&env);
        let quiz_1 = Symbol::new(&env, "quiz_1");

        client.enroll(&learner, &course_id);
        client.submit_quiz_score(&learner, &course_id, &quiz_1, &55);
        client.delegate_progress(&learner, &delegate);

        client.pause(&admin);
        client.retake_quiz_for(&delegate, &learner, &course_id, &quiz_1, &90);
    }

    #[test]
    fn test_retake_quiz_succeeds_after_unpause() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);
        let quiz_1 = Symbol::new(&env, "quiz_1");

        client.enroll(&learner, &course_id);
        client.submit_quiz_score(&learner, &course_id, &quiz_1, &55);

        client.pause(&admin);
        client.unpause(&admin);

        // Unpaused retakes still work, so the new guard is not a blanket ban.
        client.retake_quiz(&learner, &course_id, &quiz_1, &90);
        assert_eq!(client.get_quiz_score(&learner, &course_id, &quiz_1), 90);
    }

    #[test]
    fn test_retake_quiz_for_succeeds_after_unpause() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);
        let delegate = Address::generate(&env);
        let quiz_1 = Symbol::new(&env, "quiz_1");

        client.enroll(&learner, &course_id);
        client.submit_quiz_score(&learner, &course_id, &quiz_1, &55);
        client.delegate_progress(&learner, &delegate);

        // The test name says "succeeds after unpause" but the sequence above never
        // paused the contract. Pause first, then unpause before the delegate
        // retake call to actually exercise the post-unpause path.
        client.pause(&admin);
        client.unpause(&admin);
        // Delegate path still works once the pause lifts, mirroring the
        // direct path above.
        client.retake_quiz_for(&delegate, &learner, &course_id, &quiz_1, &90);
        assert_eq!(client.get_quiz_score(&learner, &course_id, &quiz_1), 90);
    }

    #[test]
    fn test_delegate_progress_rejects_zero_and_self() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();
        let learner = Address::generate(&env);

        assert!(client
            .try_delegate_progress(&learner, &chainlearn_shared::zero_address(&env))
            .is_err());
        assert!(client.try_delegate_progress(&learner, &learner).is_err());
        assert_eq!(client.delegated_to(&learner), None);
    }

    #[test]
    #[should_panic(expected = "contract is paused")]
    fn test_delegate_progress_panics_when_paused() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let learner = Address::generate(&env);
        let delegate = Address::generate(&env);

        client.pause(&admin);
        client.delegate_progress(&learner, &delegate);
    }

    #[test]
    fn test_revoke_delegation_succeeds_when_paused() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let learner = Address::generate(&env);
        let delegate = Address::generate(&env);

        client.delegate_progress(&learner, &delegate);
        assert_eq!(client.delegated_to(&learner), Some(delegate));

        client.pause(&admin);

        let other = Address::generate(&env);
        assert!(client.try_delegate_progress(&learner, &other).is_err());

        client.revoke_delegation(&learner);
        assert_eq!(client.delegated_to(&learner), None);
    }

    // ── Issue #234: quiz retake support ───────────────────────────────────

    #[test]
    fn test_retake_quiz_replaces_the_score() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);
        let quiz_1 = Symbol::new(&env, "quiz_1");

        client.enroll(&learner, &course_id);
        client.submit_quiz_score(&learner, &course_id, &quiz_1, &55);
        client.retake_quiz(&learner, &course_id, &quiz_1, &90);

        assert_eq!(client.get_quiz_score(&learner, &course_id, &quiz_1), 90);
    }

    #[test]
    fn test_retake_quiz_updates_the_average() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);
        let quiz_1 = Symbol::new(&env, "quiz_1");
        let quiz_2 = Symbol::new(&env, "quiz_2");

        client.enroll(&learner, &course_id);
        client.submit_quiz_score(&learner, &course_id, &quiz_1, &50);
        client.submit_quiz_score(&learner, &course_id, &quiz_2, &70);
        assert_eq!(client.get_course_score(&learner, &course_id), 60);

        client.retake_quiz(&learner, &course_id, &quiz_1, &90);

        // (90 + 70) / 2 = 80
        assert_eq!(client.get_course_score(&learner, &course_id), 80);
    }

    #[test]
    fn test_retake_quiz_does_not_double_count_the_quiz() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);
        let quiz_1 = Symbol::new(&env, "quiz_1");

        client.enroll(&learner, &course_id);
        client.submit_quiz_score(&learner, &course_id, &quiz_1, &40);
        client.retake_quiz(&learner, &course_id, &quiz_1, &80);

        let progress = client.get_progress(&learner, &course_id);
        assert_eq!(progress.quizzes_submitted, 1);
        assert_eq!(progress.total_quiz_score, 80);
    }

    #[test]
    fn test_retake_quiz_updates_overall_progress() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);
        let quiz_1 = Symbol::new(&env, "quiz_1");

        client.enroll(&learner, &course_id);
        client.submit_quiz_score(&learner, &course_id, &quiz_1, &40);
        let before = client.get_completion_percentage(&learner, &course_id);

        client.retake_quiz(&learner, &course_id, &quiz_1, &100);

        assert!(client.get_completion_percentage(&learner, &course_id) > before);
    }

    #[test]
    fn test_retake_quiz_can_unlock_credential_eligibility() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);
        let quiz_1 = Symbol::new(&env, "quiz_1");
        let quiz_2 = Symbol::new(&env, "quiz_2");

        client.enroll(&learner, &course_id);
        client.complete_module(&learner, &course_id, &Symbol::new(&env, "mod_1"));
        client.complete_module(&learner, &course_id, &Symbol::new(&env, "mod_2"));
        client.complete_module(&learner, &course_id, &Symbol::new(&env, "mod_3"));
        // Average 40 is below MIN_CREDENTIAL_SCORE (50).
        client.submit_quiz_score(&learner, &course_id, &quiz_1, &40);
        client.submit_quiz_score(&learner, &course_id, &quiz_2, &40);
        assert!(!client.is_eligible_for_credential(&learner, &course_id));

        // Average becomes (100 + 40) / 2 = 70.
        client.retake_quiz(&learner, &course_id, &quiz_1, &100);

        assert!(client.is_eligible_for_credential(&learner, &course_id));
    }

    #[test]
    fn test_retake_quiz_emits_event() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);
        let quiz_1 = Symbol::new(&env, "quiz_1");

        client.enroll(&learner, &course_id);
        client.submit_quiz_score(&learner, &course_id, &quiz_1, &55);
        client.retake_quiz(&learner, &course_id, &quiz_1, &75);

        let events = env.events().all();
        let (_, topics, data) = events.last().unwrap();
        assert_eq!(
            topics,
            (
                Symbol::new(&env, "quiz_retaken"),
                learner.clone(),
                course_id.clone()
            )
                .into_val(&env)
        );
        // Data: (quiz_id, previous_score, new_score).
        let data_vec: soroban_sdk::Vec<soroban_sdk::Val> = data.into_val(&env);
        assert_eq!(data_vec.len(), 3);
        let data_quiz: Symbol = data_vec.get(0).unwrap().into_val(&env);
        let previous_score: u32 = data_vec.get(1).unwrap().into_val(&env);
        let new_score: u32 = data_vec.get(2).unwrap().into_val(&env);
        assert_eq!(data_quiz, quiz_1);
        assert_eq!(previous_score, 55);
        assert_eq!(new_score, 75);
    }

    #[test]
    fn test_retake_quiz_updates_the_submission_timestamp() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);
        let quiz_1 = Symbol::new(&env, "quiz_1");

        client.enroll(&learner, &course_id);
        client.submit_quiz_score(&learner, &course_id, &quiz_1, &55);

        env.ledger().with_mut(|li| li.timestamp = 12_345);
        client.retake_quiz(&learner, &course_id, &quiz_1, &75);

        let export = client.export_progress(&learner, &course_id);
        let result = export.quiz_scores.get(0).unwrap();
        assert_eq!(result.score, 75);
        assert_eq!(result.submitted_at, 12_345);
    }

    #[test]
    fn test_retake_quiz_can_be_repeated_while_improving() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);
        let quiz_1 = Symbol::new(&env, "quiz_1");

        client.enroll(&learner, &course_id);
        client.submit_quiz_score(&learner, &course_id, &quiz_1, &30);
        client.retake_quiz(&learner, &course_id, &quiz_1, &50);
        client.retake_quiz(&learner, &course_id, &quiz_1, &70);

        assert_eq!(client.get_quiz_score(&learner, &course_id, &quiz_1), 70);
        assert_eq!(
            client.get_progress(&learner, &course_id).total_quiz_score,
            70
        );
    }

    #[test]
    #[should_panic(expected = "score must be greater than 0")]
    fn test_retake_quiz_rejects_zero_score() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);
        let quiz_1 = Symbol::new(&env, "quiz_1");

        client.enroll(&learner, &course_id);
        client.submit_quiz_score(&learner, &course_id, &quiz_1, &80);
        client.retake_quiz(&learner, &course_id, &quiz_1, &0);
    }

    #[test]
    #[should_panic(expected = "new score must be higher")]
    fn test_retake_quiz_rejects_lower_score() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);
        let quiz_1 = Symbol::new(&env, "quiz_1");

        client.enroll(&learner, &course_id);
        client.submit_quiz_score(&learner, &course_id, &quiz_1, &80);
        client.retake_quiz(&learner, &course_id, &quiz_1, &60);
    }

    #[test]
    #[should_panic(expected = "new score must be higher")]
    fn test_retake_quiz_rejects_equal_score() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);
        let quiz_1 = Symbol::new(&env, "quiz_1");

        client.enroll(&learner, &course_id);
        client.submit_quiz_score(&learner, &course_id, &quiz_1, &80);
        client.retake_quiz(&learner, &course_id, &quiz_1, &80);
    }

    #[test]
    #[should_panic(expected = "score exceeds maximum")]
    fn test_retake_quiz_rejects_score_above_maximum() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);
        let quiz_1 = Symbol::new(&env, "quiz_1");

        client.enroll(&learner, &course_id);
        client.submit_quiz_score(&learner, &course_id, &quiz_1, &80);
        client.retake_quiz(&learner, &course_id, &quiz_1, &101);
    }

    #[test]
    #[should_panic(expected = "quiz not submitted")]
    fn test_retake_quiz_rejects_quiz_never_taken() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);

        client.enroll(&learner, &course_id);
        client.retake_quiz(&learner, &course_id, &Symbol::new(&env, "quiz_1"), &90);
    }

    #[test]
    #[should_panic(expected = "not enrolled")]
    fn test_retake_quiz_rejects_unenrolled_learner() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let stranger = Address::generate(&env);

        client.retake_quiz(&stranger, &course_id, &Symbol::new(&env, "quiz_1"), &90);
    }

    #[test]
    fn test_retake_quiz_feeds_learner_stats() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);
        let quiz_1 = Symbol::new(&env, "quiz_1");

        client.enroll(&learner, &course_id);
        client.submit_quiz_score(&learner, &course_id, &quiz_1, &40);
        client.retake_quiz(&learner, &course_id, &quiz_1, &90);

        let stats = client.get_learner_stats(&learner);
        assert_eq!(stats.total_quizzes_submitted, 1);
        assert_eq!(stats.total_quiz_score, 90);
        assert_eq!(stats.average_score, 90);
        assert_eq!(stats.potential_rewards, 9_000);
    }

    // ── Issue #533: course difficulty unit tests ──────────────────────────

    #[test]
    fn test_get_course_difficulty_defaults_to_beginner() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);

        assert_eq!(client.get_course_difficulty(&course_id), 0);
    }

    #[test]
    fn test_set_course_difficulty_supports_all_levels() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);

        for difficulty in [0, 1, 2] {
            client.set_course_difficulty(&course_id, &difficulty);
            assert_eq!(client.get_course_difficulty(&course_id), difficulty);
        }
    }

    #[test]
    fn test_set_course_difficulty_emits_event() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        client.set_course_difficulty(&course_id, &2);

        let events = env.events().all();
        let (_, topics, data) = events.last().unwrap();
        assert_eq!(
            topics,
            (
                Symbol::new(&env, "course_difficulty_set"),
                course_id.clone()
            )
                .into_val(&env)
        );
        // Data: (difficulty,).
        let data_vec: soroban_sdk::Vec<soroban_sdk::Val> = data.into_val(&env);
        assert_eq!(data_vec.len(), 1);
        let data_difficulty: u32 = data_vec.get(0).unwrap().into_val(&env);
        assert_eq!(data_difficulty, 2);
    }

    #[test]
    fn test_set_course_difficulty_requires_admin_auth() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        let course_id = Symbol::new(&env, "rust_101");

        // No authorization is mocked, so the admin-only call must be rejected.
        assert!(client.try_set_course_difficulty(&course_id, &1).is_err());
    }

    #[test]
    #[should_panic(expected = "course not found")]
    fn test_set_course_difficulty_panics_for_nonexistent_course() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        client.set_course_difficulty(&Symbol::new(&env, "missing"), &1);
    }

    // ── Issue #264: course creation timestamp unit tests ──────────────────

    #[test]
    fn test_get_course_created_at_returns_timestamp_set_during_creation() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let timestamp_before = env.ledger().timestamp();
        let course_id = create_test_course(&env, &client);
        let timestamp_after = env.ledger().timestamp();

        let created_at = client.get_course_created_at(&course_id);
        assert!(created_at >= timestamp_before);
        assert!(created_at <= timestamp_after);
    }

    #[test]
    fn test_course_created_at_timestamp_does_not_change_after_updates() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let original_created_at = client.get_course_created_at(&course_id);

        // Update difficulty
        client.set_course_difficulty(&course_id, &1);
        assert_eq!(
            client.get_course_created_at(&course_id),
            original_created_at
        );

        // Update tags
        let mut tags = Vec::new(&env);
        tags.push_back(Symbol::new(&env, "rust"));
        client.set_course_tags(&course_id, &tags);
        assert_eq!(
            client.get_course_created_at(&course_id),
            original_created_at
        );

        // Update content hash
        client.set_course_content_hash(&course_id, &Some(Bytes::from_slice(&env, b"hash1")));
        assert_eq!(
            client.get_course_created_at(&course_id),
            original_created_at
        );
    }

    #[test]
    #[should_panic(expected = "course not found")]
    fn test_get_course_created_at_panics_for_nonexistent_course() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        client.get_course_created_at(&Symbol::new(&env, "missing"));
    }

    #[test]
    fn test_get_course_created_at_is_read_only() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);

        // Call multiple times and verify the same value is returned
        let created_at_1 = client.get_course_created_at(&course_id);
        let created_at_2 = client.get_course_created_at(&course_id);
        let created_at_3 = client.get_course_created_at(&course_id);

        assert_eq!(created_at_1, created_at_2);
        assert_eq!(created_at_2, created_at_3);

        // Verify the storage size doesn't change (read-only means no writes)
        let storage_before = client.get_storage_size();
        client.get_course_created_at(&course_id);
        let storage_after = client.get_storage_size();
        assert_eq!(storage_before, storage_after);
    }

    // ── Issue #245: course version update unit tests ────────────────────────

    #[test]
    fn test_update_course_version_increments_version() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let initial_version = client.get_course(&course_id).version;

        client.update_course_version(&course_id, &(initial_version + 1));

        let updated_version = client.get_course(&course_id).version;
        assert_eq!(updated_version, initial_version + 1);
    }

    #[test]
    fn test_update_course_version_emits_event() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let new_version = 42u32;

        client.update_course_version(&course_id, &new_version);

        let events = env.events().all();
        let (_, topics, data) = events.last().unwrap();
        assert_eq!(
            topics,
            (
                Symbol::new(&env, "course_version_updated"),
                course_id.clone()
            )
                .into_val(&env)
        );
        let data_vec: soroban_sdk::Vec<soroban_sdk::Val> = data.into_val(&env);
        assert_eq!(data_vec.len(), 1);
        let new_version_val: u32 = data_vec.get(0).unwrap().into_val(&env);
        assert_eq!(new_version_val, new_version);
    }

    #[test]
    fn test_update_course_version_requires_admin_auth() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        let course_id = Symbol::new(&env, "rust_101");

        // No authorization mocked, so admin-only call must be rejected
        assert!(client.try_update_course_version(&course_id, &2).is_err());
    }

    #[test]
    #[should_panic(expected = "course not found")]
    fn test_update_course_version_panics_for_nonexistent_course() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        client.update_course_version(&Symbol::new(&env, "missing"), &2);
    }

    #[test]
    fn test_update_course_version_rejects_noop_and_downgrade() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let current = client.get_course(&course_id).version;

        assert!(client.try_update_course_version(&course_id, &current).is_err());
        assert!(client.try_update_course_version(&course_id, &(current - 1)).is_err());
        assert_eq!(client.get_course(&course_id).version, current);
    }

    #[test]
    fn test_update_course_version_multiple_increments_accumulate() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let initial_version = client.get_course(&course_id).version;

        // Increment multiple times
        for i in 1..=5u32 {
            client.update_course_version(&course_id, &(initial_version + i));
            let current_version = client.get_course(&course_id).version;
            assert_eq!(current_version, initial_version + i);
        }
    }

    #[test]
    fn test_get_learner_stats_edge_cases() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();

        let learner = Address::generate(&env);
        let zero_learner = Address::generate(&env);
        let perfect_learner = Address::generate(&env);

        for i in 0..10u32 {
            let cid = match i {
                0 => Symbol::new(&env, "c0"),
                1 => Symbol::new(&env, "c1"),
                2 => Symbol::new(&env, "c2"),
                3 => Symbol::new(&env, "c3"),
                4 => Symbol::new(&env, "c4"),
                5 => Symbol::new(&env, "c5"),
                6 => Symbol::new(&env, "c6"),
                7 => Symbol::new(&env, "c7"),
                8 => Symbol::new(&env, "c8"),
                _ => Symbol::new(&env, "c9"),
            };
            let mods = soroban_sdk::vec![&env, Symbol::new(&env, "m1")];
            let quizzes = soroban_sdk::vec![&env, Symbol::new(&env, "q1")];
            client.create_course(&cid, &mods, &quizzes);
            client.enroll(&learner, &cid);
            client.submit_quiz_score(
                &learner,
                &cid,
                &Symbol::new(&env, "q1"),
                &(if i == 0 { 81 } else { 80 }),
            );
        }
        let stats = client.get_learner_stats(&learner);
        assert_eq!(stats.courses_enrolled, 10);
        assert_eq!(stats.average_score, 80);

        let c0 = Symbol::new(&env, "c0");
        client.enroll(&zero_learner, &c0);
        client.submit_quiz_score(&zero_learner, &c0, &Symbol::new(&env, "q1"), &0);
        assert_eq!(client.get_learner_stats(&zero_learner).average_score, 0);

        client.enroll(&perfect_learner, &c0);
        client.submit_quiz_score(&perfect_learner, &c0, &Symbol::new(&env, "q1"), &100);
        assert_eq!(
            client.get_learner_stats(&perfect_learner).average_score,
            100
        );
    }

    #[test]
    fn test_export_progress_edge_cases() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();

        let cid = Symbol::new(&env, "many_q");
        let mods = soroban_sdk::vec![&env, Symbol::new(&env, "m1"), Symbol::new(&env, "m2")];
        let quizzes = soroban_sdk::vec![
            &env,
            Symbol::new(&env, "q0"),
            Symbol::new(&env, "q1"),
            Symbol::new(&env, "q2"),
            Symbol::new(&env, "q3"),
            Symbol::new(&env, "q4"),
            Symbol::new(&env, "q5"),
            Symbol::new(&env, "q6"),
            Symbol::new(&env, "q7"),
            Symbol::new(&env, "q8"),
            Symbol::new(&env, "q9"),
        ];
        client.create_course(&cid, &mods, &quizzes);

        let learner = Address::generate(&env);
        client.enroll(&learner, &cid);
        client.complete_module(&learner, &cid, &Symbol::new(&env, "m1"));
        client.submit_quiz_score(&learner, &cid, &Symbol::new(&env, "q0"), &90);
        client.submit_quiz_score(&learner, &cid, &Symbol::new(&env, "q1"), &80);

        let export = client.export_progress(&learner, &cid);
        assert_eq!(export.total_modules, 2);
        assert_eq!(export.modules_completed_bitmap, 1);
        assert_eq!(export.quizzes_submitted, 2);
        assert_eq!(export.quiz_scores.len(), 2);
    }

    // ── Issue #551: RBAC role enforcement ──────────────────────────────

    #[test]
    fn test_has_role_returns_false_before_grant() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();

        let pauser = Address::generate(&env);
        assert!(!client.has_role(&pauser, &AdminRole::Pauser));
    }

    #[test]
    fn test_grant_role_enables_has_role() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();

        let pauser = Address::generate(&env);
        client.grant_role(&admin, &pauser, &AdminRole::Pauser);
        assert!(client.has_role(&pauser, &AdminRole::Pauser));
    }

    #[test]
    fn test_revoke_role_removes_has_role() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();

        let pauser = Address::generate(&env);
        client.grant_role(&admin, &pauser, &AdminRole::Pauser);
        assert!(client.has_role(&pauser, &AdminRole::Pauser));

        client.revoke_role(&admin, &pauser, &AdminRole::Pauser);
        assert!(!client.has_role(&pauser, &AdminRole::Pauser));
    }

    #[test]
    fn test_revoke_pauser_role_while_paused_removes_unpause_capability() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();
        let pauser = Address::generate(&env);
        client.grant_role(&admin, &pauser, &AdminRole::Pauser);
        client.pause(&pauser);

        client.revoke_role(&admin, &pauser, &AdminRole::Pauser);
        assert!(!client.has_role(&pauser, &AdminRole::Pauser));
        assert!(client.try_unpause(&pauser).is_err());
    }

    #[test]
    fn test_admin_has_all_roles_by_default() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);

        assert!(client.has_role(&admin, &AdminRole::Admin));
        assert!(client.has_role(&admin, &AdminRole::Minter));
        assert!(client.has_role(&admin, &AdminRole::Pauser));
    }

    #[test]
    fn test_pause_requires_pauser_role() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();

        let nobody = Address::generate(&env);
        assert!(client.try_pause(&nobody).is_err());
    }

    #[test]
    fn test_unpause_requires_pauser_role() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();

        client.pause(&admin);
        let nobody = Address::generate(&env);
        assert!(client.try_unpause(&nobody).is_err());
    }

    #[test]
    fn test_pauser_can_pause_and_unpause() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();

        let pauser = Address::generate(&env);
        client.grant_role(&admin, &pauser, &AdminRole::Pauser);

        client.pause(&pauser);
        env.as_contract(&contract_id, || {
            assert!(env
                .storage()
                .persistent()
                .get::<_, bool>(&ProgressTrackerDataKey::Paused)
                .unwrap_or(false));
        });

        client.unpause(&pauser);
        env.as_contract(&contract_id, || {
            assert!(!env
                .storage()
                .persistent()
                .get::<_, bool>(&ProgressTrackerDataKey::Paused)
                .unwrap_or(false));
        });
    }

    #[test]
    fn test_admin_can_pause_without_explicit_pauser_grant() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();

        client.pause(&admin);
        env.as_contract(&contract_id, || {
            assert!(env
                .storage()
                .persistent()
                .get::<_, bool>(&ProgressTrackerDataKey::Paused)
                .unwrap_or(false));
        });
    }

    #[test]
    fn test_upgrade_requires_admin_role() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();

        let nobody = Address::generate(&env);
        let wasm_hash = BytesN::from_array(&env, &[0u8; 32]);
        assert!(client.try_upgrade(&nobody, &wasm_hash).is_err());
    }

    #[test]
    fn test_non_admin_cannot_grant_role() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();

        let pauser = Address::generate(&env);
        let other = Address::generate(&env);
        client.grant_role(&admin, &pauser, &AdminRole::Pauser);
        // pauser cannot grant roles (not an Admin)
        assert!(client
            .try_grant_role(&pauser, &other, &AdminRole::Pauser)
            .is_err());
    }

    #[test]
    fn test_non_admin_cannot_revoke_role() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();

        let pauser = Address::generate(&env);
        client.grant_role(&admin, &pauser, &AdminRole::Pauser);
        let nobody = Address::generate(&env);
        // nobody cannot revoke roles
        assert!(client
            .try_revoke_role(&nobody, &pauser, &AdminRole::Pauser)
            .is_err());
    }

    // ── Issue #754: one authorization predicate for admin entry points ──────

    #[test]
    fn test_admin_role_holder_cannot_grant_revoke_or_upgrade() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();

        let sub_admin = Address::generate(&env);
        let pauser = Address::generate(&env);
        client.grant_role(&admin, &sub_admin, &AdminRole::Admin);

        // Delegated Admin role does not reach the primary-admin operations.
        assert!(client
            .try_grant_role(&sub_admin, &pauser, &AdminRole::Pauser)
            .is_err());
        client.grant_role(&admin, &pauser, &AdminRole::Pauser);
        assert!(client
            .try_revoke_role(&sub_admin, &pauser, &AdminRole::Pauser)
            .is_err());
        assert!(client
            .try_upgrade(&sub_admin, &BytesN::from_array(&env, &[7u8; 32]))
            .is_err());
        assert!(client.has_role(&pauser, &AdminRole::Pauser));
    }

    #[test]
    fn test_admin_role_holder_can_pause_and_grade_but_not_configure() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();

        let sub_admin = Address::generate(&env);
        client.grant_role(&admin, &sub_admin, &AdminRole::Admin);

        // Operational capabilities: pause / unpause.
        client.pause(&sub_admin);
        client.unpause(&sub_admin);

        // Configuration is keyed to the primary admin only, so only the stored
        // admin address is ever asked to authorize it.
        let course_id = create_test_course(&env, &client);
        client.set_course_content_hash(&course_id, &Some(Bytes::from_slice(&env, b"h")));
        let auths = env.auths();
        assert_eq!(auths.len(), 1);
        assert_eq!(auths[0].0, admin);
    }

    #[test]
    fn test_primary_admin_can_still_grant_revoke_roles() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();

        let pauser = Address::generate(&env);
        client.grant_role(&admin, &pauser, &AdminRole::Pauser);
        assert!(client.has_role(&pauser, &AdminRole::Pauser));
        client.revoke_role(&admin, &pauser, &AdminRole::Pauser);
        assert!(!client.has_role(&pauser, &AdminRole::Pauser));
    }

    // ── Issue #756: content hash stored as raw bytes ────────────────────────

    #[test]
    fn test_content_hash_roundtrips_32_byte_digest() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);

        let digest = Bytes::from_slice(&env, &[0xAB; 32]);
        client.set_course_content_hash(&course_id, &Some(digest.clone()));
        assert_eq!(client.get_course_content_hash(&course_id), Some(digest));
    }

    #[test]
    fn test_content_hash_roundtrips_cid_and_hex_strings() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);

        // 46-char CIDv0 and a 64-char hex SHA-256 both exceed a Symbol's 32 chars.
        let cid = Bytes::from_slice(&env, b"QmYwAPJzv5CZsnA625s3Xf2nemtYgPpHdWEz79ojWnPbdG");
        assert_eq!(cid.len(), 46);
        client.set_course_content_hash(&course_id, &Some(cid.clone()));
        assert_eq!(client.get_course_content_hash(&course_id), Some(cid));

        let hex = Bytes::from_slice(&env, &[b'a'; 64]);
        client.set_course_content_hash(&course_id, &Some(hex.clone()));
        assert_eq!(client.get_course_content_hash(&course_id), Some(hex));
    }

    #[test]
    fn test_content_hash_literal_none_is_a_real_hash_not_unset() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);

        client.set_course_content_hash(&course_id, &Some(Bytes::from_slice(&env, b"none")));
        assert_eq!(
            client.get_course_content_hash(&course_id),
            Some(Bytes::from_slice(&env, b"none"))
        );

        // A mismatching expectation is now enforced, because "none" is a hash.
        let learner = Address::generate(&env);
        assert!(client
            .try_enroll_checked(
                &learner,
                &course_id,
                &Some(Bytes::from_slice(&env, b"other"))
            )
            .is_err());
    }

    #[test]
    fn test_content_hash_can_be_cleared_with_none() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);

        client.set_course_content_hash(&course_id, &Some(Bytes::from_slice(&env, b"abc")));
        client.set_course_content_hash(&course_id, &None);
        assert_eq!(client.get_course_content_hash(&course_id), None);

        // Verification is skipped again once cleared.
        let learner = Address::generate(&env);
        client.enroll_checked(&learner, &course_id, &Some(Bytes::from_slice(&env, b"x")));
    }

    #[test]
    fn test_content_hash_rejects_empty_and_oversized() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);

        assert!(client
            .try_set_course_content_hash(&course_id, &Some(Bytes::new(&env)))
            .is_err());
        client.set_course_content_hash(
            &course_id,
            &Some(Bytes::from_slice(
                &env,
                &[1u8; chainlearn_shared::MAX_CONTENT_HASH_LEN as usize],
            )),
        );
        assert!(client
            .try_set_course_content_hash(
                &course_id,
                &Some(Bytes::from_slice(
                    &env,
                    &[1u8; chainlearn_shared::MAX_CONTENT_HASH_LEN as usize + 1]
                ))
            )
            .is_err());
    }

    // ── Issue #757: bounded prerequisites and tags ──────────────────────────

    const NAMES: [&str; 20] = [
        "n0", "n1", "n2", "n3", "n4", "n5", "n6", "n7", "n8", "n9", "n10", "n11", "n12", "n13",
        "n14", "n15", "n16", "n17", "n18", "n19",
    ];

    fn make_courses(env: &Env, client: &ProgressTrackerClient, n: u32) -> Vec<Symbol> {
        let mut ids = Vec::new(env);
        for i in 0..n {
            let id = Symbol::new(env, NAMES[i as usize]);
            let mut modules = Vec::new(env);
            modules.push_back(Symbol::new(env, "m1"));
            let mut quizzes = Vec::new(env);
            quizzes.push_back(Symbol::new(env, "q1"));
            client.create_course(&id, &1, &1, &modules, &quizzes);
            ids.push_back(id);
        }
        ids
    }

    #[test]
    fn test_set_prerequisites_accepts_exactly_the_cap() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();
        let cap = chainlearn_shared::MAX_PREREQUISITES_PER_COURSE;
        let ids = make_courses(&env, &client, cap + 2);

        let target = ids.get(cap + 1).unwrap();
        let mut prereqs = Vec::new(&env);
        for i in 0..cap {
            prereqs.push_back(ids.get(i).unwrap());
        }
        client.set_prerequisites(&target, &prereqs);
        assert_eq!(client.get_prerequisites(&target).len(), cap);
    }

    #[test]
    fn test_set_prerequisites_rejects_over_the_cap() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();
        let cap = chainlearn_shared::MAX_PREREQUISITES_PER_COURSE;
        let ids = make_courses(&env, &client, cap + 2);

        let target = ids.get(cap + 1).unwrap();
        let mut prereqs = Vec::new(&env);
        for i in 0..=cap {
            prereqs.push_back(ids.get(i).unwrap());
        }
        assert!(client.try_set_prerequisites(&target, &prereqs).is_err());
        assert_eq!(client.get_prerequisites(&target).len(), 0);
    }

    #[test]
    fn test_set_course_tags_boundary() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let cap = chainlearn_shared::MAX_TAGS_PER_COURSE;

        let mut tags = Vec::new(&env);
        for i in 0..cap {
            tags.push_back(Symbol::new(&env, NAMES[i as usize]));
        }
        client.set_course_tags(&course_id, &tags);
        assert_eq!(client.get_course_tags(&course_id).len(), cap);

        tags.push_back(Symbol::new(&env, "one_too_many"));
        assert!(client.try_set_course_tags(&course_id, &tags).is_err());
        // A rejected call leaves the previous tags and index untouched.
        assert_eq!(client.get_course_tags(&course_id).len(), cap);
    }

    // ── Issue #755: non-trapping quiz score lookup ──────────────────────────

    #[test]
    fn test_find_quiz_score_is_none_until_submitted() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);
        let quiz = Symbol::new(&env, "quiz_1");
        client.enroll(&learner, &course_id);

        assert_eq!(client.find_quiz_score(&learner, &course_id, &quiz), None);
        client.submit_quiz_score(&learner, &course_id, &quiz, &90);
        assert_eq!(
            client.find_quiz_score(&learner, &course_id, &quiz),
            Some(90)
        );
        // Unknown course also reads as "nothing to verify", not a trap.
        assert_eq!(
            client.find_quiz_score(&learner, &Symbol::new(&env, "nope"), &quiz),
            None
        );
    }

    #[test]
    fn test_retake_quiz_after_mint_snapshot_semantics() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();

        let course = create_test_course(&env, &client);
        let quiz = Symbol::new(&env, "quiz_1");
        let learner = Address::generate(&env);
        client.enroll(&learner, &course);
        client.submit_quiz_score(&learner, &course, &quiz, &80);
        let minted_snapshot_score = client.get_course_score(&learner, &course);
        assert_eq!(minted_snapshot_score, 80);

        // Retake raises tracker score while the minted snapshot remains 80
        client.retake_quiz(&learner, &course, &quiz, &95);
        assert_eq!(client.get_course_score(&learner, &course), 95);
        assert_eq!(minted_snapshot_score, 80);
    }

    #[test]
    fn test_batch_complete_module_edge_cases() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();

        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);
        client.enroll(&learner, &course_id);

        // Batch size of 1
        let single = soroban_sdk::vec![&env, Symbol::new(&env, "mod_1")];
        client.batch_complete_module(&learner, &course_id, &single);

        // Remaining modules
        let rest = soroban_sdk::vec![&env, Symbol::new(&env, "mod_2"), Symbol::new(&env, "mod_3")];
        client.batch_complete_module(&learner, &course_id, &rest);
        let progress = client.get_progress(&learner, &course_id);
        assert_eq!(progress.modules_completed_bitmap.count_ones(), 3);
    }

    #[test]
    fn test_concurrent_five_enrollments_courses_and_stats() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();

        let learner = Address::generate(&env);
        let ids = make_courses(&env, &client, 5);
        for cid in ids.iter() {
            client.enroll(&learner, &cid);
        }

        let courses = client.get_learner_courses(&learner);
        assert_eq!(courses.len(), 5);

        client.complete_module(&learner, &ids.get(0).unwrap(), &Symbol::new(&env, "m1"));
        client.complete_module(&learner, &ids.get(1).unwrap(), &Symbol::new(&env, "m1"));
        let stats = client.get_learner_stats(&learner);
        assert_eq!(stats.courses_enrolled, 5);
    }

    #[test]
    fn test_quiz_score_requires_grader_or_admin_authority() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();

        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);
        let quiz_id = Symbol::new(&env, "quiz_1");
        client.enroll(&learner, &course_id);

        // Learner alone cannot self-report a score via *_for
        assert!(client
            .try_submit_quiz_score_for(&learner, &learner, &course_id, &quiz_id, &100u32)
            .is_err());

        // Authorized grader (Admin/Minter) can submit and retake scores
        let grader = Address::generate(&env);
        client.grant_role(&admin, &grader, &AdminRole::Minter);
        client.submit_quiz_score_for(&grader, &learner, &course_id, &quiz_id, &80u32);
        assert!(client
            .try_retake_quiz_for(&learner, &learner, &course_id, &quiz_id, &95u32)
            .is_err());
        client.retake_quiz_for(&grader, &learner, &course_id, &quiz_id, &95u32);
    }

    // ── Issue #750: persistent entries keep their TTL alive ─────────────────

    #[test]
    fn test_write_entry_extends_course_and_progress_ttl() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();
        let course_id = create_test_course(&env, &client);
        let learner = Address::generate(&env);
        client.enroll(&learner, &course_id);

        let (course_ttl, progress_ttl) = env.as_contract(&contract_id, || {
            (
                env.storage()
                    .persistent()
                    .get_ttl(&ProgressTrackerDataKey::Course(course_id.clone())),
                env.storage()
                    .persistent()
                    .get_ttl(&ProgressTrackerDataKey::Progress(
                        learner.clone(),
                        course_id.clone(),
                    )),
            )
        });
        assert!(course_ttl >= chainlearn_shared::PERSISTENT_TTL_THRESHOLD);
        assert!(progress_ttl >= chainlearn_shared::PERSISTENT_TTL_THRESHOLD);
    }

    // ── Issue #752: accept_admin revokes the outgoing admin's roles ─────────

    #[test]
    fn test_accept_admin_revokes_previous_admin_roles() {
        let env = Env::default();
        let (admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        let new_admin = Address::generate(&env);
        let other_pauser = Address::generate(&env);
        env.mock_all_auths();

        client.grant_role(&admin, &other_pauser, &AdminRole::Pauser);
        client.grant_role(&admin, &admin, &AdminRole::Pauser);
        client.transfer_admin(&new_admin);
        env.ledger().with_mut(|l| l.timestamp += 172_801);
        client.accept_admin();

        for role in [AdminRole::Admin, AdminRole::Minter, AdminRole::Pauser] {
            assert!(!client.has_role(&admin, &role));
            assert!(client.has_role(&new_admin, &role));
        }
        // The old admin can no longer pause, grant roles or upgrade.
        assert!(client.try_pause(&admin).is_err());
        assert!(client
            .try_grant_role(&admin, &admin, &AdminRole::Admin)
            .is_err());
        assert!(client
            .try_upgrade(&admin, &BytesN::from_array(&env, &[9u8; 32]))
            .is_err());
        // Grants to other addresses survive the handover; the new admin can pause.
        assert!(client.has_role(&other_pauser, &AdminRole::Pauser));
        client.pause(&new_admin);
    }

    // ── Issue #751: quizzes are capped like modules ─────────────────────────

    #[test]
    fn test_create_course_quiz_cap_boundary() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();
        let cap = chainlearn_shared::MAX_QUIZZES_PER_COURSE;

        let mut modules = Vec::new(&env);
        modules.push_back(Symbol::new(&env, "m1"));
        let mut quizzes = Vec::new(&env);
        for i in 0..=cap {
            quizzes.push_back(Symbol::new(&env, QUIZ_NAMES[i as usize]));
        }

        // One over the cap is rejected.
        assert!(client
            .try_create_course(
                &Symbol::new(&env, "big"),
                &1,
                &(cap + 1),
                &modules,
                &quizzes
            )
            .is_err());

        // Exactly at the cap succeeds.
        let mut at_cap = Vec::new(&env);
        for i in 0..cap {
            at_cap.push_back(Symbol::new(&env, QUIZ_NAMES[i as usize]));
        }
        client.create_course(&Symbol::new(&env, "ok"), &1, &cap, &modules, &at_cap);
        assert_eq!(
            client.get_course(&Symbol::new(&env, "ok")).total_quizzes,
            cap
        );
    }

    const QUIZ_NAMES: [&str; 65] = [
        "q0", "q1", "q2", "q3", "q4", "q5", "q6", "q7", "q8", "q9", "q10", "q11", "q12", "q13",
        "q14", "q15", "q16", "q17", "q18", "q19", "q20", "q21", "q22", "q23", "q24", "q25", "q26",
        "q27", "q28", "q29", "q30", "q31", "q32", "q33", "q34", "q35", "q36", "q37", "q38", "q39",
        "q40", "q41", "q42", "q43", "q44", "q45", "q46", "q47", "q48", "q49", "q50", "q51", "q52",
        "q53", "q54", "q55", "q56", "q57", "q58", "q59", "q60", "q61", "q62", "q63", "q64",
    ];

    // ── Issue #753: prerequisites form an acyclic graph ─────────────────────

    fn prereqs(env: &Env, ids: &[Symbol]) -> Vec<Symbol> {
        let mut v = Vec::new(env);
        for id in ids {
            v.push_back(id.clone());
        }
        v
    }

    #[test]
    fn test_set_prerequisites_rejects_two_node_cycle_both_orders() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();
        let ids = make_courses(&env, &client, 2);
        let (a, b) = (ids.get(0).unwrap(), ids.get(1).unwrap());

        client.set_prerequisites(&a, &prereqs(&env, &[b.clone()]));
        assert!(client
            .try_set_prerequisites(&b, &prereqs(&env, &[a.clone()]))
            .is_err());
        assert_eq!(client.get_prerequisites(&b).len(), 0);

        // Reverse ordering is rejected too.
        client.set_prerequisites(&a, &Vec::new(&env));
        client.set_prerequisites(&b, &prereqs(&env, &[a.clone()]));
        assert!(client
            .try_set_prerequisites(&a, &prereqs(&env, &[b.clone()]))
            .is_err());
    }

    #[test]
    fn test_set_prerequisites_rejects_three_node_cycle() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();
        let ids = make_courses(&env, &client, 3);
        let (a, b, c) = (
            ids.get(0).unwrap(),
            ids.get(1).unwrap(),
            ids.get(2).unwrap(),
        );

        client.set_prerequisites(&a, &prereqs(&env, &[b.clone()]));
        client.set_prerequisites(&b, &prereqs(&env, &[c.clone()]));
        // c -> a would close a -> b -> c -> a.
        assert!(client
            .try_set_prerequisites(&c, &prereqs(&env, &[a.clone()]))
            .is_err());
        assert_eq!(client.get_prerequisites(&c).len(), 0);
    }

    #[test]
    fn test_set_prerequisites_accepts_diamond_graph() {
        let env = Env::default();
        let (_admin, contract_id) = setup_contract(&env);
        let client = ProgressTrackerClient::new(&env, &contract_id);
        env.mock_all_auths();
        let ids = make_courses(&env, &client, 4);
        let (a, b, c, d) = (
            ids.get(0).unwrap(),
            ids.get(1).unwrap(),
            ids.get(2).unwrap(),
            ids.get(3).unwrap(),
        );

        // d requires b and c, which both require a: shared ancestor, no cycle.
        client.set_prerequisites(&b, &prereqs(&env, &[a.clone()]));
        client.set_prerequisites(&c, &prereqs(&env, &[a.clone()]));
        client.set_prerequisites(&d, &prereqs(&env, &[b.clone(), c.clone()]));
        assert_eq!(client.get_prerequisites(&d).len(), 2);

        // Re-pointing an existing DAG edge still works.
        client.set_prerequisites(&d, &prereqs(&env, &[c.clone()]));
        assert_eq!(client.get_prerequisites(&d).len(), 1);
    }
}
