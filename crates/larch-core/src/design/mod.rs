//! Design-domain pure logic owned by the #7680 Rust migration.
//!
//! Leaf #8575 ports the plan grammar and plan-quality analysis core. Command
//! registration stays with later leaves.

mod clarify;
mod decompose;
mod dialectic;
mod log_publish;
mod oos;
mod pause;
mod plan_grammar;
mod plan_quality;
mod plan_scout;
mod publish;

pub use clarify::{
    CLARIFY_LABEL_COLOR, CLARIFY_LABEL_DESCRIPTION, CLARIFY_LABEL_NAME, ClarifyEvent, ClarifyKind,
    ClarifyState, evaluate_comment_bodies, evaluate_events, events_from_comment_bodies,
    request_body_remainder,
};
pub use decompose::{
    BuildOutcome, DECOMPOSE_ARCHETYPES, DependencyGraph, DependencyMigration, FiledPiece,
    MIN_PARTITION_PIECES, PLAN_STUB_INNER, PROMPT_PREFIX_LINE_MAX, PartitionEdge, apply_migration,
    build_partition, derive_acceptance, derive_firm_headings, intra_piece_postcondition,
    is_ascii_digits, live_original_edges_match_migration, migration_postcondition,
    neutralize_markdown_h3_line_starts, normalize_firm_heading, parse_dependency,
    parse_filed_pieces, parse_intra_piece_edges, parse_issue_url, piece_field, piece_metadata,
    prefixed_piece_title, replacement_edges, scope_tokens, split_firm_headings,
};
pub use dialectic::{
    DialecticCandidate, DialecticCandidateSet, DialecticShapeError, MAX_DIALECTIC_DECISIONS,
    dialectic_option_in_plan, dialectic_plan_fingerprint, dialectic_slugify,
    infer_dialectic_plan_choice, normalize_dialectic_candidates, parse_dialectic_candidates,
    reconcile_dialectic_candidates, render_dialectic_candidates_compact,
    render_dialectic_candidates_pretty,
};
pub use log_publish::{
    GUIDELINE_ASSESSMENT_ARTIFACT, INVARIANT_ASSESSMENT_ARTIFACT, assessment_present,
    assessment_required, default_outcome_for_reason, lifecycle_outcome, publish_excluded,
    validate_issue, validate_repo, validate_slug,
};
pub use oos::{
    DesignOosAnnotation, DesignOosIssueOutput, design_oos_annotate, design_oos_has_filed_urls,
    design_oos_has_priority, design_oos_identity_signature, design_oos_priority_map,
    design_oos_promote_pool, design_oos_publishable, design_oos_recover_accepted,
    design_oos_split_private, design_oos_unfiled, parse_design_oos_issue_output,
};
pub use pause::{
    DESIGN_PAUSE_END, DESIGN_PAUSE_START, PauseMarker, determine_pause_step, parse_pause_marker,
    pause_body_hash, render_pause_state, strip_pause_markers, valid_pause_step,
};

pub use plan_grammar::{
    CANONICAL_TRAILER_ORDER, FIRM_HEADING_KINDS, FORCE_PLAN_CONTRACT_ERROR, HEADING_KINDS,
    HeadingEvent, HeadingKind, HeadingMatch, M1_DEFECT_TOKENS, M2_DEFECT_TOKENS,
    OPTIONAL_SIZE_TRAILER_KEYS, PLAN_DEFECT_ORDER, PlanTrailers, PlanValidationResult,
    TRAILER_KEYS, TrailerKey, TrailerMatch, TrailerValue, compose_trailer_lines, grammar_prompt,
    is_fence_marker, iter_firm_headings, iter_heading_events, iter_plan_headings,
    iter_trailer_lines, match_heading, match_trailer_line, parse_final_trailers,
    terminal_diff_lines, validate_plan_contract, validate_plan_facets,
};
pub use plan_quality::{
    HEADER as PLAN_COMMAND_TSV_HEADER, OVERSIZE_OVERRIDE_OPERATOR, OptionalMetadata,
    PLAN_SIZE_MAX_DIFF_ADDED, PLAN_SIZE_MAX_DIFF_LINES, PLAN_SIZE_MAX_FIRM_HEADINGS,
    PLAN_SIZE_MAX_PLAN_BODY_LINES, PLAN_SIZE_MAX_SURFACES, PLAN_SIZE_TRIGGER_REASONS,
    PlanCommandRow, PlanSizeAssessment, ValidationSummary, assess_plan_size,
    compose_plan_goals_test, covered_plan_size_trigger_reasons, drift_exceeds, drift_ratio_token,
    firm_heading_count, firm_heading_paths, parse_optional_metadata, parse_plan_commands,
    parse_plan_size_trigger_reason_set, plan_size_trigger_reasons, plan_surface, plan_surfaces,
    render_plan_command_tsv, set_oversize_override_text, validate_difficulty_metadata,
};
pub use publish::{
    AssessmentCompleteness, BLOCKED_REVIEW_STATUSES, PUBLISH_RESULT_ENV_ALLOW, ReviewProvenance,
    TERMINAL_STATUSES_REQUIRING_SENTINEL, blocked_review_reason,
    check_guideline_assessment_completeness, check_invariant_assessment_completeness,
    count_missing_script_defects, extract_diagram_sections, guideline_exception_valid,
    is_publish_attempt_id, is_repo_slug, persisted_note_publishable, review_provenance,
    sanitizer_reason_token, splice_plan_provenance,
};

pub use plan_scout::{
    DynamicArchetype, EMPTY_MANIFEST_TEXT, INVALID_ARCHETYPES_SHAPE, MAX_ARCHETYPE_WEIGHT,
    MAX_CONTEXT_BYTES, MAX_STAGED_BYTES, ManifestResult, PLAN_ONLY_RESERVED,
    REQUIRED_CLOSING_SENTENCE, REVIEW_RESERVED, SCOUT_RAW_RATING_BASENAME, ScoutDifficultySidecar,
    ensure_closing_sentence, extract_valid_fenced_json_text, render_difficulty_sidecar,
    render_manifest, reserved_for_mode, unsafe_plan_delimiter, unsafe_prompt_body,
    unsafe_rationale, unsafe_wrapper_tag, validate_dynamic_manifest,
};
