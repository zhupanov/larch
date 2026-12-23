use std::{collections::BTreeMap, env, future::Future, process::ExitCode, time::Duration};

use crate::{github_repository_resolution, test_shards};
use clap::{Args, ValueEnum};
use jiff::Timestamp;
use larch_adapters::{
    AddRequest, BranchMutationRequest, CheckoutRequest, CommitMessage, CommitRequest, FetchRequest,
    ForceWithLease, GitCli, GitCliPolicy, GitPath, GitRef, GitRefspec, GitRemote, GixRepository,
    PushRequest, RepositoryRoot, RestoreRequest, TokioProcessRunner, atomic_write_utf8,
    github::{OctocrabGitHubService, PullRequestSpec},
    read_utf8,
    runtime::{Cancellation, LarchRuntime},
};
use larch_core::{
    CiTimingRunSelection, GitHubActionsService, GitHubMutationOutcome, GitHubRepositoryRef, Head,
    MAX_RUST_COVERAGE_SHARDS, RepositoryRead, Revision, StatusOptions, WorkflowDispatchRequest,
    WorkflowRun, WorkflowRunFilters, collect_harness_timing, collect_job_timing,
    collect_rust_coverage_job_timing, plan_json, timestamp, verify_json,
};
use serde::Deserialize;
use serde_json::json;
const MAKEFILE: &str = "Makefile";
const CI_WORKFLOW: &str = ".github/workflows/ci.yaml";
const MAIN: &str = "main";
const DEFAULT_WORKFLOW: &str = "ci.yaml";
const WORKFLOW_POLL: Duration = Duration::from_secs(15);
const WORKFLOW_WAIT_LIMIT: Duration = Duration::from_mins(30);
const WORKFLOW_LIST_LIMIT: usize = 20;
const WORKFLOW_EVENT: &str = "workflow_dispatch";
const RUST_PRODUCTION_HEADER: &str = "\n  rust-full-shards:\n";
const RUST_PRODUCTION_FOOTER: &str = "\n  # Manual profile sweeps";
const RUST_SHARD_MATRIX_PREFIX: &str = "        shard: [";
const RUST_PRODUCER_SHARD_COUNT_PREFIX: &str = "      COVERAGE_SHARD_COUNT: \"";
const RUST_AGGREGATE_SHARD_COUNT_PREFIX: &str = "      RUST_COVERAGE_SHARD_COUNT: \"";
#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
enum RebalanceKind {
    Harness,
    Rust,
    All,
}
impl RebalanceKind {
    const fn includes_harness(self) -> bool {
        matches!(self, Self::Harness | Self::All)
    }
    const fn includes_rust(self) -> bool {
        matches!(self, Self::Rust | Self::All)
    }
    const fn wire(self) -> &'static str {
        match self {
            Self::Harness => "harness",
            Self::Rust => "rust",
            Self::All => "all",
        }
    }
    const fn commit_label(self) -> &'static str {
        match self {
            Self::Harness => "harness",
            Self::Rust => "rust",
            Self::All => "harness+rust",
        }
    }
}
#[derive(Clone, Debug)]
struct CompileAffinityArgument {
    target: String,
    group: String,
    setup_seconds: f64,
}
#[derive(Args, Clone, Debug)]
pub struct RebalanceRunArguments {
    #[arg(long, value_enum, default_value_t = RebalanceKind::All)]
    kind: RebalanceKind,
    #[arg(long, value_parser = crate::parse_repository)]
    repo: Option<GitHubRepositoryRef>,
    #[arg(long, default_value_t = 5, value_parser = parse_run_count)]
    n_runs: usize,
    #[arg(long, default_value = "rebalance-shards", value_parser = parse_branch_prefix)]
    branch_prefix: String,
    #[arg(long, default_value_t = 3, value_parser = parse_run_count)]
    n_verify_runs: usize,
    #[arg(long, value_parser = parse_rust_shard_count)]
    n_rust_shards: Option<u32>,
    #[arg(long, default_value_t = 300.0, value_parser = parse_positive_f64)]
    max_shard_wall_clock: f64,
    #[arg(long, default_value_t = 600.0, value_parser = parse_positive_f64)]
    max_rust_shard_wall_clock: f64,
    #[arg(long, value_parser = parse_experiment_note)]
    experimental_wall_clock_override: Option<String>,
    #[arg(long, value_parser = parse_compile_affinity)]
    compile_affinity: Vec<CompileAffinityArgument>,
    #[arg(long, default_value = DEFAULT_WORKFLOW, value_parser = parse_selector)]
    workflow: String,
    #[arg(long, default_value = MAIN, value_parser = parse_selector)]
    baseline_branch: String,
    #[arg(long)]
    dry_run: bool,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Artifact {
    Makefile,
    CiWorkflow,
}
impl Artifact {
    const fn path(self) -> &'static str {
        match self {
            Self::Makefile => MAKEFILE,
            Self::CiWorkflow => CI_WORKFLOW,
        }
    }
}
#[derive(Clone, Debug)]
struct HarnessPlan {
    current_shards: BTreeMap<u32, Vec<String>>,
    proposed_shards: BTreeMap<u32, Vec<String>>,
    predicted_packed_spread: f64,
    baseline_slowest_wall_clock: f64,
    baseline_runner_seconds: f64,
    approved_slowest_wall_clock: f64,
    changed: bool,
}
#[derive(Clone, Debug)]
struct RustPlan {
    current_shard_count: u32,
    shard_count: u32,
    baseline_slowest_wall_clock: f64,
    approved_slowest_wall_clock: f64,
    changed: bool,
}
#[derive(Clone, Debug)]
struct PreparedPlan {
    kind: RebalanceKind,
    repository: GitHubRepositoryRef,
    harness: Option<HarnessPlan>,
    rust: Option<RustPlan>,
    decision: String,
}

struct PlanningState {
    harness: Option<BTreeMap<u32, Vec<String>>>,
    rust_shard_count: Option<u32>,
}

struct PlanningTimings {
    harness: Option<(larch_core::HarnessTimingReport, larch_core::JobTimingReport)>,
    rust: Option<larch_core::JobTimingReport>,
}

struct PlanRequestEvidence<'a> {
    current_harness: Option<&'a BTreeMap<u32, Vec<String>>>,
    harness_timing: Option<&'a larch_core::HarnessTimingReport>,
    jobs_timing: Option<&'a larch_core::JobTimingReport>,
    current_rust_shard_count: Option<u32>,
    rust_timing: Option<&'a larch_core::JobTimingReport>,
}

impl PreparedPlan {
    fn is_noop(&self) -> bool {
        self.harness.as_ref().is_none_or(|plan| !plan.changed)
            && self.rust.as_ref().is_none_or(|plan| !plan.changed)
    }
}
#[derive(Clone, Debug)]
struct PublishedPullRequest {
    number: u64,
    url: String,
    branch: String,
    head_sha: String,
}
trait WorkflowPort {
    fn prepare(&mut self, arguments: &RebalanceRunArguments) -> Result<PreparedPlan, String>;
    fn revalidate_for_write(&mut self) -> Result<(), String>;
    fn write_candidates(&mut self, plan: &PreparedPlan) -> Result<Vec<Artifact>, String>;
    fn publish(
        &mut self,
        arguments: &RebalanceRunArguments,
        plan: &PreparedPlan,
        artifacts: &[Artifact],
        branch: &str,
    ) -> Result<PublishedPullRequest, String>;
    fn recover_publish_failure(
        &mut self,
        artifacts: &[Artifact],
        branch: &str,
    ) -> Result<(), String>;
    fn verify(
        &mut self,
        arguments: &RebalanceRunArguments,
        plan: &PreparedPlan,
        pull_request: &PublishedPullRequest,
    ) -> Result<(), String>;
}
pub fn run(arguments: &RebalanceRunArguments) -> Result<ExitCode, String> {
    let mut services = ProductionWorkflow::new()?;
    execute(&mut services, arguments)
}

fn execute<P: WorkflowPort>(
    services: &mut P,
    arguments: &RebalanceRunArguments,
) -> Result<ExitCode, String> {
    let plan = services.prepare(arguments)?;
    println!(
        "Repo   : {}/{}",
        plan.repository.owner(),
        plan.repository.name()
    );
    println!("Kind   : {}", plan.kind.wire());
    println!("Plan   : {}", plan.decision);
    if plan.is_noop() {
        println!("No shard artifact changes needed; exiting before branch creation.");
        return Ok(ExitCode::SUCCESS);
    }
    if arguments.dry_run {
        println!(
            "Dry run complete; no candidate artifact, branch, push, PR, or workflow was created."
        );
        return Ok(ExitCode::SUCCESS);
    }
    services.revalidate_for_write()?;
    let artifacts = services.write_candidates(&plan)?;
    let branch = branch_name(&arguments.branch_prefix);
    let pull_request = match services.publish(arguments, &plan, &artifacts, &branch) {
        Ok(pull_request) => pull_request,
        Err(error) => {
            let recovery = services.recover_publish_failure(&artifacts, &branch);
            return match recovery {
                Ok(()) => Err(error),
                Err(recovery_error) => Err(format!("{error}; rollback failed: {recovery_error}")),
            };
        }
    };
    if let Err(error) = services.verify(arguments, &plan, &pull_request) {
        return Err(format!(
            "{error}; PR remains available at {}",
            pull_request.url
        ));
    }
    println!(
        "PR #{} is ready for review: {}",
        pull_request.number, pull_request.url
    );
    println!("Merge remains operator-owned.");
    Ok(ExitCode::SUCCESS)
}

struct ProductionWorkflow {
    root: RepositoryRoot,
    repository: GixRepository,
    runtime: LarchRuntime,
    cancellation: Cancellation,
    runner: TokioProcessRunner,
    github: Option<OctocrabGitHubService>,
    git_policy: GitCliPolicy,
    created_branch: Option<String>,
    pushed_branch: Option<String>,
}

impl ProductionWorkflow {
    fn new() -> Result<Self, String> {
        let cwd = env::current_dir()
            .map_err(|error| format!("cannot resolve working directory: {error}"))?;
        let root = RepositoryRoot::resolve(Some(&cwd))
            .map_err(|error| format!("cannot resolve repository root: {error}"))?;
        let repository = GixRepository::discover(root.path())
            .map_err(|error| format!("cannot open repository: {error}"))?;
        let runtime = LarchRuntime::new()
            .map_err(|error| format!("cannot initialize larch runtime: {error}"))?;
        let cancellation = Cancellation::new();
        let runner = TokioProcessRunner::default();
        let github = runtime
            .block_on(OctocrabGitHubService::from_gh(
                &runner,
                root.path(),
                &cancellation,
            ))
            .map_err(|error| format!("cannot initialize GitHub service: {error}"))?;
        let git_policy = GitCliPolicy::new(root.path().to_path_buf())
            .map_err(|error| format!("cannot initialize Git owner: {error}"))?;
        Ok(Self {
            root,
            repository,
            runtime,
            cancellation,
            runner,
            github: Some(github),
            git_policy,
            created_branch: None,
            pushed_branch: None,
        })
    }

    fn git(&self) -> GitCli<'_, TokioProcessRunner> {
        GitCli::new(&self.runner, self.git_policy.clone())
    }

    fn github(&self) -> Result<&OctocrabGitHubService, String> {
        self.github
            .as_ref()
            .ok_or_else(|| "GitHub service was not initialized".to_owned())
    }

    fn repository_for(arguments: &RebalanceRunArguments) -> Result<GitHubRepositoryRef, String> {
        let slug = github_repository_resolution::remote_slug("origin")
            .ok_or_else(|| "origin repository could not be resolved".to_owned())?;
        let origin = github_repository_resolution::repository_ref(&slug)
            .map_err(|()| "origin repository could not be resolved".to_owned())?;
        selected_repository(arguments.repo.as_ref(), origin)
    }

    fn fetch_and_require_immutable_main(&self) -> Result<(), String> {
        let remote = GitRemote::new("origin").map_err(|error| error.to_string())?;
        let refspec = GitRefspec::new("refs/heads/main:refs/remotes/origin/main")
            .map_err(|error| error.to_string())?;
        self.runtime
            .block_on(self.git().fetch(
                FetchRequest {
                    remote,
                    refspec: Some(refspec),
                    quiet: true,
                    no_tags: true,
                    mode: larch_adapters::FetchMode::Standard,
                },
                &self.cancellation,
            ))
            .map_err(|error| format!("cannot refresh origin/main: {error}"))?;
        let head = self.repository.head().map_err(|error| error.to_string())?;
        let Head::Symbolic { name, target } = head else {
            return Err("immutable-main evidence requires a symbolic main checkout".to_owned());
        };
        if name.as_bytes() != b"refs/heads/main" {
            return Err("immutable-main evidence requires the local main branch".to_owned());
        }
        let local = self.resolve(MAIN)?;
        let origin = self.resolve("origin/main")?;
        if target != local || local != origin {
            return Err(
                "immutable-main evidence requires HEAD, main, and origin/main to match".to_owned(),
            );
        }
        let status = self
            .repository
            .local_status(&StatusOptions::default())
            .map_err(|error| format!("cannot inspect repository state: {error}"))?;
        if status.is_dirty() {
            return Err("refusing to rebalance from a dirty repository".to_owned());
        }
        let references = self
            .repository
            .references()
            .map_err(|error| error.to_string())?;
        if references
            .iter()
            .any(|reference| reference.name.as_bytes() == b"refs/stash")
        {
            return Err("refusing to rebalance while git stash is nonempty".to_owned());
        }
        Ok(())
    }

    fn resolve(&self, revision: &str) -> Result<larch_core::ObjectId, String> {
        self.repository
            .resolve_revision(&Revision::new(revision.as_bytes()))
            .map_err(|_| format!("immutable-main evidence is missing {revision}"))
    }

    fn makefile(
        &self,
        intent: larch_adapters::PathIntent,
    ) -> Result<larch_adapters::ConfinedPath, String> {
        self.root
            .confine(MAKEFILE, intent)
            .map_err(|error| format!("cannot safely access {MAKEFILE}: {error}"))
    }

    fn ci_workflow(
        &self,
        intent: larch_adapters::PathIntent,
    ) -> Result<larch_adapters::ConfinedPath, String> {
        self.root
            .confine(CI_WORKFLOW, intent)
            .map_err(|error| format!("cannot safely access {CI_WORKFLOW}: {error}"))
    }

    fn read_planning_state(
        &self,
        arguments: &RebalanceRunArguments,
    ) -> Result<PlanningState, String> {
        let harness = arguments
            .kind
            .includes_harness()
            .then(|| {
                self.makefile(larch_adapters::PathIntent::Read)
                    .and_then(|path| test_shards::read_makefile_shard_map(&path))
            })
            .transpose()?;
        let rust_shard_count = arguments
            .kind
            .includes_rust()
            .then(|| self.read_rust_shard_count())
            .transpose()?;
        Ok(PlanningState {
            harness,
            rust_shard_count,
        })
    }

    fn collect_plan_timings(
        &self,
        github: &OctocrabGitHubService,
        repository: &GitHubRepositoryRef,
        arguments: &RebalanceRunArguments,
        state: &PlanningState,
    ) -> Result<PlanningTimings, String> {
        self.runtime.block_on(async {
            let selection = CiTimingRunSelection::Recent {
                branch: arguments.baseline_branch.clone(),
                workflow: arguments.workflow.clone(),
                limit: arguments.n_runs,
            };
            let harness = if let Some(shards) = &state.harness {
                let targets = shards.values().flatten().cloned().collect::<Vec<_>>();
                let timing = collect_harness_timing(
                    github,
                    repository,
                    &selection,
                    &targets,
                    &self.cancellation,
                )
                .await
                .map_err(|error| error.to_string())?;
                let jobs = collect_job_timing(
                    github,
                    repository,
                    &timing.sampled_run_ids,
                    &self.cancellation,
                )
                .await
                .map_err(|error| error.to_string())?;
                Some((timing, jobs))
            } else {
                None
            };
            let rust = if state.rust_shard_count.is_some() {
                Some(
                    collect_rust_coverage_job_timing(
                        github,
                        repository,
                        &selection,
                        &self.cancellation,
                    )
                    .await
                    .map_err(|error| error.to_string())?,
                )
            } else {
                None
            };
            Ok(PlanningTimings { harness, rust })
        })
    }

    fn collect_plan(
        &self,
        arguments: &RebalanceRunArguments,
        repository: &GitHubRepositoryRef,
    ) -> Result<PreparedPlan, String> {
        let github = self.github()?;
        let state = self.read_planning_state(arguments)?;
        let timings = self.collect_plan_timings(github, repository, arguments, &state)?;
        let (harness_timing, jobs_timing) = timings
            .harness
            .as_ref()
            .map_or((None, None), |(harness, jobs)| (Some(harness), Some(jobs)));
        let request = plan_request(
            arguments,
            &PlanRequestEvidence {
                current_harness: state.harness.as_ref(),
                harness_timing,
                jobs_timing,
                current_rust_shard_count: state.rust_shard_count,
                rust_timing: timings.rust.as_ref(),
            },
        )?;
        let result = plan_json(&request)?;
        let response: PlanResponse = serde_json::from_str(&result.json)
            .map_err(|error| format!("invalid rebalance-tests plan response: {error}"))?;
        if !result.success || response.decision == "rejected" {
            return Err(format_plan_rejection(&response));
        }
        response.into_prepared(arguments.kind, repository.clone(), state.harness)
    }

    fn read_rust_shard_count(&self) -> Result<u32, String> {
        let path = self.ci_workflow(larch_adapters::PathIntent::Read)?;
        rust_workflow_shard_count(&read_utf8(&path).map_err(|error| error.to_string())?)
    }

    fn restore_artifacts(&self, artifacts: &[Artifact]) -> Result<(), String> {
        if artifacts.is_empty() {
            return Ok(());
        }
        let paths = artifact_git_paths(artifacts)?;
        self.runtime
            .block_on(async {
                let git = self.git();
                git.restore(
                    RestoreRequest {
                        source: None,
                        staged: true,
                        paths: paths.clone(),
                    },
                    &self.cancellation,
                )
                .await
                .map_err(|error| error.to_string())?;
                git.checkout(
                    CheckoutRequest::Paths {
                        ours: false,
                        theirs: false,
                        paths,
                    },
                    &self.cancellation,
                )
                .await
                .map_err(|error| error.to_string())
            })
            .map(|_| ())
            .map_err(|error| format!("cannot restore candidate artifacts: {error}"))
    }

    fn rollback_write_failure(&self, artifacts: &[Artifact], error: String) -> String {
        match self.restore_artifacts(artifacts) {
            Ok(()) => error,
            Err(rollback) => format!("{error}; rollback failed: {rollback}"),
        }
    }

    fn checkout_main(&self) -> Result<(), String> {
        self.runtime
            .block_on(self.git().checkout(
                CheckoutRequest::Branch {
                    create: false,
                    force: false,
                    no_track: false,
                    name: GitRef::new(MAIN).map_err(|error| error.to_string())?,
                    start_point: None,
                },
                &self.cancellation,
            ))
            .map(|_| ())
            .map_err(|error| format!("cannot restore the main checkout: {error}"))
    }
    fn remove_created_branch(&mut self, branch: &str) -> Result<(), String> {
        if self.created_branch.as_deref() != Some(branch) {
            return Ok(());
        }
        self.runtime
            .block_on(self.git().branch_mutation(
                BranchMutationRequest::Delete {
                    force: true,
                    name: GitRef::new(branch).map_err(|error| error.to_string())?,
                },
                &self.cancellation,
            ))
            .map_err(|error| format!("cannot remove failed local branch {branch}: {error}"))?;
        self.created_branch = None;
        Ok(())
    }
    fn push_branch(&mut self, branch: &str) -> Result<(), String> {
        let remote = GitRemote::new("origin").map_err(|error| error.to_string())?;
        let destination = format!("refs/heads/{branch}");
        let refspec = GitRefspec::new(format!("refs/heads/{branch}:{destination}"))
            .map_err(|error| error.to_string())?;
        let reference = GitRef::new(&destination).map_err(|error| error.to_string())?;
        // A transport error can arrive after the remote accepts this ref.
        self.pushed_branch = Some(branch.to_owned());
        let git = self.git();
        self.runtime
            .block_on(git.push(
                PushRequest {
                    remote: larch_adapters::GitPushTarget::Configured(remote),
                    refspecs: vec![refspec],
                    force_with_lease: Some(ForceWithLease::ExpectingAbsent { reference }),
                    set_upstream: true,
                    prune: false,
                },
                &self.cancellation,
            ))
            .map(|_| ())
            .map_err(|error| format!("cannot push rebalance branch: {error}"))
    }
    fn dispatch_and_wait(
        &self,
        repository: &GitHubRepositoryRef,
        workflow: &str,
        branch: &str,
        head_sha: &str,
        n_runs: usize,
    ) -> Result<Vec<u64>, String> {
        let github = self.github()?;
        self.runtime.block_on(async {
            let mut seen = Vec::new();
            let mut completed = Vec::new();
            for _ in 0..n_runs {
                let mut before = list_workflow_ids(
                    github,
                    repository,
                    workflow,
                    branch,
                    head_sha,
                    &self.cancellation,
                )
                .await?;
                before.extend(&seen);
                before.sort_unstable();
                before.dedup();
                let outcome = github
                    .dispatch_workflow(
                        &WorkflowDispatchRequest {
                            repository: repository.clone(),
                            workflow: workflow.to_owned(),
                            git_reference: branch.to_owned(),
                            inputs: BTreeMap::new(),
                        },
                        &self.cancellation,
                    )
                    .await
                    .map_err(|error| format!("workflow dispatch failed: {error}"))?;
                if outcome == GitHubMutationOutcome::Ambiguous {
                    return Err("workflow dispatch outcome is ambiguous; refusing to guess a verification run".to_owned());
                }
                let run = wait_for_completed_run(
                    github,
                    repository,
                    workflow,
                    branch,
                    head_sha,
                    &before,
                    &self.cancellation,
                )
                .await?;
                seen.push(run);
                completed.push(run);
            }
            Ok(completed)
        })
    }
}
impl WorkflowPort for ProductionWorkflow {
    fn prepare(&mut self, arguments: &RebalanceRunArguments) -> Result<PreparedPlan, String> {
        self.fetch_and_require_immutable_main()?;
        let repository = Self::repository_for(arguments)?;
        self.collect_plan(arguments, &repository)
    }

    fn revalidate_for_write(&mut self) -> Result<(), String> {
        self.fetch_and_require_immutable_main()
    }

    fn write_candidates(&mut self, plan: &PreparedPlan) -> Result<Vec<Artifact>, String> {
        let mut written = Vec::new();
        if let Some(harness) = &plan.harness
            && harness.changed
        {
            test_shards::validate_rebalanced_harness_shards(
                &harness.current_shards,
                &harness.proposed_shards,
            )?;
            let source = self.makefile(larch_adapters::PathIntent::Read)?;
            let target = self.makefile(larch_adapters::PathIntent::Write)?;
            written.push(Artifact::Makefile);
            if let Err(error) =
                test_shards::write_makefile_shard_map(&source, &target, &harness.proposed_shards)
            {
                return Err(self.rollback_write_failure(
                    &written,
                    format!("cannot write {MAKEFILE}: {error}"),
                ));
            }
        }
        let rust_shard_count = plan
            .rust
            .as_ref()
            .filter(|rust| rust.changed)
            .map(|rust| rust.shard_count);
        if rust_shard_count.is_some() {
            let source = self
                .ci_workflow(larch_adapters::PathIntent::Read)
                .map_err(|error| self.rollback_write_failure(&written, error))?;
            let source_text = read_utf8(&source)
                .map_err(|error| self.rollback_write_failure(&written, error.to_string()))?;
            let mut rendered = source_text;
            if let Some(shard_count) = rust_shard_count {
                rendered = rewrite_rust_workflow_shard_count(&rendered, shard_count)
                    .map_err(|error| self.rollback_write_failure(&written, error))?;
            }
            let target = self
                .ci_workflow(larch_adapters::PathIntent::Write)
                .map_err(|error| self.rollback_write_failure(&written, error))?;
            written.push(Artifact::CiWorkflow);
            if let Err(error) = atomic_write_utf8(&target, &rendered, 0o644) {
                return Err(self.rollback_write_failure(
                    &written,
                    format!("cannot write {CI_WORKFLOW}: {error}"),
                ));
            }
        }
        Ok(written)
    }
    fn publish(
        &mut self,
        arguments: &RebalanceRunArguments,
        plan: &PreparedPlan,
        artifacts: &[Artifact],
        branch: &str,
    ) -> Result<PublishedPullRequest, String> {
        let branch_ref = GitRef::new(branch).map_err(|error| error.to_string())?;
        let paths = artifact_git_paths(artifacts)?;
        self.runtime.block_on(async {
            let git = self.git();
            git.branch_mutation(
                BranchMutationRequest::Create {
                    force: false,
                    name: branch_ref.clone(),
                    start_point: Some(GitRef::new("HEAD").map_err(|error| error.to_string())?),
                },
                &self.cancellation,
            )
            .await
            .map_err(|error| format!("cannot create rebalance branch: {error}"))
        })?;
        self.created_branch = Some(branch.to_owned());
        self.runtime.block_on(async {
            let git = self.git();
            git.checkout(
                CheckoutRequest::Branch {
                    create: false,
                    force: false,
                    no_track: false,
                    name: branch_ref.clone(),
                    start_point: None,
                },
                &self.cancellation,
            )
            .await
            .map_err(|error| format!("cannot checkout rebalance branch: {error}"))?;
            git.add(
                AddRequest {
                    all: false,
                    force: false,
                    pathspec_from_file: None,
                    pathspec_file_nul: false,
                    paths,
                },
                &self.cancellation,
            )
            .await
            .map_err(|error| format!("cannot stage rebalance artifacts: {error}"))?;
            git.commit(
                CommitRequest {
                    message: Some(CommitMessage::Literal(
                        commit_subject(arguments.kind).into(),
                    )),
                    amend: false,
                    no_edit: false,
                    allow_empty: false,
                    only: false,
                    pathspec_from_file: None,
                    pathspec_file_nul: false,
                    paths: Vec::new(),
                },
                &self.cancellation,
            )
            .await
            .map_err(|error| format!("cannot commit rebalance artifacts: {error}"))
        })?;
        let head_sha = self
            .repository
            .resolve_revision(&Revision::new(branch.as_bytes()))
            .map_err(|error| format!("cannot resolve rebalance branch commit {branch}: {error}"))?
            .to_hex();
        self.push_branch(branch)?;
        self.checkout_main()?;
        let body = pull_request_body(arguments, plan);
        let github = self.github()?;
        let created = self
            .runtime
            .block_on(github.create_pull_request(
                &self.cancellation,
                &PullRequestSpec {
                    owner: plan.repository.owner(),
                    repo: plan.repository.name(),
                    head: branch,
                    base: MAIN,
                    title: &commit_subject(arguments.kind),
                    body: &body,
                    draft: false,
                },
            ))
            .map_err(|error| format!("cannot create rebalance pull request: {error}"))?;
        let number = created.pull_request().number();
        Ok(PublishedPullRequest {
            number,
            url: format!(
                "https://github.com/{}/{}/pull/{number}",
                plan.repository.owner(),
                plan.repository.name()
            ),
            branch: branch.to_owned(),
            head_sha,
        })
    }

    fn recover_publish_failure(
        &mut self,
        artifacts: &[Artifact],
        branch: &str,
    ) -> Result<(), String> {
        let mut failures = Vec::new();
        if let Err(error) = self.checkout_main() {
            failures.push(error);
        }
        if let Err(error) = self.restore_artifacts(artifacts) {
            failures.push(error);
        }
        if let Err(error) = self.remove_created_branch(branch) {
            failures.push(error);
        }
        if self.pushed_branch.as_deref() == Some(branch) {
            failures.push(format!(
                "remote branch {branch} may exist after a failed publish; it was retained because the typed Git owner cannot safely prove a remote deletion"
            ));
        }
        if !failures.is_empty() {
            return Err(failures.join("; "));
        }
        Ok(())
    }

    fn verify(
        &mut self,
        arguments: &RebalanceRunArguments,
        plan: &PreparedPlan,
        pull_request: &PublishedPullRequest,
    ) -> Result<(), String> {
        let run_ids = self.dispatch_and_wait(
            &plan.repository,
            &arguments.workflow,
            &pull_request.branch,
            &pull_request.head_sha,
            arguments.n_verify_runs,
        )?;
        let github = self.github()?;
        let (harness_pair, rust) = self.runtime.block_on(async {
            let harness = if let Some(harness_plan) = &plan.harness {
                let targets = harness_plan
                    .proposed_shards
                    .values()
                    .flatten()
                    .cloned()
                    .collect::<Vec<_>>();
                let selection = CiTimingRunSelection::Explicit(run_ids.clone());
                let timing = collect_harness_timing(
                    github,
                    &plan.repository,
                    &selection,
                    &targets,
                    &self.cancellation,
                )
                .await
                .map_err(|error| error.to_string())?;
                let jobs =
                    collect_job_timing(github, &plan.repository, &run_ids, &self.cancellation)
                        .await
                        .map_err(|error| error.to_string())?;
                Ok::<_, String>(Some((timing, jobs)))
            } else {
                Ok(None)
            }?;
            let rust = if plan.rust.is_some() {
                let selection = CiTimingRunSelection::Explicit(run_ids.clone());
                Some(
                    collect_rust_coverage_job_timing(
                        github,
                        &plan.repository,
                        &selection,
                        &self.cancellation,
                    )
                    .await
                    .map_err(|error| error.to_string())?,
                )
            } else {
                None
            };
            Ok::<_, String>((harness, rust))
        })?;
        let (harness, jobs) =
            harness_pair.map_or((None, None), |(harness, jobs)| (Some(harness), Some(jobs)));
        let request = verify_request(
            arguments,
            plan,
            &run_ids,
            harness.as_ref(),
            jobs.as_ref(),
            rust.as_ref(),
        )?;
        let result = verify_json(&request)?;
        if !result.success {
            return Err(
                "rebalance verification rejected the measured workflow evidence".to_owned(),
            );
        }
        Ok(())
    }
}
#[derive(Deserialize)]
struct PlanResponse {
    decision: String,
    violations: Vec<String>,
    harness: Option<PlanHarnessResponse>,
    rust: Option<PlanRustResponse>,
}

#[derive(Deserialize)]
struct PlanHarnessResponse {
    proposed_shards: BTreeMap<u32, Vec<String>>,
    predicted_proposed: BTreeMap<u32, f64>,
    baseline_slowest_wall_clock: f64,
    baseline_runner_seconds: f64,
    approved_slowest_wall_clock: f64,
    is_noop: bool,
}

#[derive(Deserialize)]
struct PlanRustResponse {
    current_shard_count: u32,
    shard_count: u32,
    baseline_slowest_wall_clock: f64,
    approved_slowest_wall_clock: f64,
    is_noop: bool,
}

impl PlanResponse {
    fn into_prepared(
        self,
        kind: RebalanceKind,
        repository: GitHubRepositoryRef,
        current_harness: Option<BTreeMap<u32, Vec<String>>>,
    ) -> Result<PreparedPlan, String> {
        let harness = match self.harness {
            Some(response) => Some(HarnessPlan {
                current_shards: current_harness.ok_or_else(|| {
                    "plan response contained an unexpected harness leg".to_owned()
                })?,
                proposed_shards: response.proposed_shards,
                predicted_packed_spread: predicted_packed_spread(&response.predicted_proposed),
                baseline_slowest_wall_clock: response.baseline_slowest_wall_clock,
                baseline_runner_seconds: response.baseline_runner_seconds,
                approved_slowest_wall_clock: response.approved_slowest_wall_clock,
                changed: !response.is_noop,
            }),
            None => None,
        };
        let rust = self.rust.map(|response| RustPlan {
            current_shard_count: response.current_shard_count,
            shard_count: response.shard_count,
            baseline_slowest_wall_clock: response.baseline_slowest_wall_clock,
            approved_slowest_wall_clock: response.approved_slowest_wall_clock,
            changed: !response.is_noop,
        });
        if kind.includes_harness() != harness.is_some() || kind.includes_rust() != rust.is_some() {
            return Err("rebalance-tests plan response omitted a selected leg".to_owned());
        }
        Ok(PreparedPlan {
            kind,
            repository,
            harness,
            rust,
            decision: self.decision,
        })
    }
}
fn plan_request(
    arguments: &RebalanceRunArguments,
    evidence: &PlanRequestEvidence<'_>,
) -> Result<String, String> {
    let harness = match (
        evidence.current_harness,
        evidence.harness_timing,
        evidence.jobs_timing,
    ) {
        (Some(shards), Some(timing), Some(jobs)) => Some(json!({
            "expected_run_ids": timing.sampled_run_ids,
            "current_shards": shards,
            "timing": timing,
            "jobs": jobs,
        })),
        (None, None, None) => None,
        _ => return Err("incomplete harness planning evidence".to_owned()),
    };
    let rust = match (evidence.current_rust_shard_count, evidence.rust_timing) {
        (Some(shard_count), Some(timing)) => Some(json!({
            "expected_run_ids": timing.sampled_run_ids,
            "current_shard_count": shard_count,
            "timing": timing,
        })),
        (None, None) => None,
        _ => return Err("incomplete Rust coverage planning evidence".to_owned()),
    };
    serde_json::to_string(&json!({
        "schema_version": 2,
        "kind": "plan",
        "selection": arguments.kind.wire(),
        "options": {
            "max_shard_wall_clock": arguments.max_shard_wall_clock,
            "max_rust_shard_wall_clock": arguments.max_rust_shard_wall_clock,
            "n_rust_shards": arguments.n_rust_shards,
            "experimental_wall_clock_override": arguments.experimental_wall_clock_override,
            "compile_affinities": arguments.compile_affinity.iter().map(|affinity| json!({
                "target": affinity.target,
                "group": affinity.group,
                "setup_seconds": affinity.setup_seconds,
            })).collect::<Vec<_>>(),
        },
        "harness": harness,
        "rust": rust,
    }))
    .map_err(|error| format!("cannot render rebalance plan request: {error}"))
}

fn verify_request(
    arguments: &RebalanceRunArguments,
    plan: &PreparedPlan,
    run_ids: &[u64],
    harness_timing: Option<&larch_core::HarnessTimingReport>,
    jobs_timing: Option<&larch_core::JobTimingReport>,
    rust_timing: Option<&larch_core::JobTimingReport>,
) -> Result<String, String> {
    let harness = match (&plan.harness, harness_timing, jobs_timing) {
        (Some(plan), Some(timing), Some(jobs)) => Some(json!({
            "expected_run_ids": run_ids,
            "expected_shards": plan.proposed_shards,
            "baseline_slowest_wall_clock": plan.baseline_slowest_wall_clock,
            "baseline_runner_seconds": plan.baseline_runner_seconds,
            "approved_slowest_wall_clock": plan.approved_slowest_wall_clock,
            "timing": timing,
            "jobs": jobs,
        })),
        (None, None, None) => None,
        _ => return Err("incomplete harness verification evidence".to_owned()),
    };
    let rust = match (&plan.rust, rust_timing) {
        (Some(plan), Some(timing)) => Some(json!({
            "expected_run_ids": run_ids,
            "expected_shard_count": plan.shard_count,
            "baseline_shard_count": plan.current_shard_count,
            "baseline_slowest_wall_clock": plan.baseline_slowest_wall_clock,
            "approved_slowest_wall_clock": plan.approved_slowest_wall_clock,
            "timing": timing,
        })),
        (None, None) => None,
        _ => return Err("incomplete Rust coverage verification evidence".to_owned()),
    };
    serde_json::to_string(&json!({
        "schema_version": 2,
        "kind": "verify",
        "selection": arguments.kind.wire(),
        "options": {
            "max_shard_wall_clock": arguments.max_shard_wall_clock,
            "max_rust_shard_wall_clock": arguments.max_rust_shard_wall_clock,
            "experimental_wall_clock_override": arguments.experimental_wall_clock_override,
        },
        "harness": harness,
        "rust": rust,
    }))
    .map_err(|error| format!("cannot render rebalance verification request: {error}"))
}

fn artifact_git_paths(artifacts: &[Artifact]) -> Result<Vec<GitPath>, String> {
    artifacts
        .iter()
        .map(|artifact| GitPath::new(artifact.path()).map_err(|error| error.to_string()))
        .collect()
}

fn matrix_shard_count(line: &str, prefix: &str, label: &str) -> Result<u32, String> {
    let members = line
        .strip_prefix(prefix)
        .and_then(|value| value.strip_suffix(']'))
        .ok_or_else(|| format!("rebalance-tests {label} shard matrix has invalid syntax"))?;
    let shards = members
        .split(',')
        .map(str::trim)
        .map(str::parse::<u32>)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| format!("rebalance-tests {label} shard matrix has a non-numeric member"))?;
    let count = u32::try_from(shards.len())
        .map_err(|_| format!("rebalance-tests {label} shard matrix is too large"))?;
    if count == 0 || shards.iter().copied().ne(1..=count) {
        return Err(format!(
            "rebalance-tests {label} shard matrix must contain contiguous shard ids from 1"
        ));
    }
    Ok(count)
}

fn render_shard_list(count: u32) -> String {
    (1..=count)
        .map(|shard| shard.to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

fn rust_workflow_shard_count(source: &str) -> Result<u32, String> {
    let (_, body, _) = split_rust_production_block(source)?;
    let matrix_line = unique_rust_line(body, RUST_SHARD_MATRIX_PREFIX, "matrix")?;
    let matrix = matrix_shard_count(matrix_line, RUST_SHARD_MATRIX_PREFIX, "Rust coverage")?;
    let producer = rust_configured_shard_count(
        body,
        RUST_PRODUCER_SHARD_COUNT_PREFIX,
        "producer environment",
    )?;
    let aggregate = rust_configured_shard_count(
        body,
        RUST_AGGREGATE_SHARD_COUNT_PREFIX,
        "aggregate environment",
    )?;
    if matrix != producer || matrix != aggregate {
        return Err(format!(
            "rebalance-tests Rust coverage shard count is inconsistent: matrix={matrix}, producer={producer}, aggregate={aggregate}"
        ));
    }
    Ok(matrix)
}

fn rewrite_rust_workflow_shard_count(source: &str, count: u32) -> Result<String, String> {
    if count == 0 || count > MAX_RUST_COVERAGE_SHARDS {
        return Err(format!(
            "rebalance-tests Rust coverage shard count must be from 1 through {MAX_RUST_COVERAGE_SHARDS}"
        ));
    }
    let (before, body, after) = split_rust_production_block(source)?;
    let previous = rust_workflow_shard_count(source)?;
    if previous == count {
        return Ok(source.to_owned());
    }
    let matrix = unique_rust_line(body, RUST_SHARD_MATRIX_PREFIX, "matrix")?;
    let producer = unique_rust_line(
        body,
        RUST_PRODUCER_SHARD_COUNT_PREFIX,
        "producer environment",
    )?;
    let aggregate = unique_rust_line(
        body,
        RUST_AGGREGATE_SHARD_COUNT_PREFIX,
        "aggregate environment",
    )?;
    let rendered_body = body
        .replacen(
            matrix,
            &format!("{RUST_SHARD_MATRIX_PREFIX}{}]", render_shard_list(count)),
            1,
        )
        .replacen(
            producer,
            &format!("{RUST_PRODUCER_SHARD_COUNT_PREFIX}{count}\""),
            1,
        )
        .replacen(
            aggregate,
            &format!("{RUST_AGGREGATE_SHARD_COUNT_PREFIX}{count}\""),
            1,
        );
    Ok(format!(
        "{before}{RUST_PRODUCTION_HEADER}{rendered_body}{RUST_PRODUCTION_FOOTER}{after}"
    ))
}

fn split_rust_production_block(source: &str) -> Result<(&str, &str, &str), String> {
    if source.matches(RUST_PRODUCTION_HEADER).count() != 1
        || source.matches(RUST_PRODUCTION_FOOTER).count() != 1
    {
        return Err(format!(
            "rebalance-tests requires one unambiguous Rust coverage job boundary in {CI_WORKFLOW}"
        ));
    }
    let (before, remainder) = source.split_once(RUST_PRODUCTION_HEADER).ok_or_else(|| {
        format!("rebalance-tests cannot find the Rust coverage shard job in {CI_WORKFLOW}")
    })?;
    let (body, after) = remainder
        .split_once(RUST_PRODUCTION_FOOTER)
        .ok_or_else(|| {
            format!("rebalance-tests cannot find the Rust coverage job boundary in {CI_WORKFLOW}")
        })?;
    Ok((before, body, after))
}

fn unique_rust_line<'a>(body: &'a str, prefix: &str, label: &str) -> Result<&'a str, String> {
    let matches = body
        .lines()
        .filter(|line| line.starts_with(prefix))
        .collect::<Vec<_>>();
    match matches.as_slice() {
        [line] => Ok(*line),
        [] => Err(format!(
            "rebalance-tests cannot find the Rust coverage {label} line in {CI_WORKFLOW}"
        )),
        _ => Err(format!(
            "rebalance-tests found multiple Rust coverage {label} lines in {CI_WORKFLOW}"
        )),
    }
}

fn rust_configured_shard_count(body: &str, prefix: &str, label: &str) -> Result<u32, String> {
    let line = unique_rust_line(body, prefix, label)?;
    line.strip_prefix(prefix)
        .and_then(|value| value.strip_suffix('"'))
        .and_then(|value| value.parse().ok())
        .filter(|count: &u32| *count > 0 && *count <= MAX_RUST_COVERAGE_SHARDS)
        .ok_or_else(|| format!("rebalance-tests Rust coverage {label} has an invalid shard count"))
}

fn branch_name(prefix: &str) -> String {
    format!(
        "{}-{}",
        prefix,
        timestamp::format_utc(Timestamp::now(), "%Y%m%d-%H%M%S")
    )
}

fn commit_subject(kind: RebalanceKind) -> String {
    format!("chore: rebalance test shards ({})", kind.commit_label())
}

fn predicted_packed_spread(values: &BTreeMap<u32, f64>) -> f64 {
    let Some(lowest) = values.values().copied().min_by(f64::total_cmp) else {
        return 0.0;
    };
    values
        .values()
        .copied()
        .max_by(f64::total_cmp)
        .unwrap_or(lowest)
        - lowest
}

fn pull_request_body(arguments: &RebalanceRunArguments, plan: &PreparedPlan) -> String {
    let mut legs = Vec::new();
    let mut files = Vec::new();
    if plan.harness.is_some() {
        legs.push("harness");
        files.push(MAKEFILE);
    }
    if let Some(rust) = &plan.rust {
        legs.push("rust");
        if rust.changed && !files.contains(&CI_WORKFLOW) {
            files.push(CI_WORKFLOW);
        }
    }
    let mut body = vec![
        "Automatically generated by `/rebalance-tests`.".to_owned(),
        String::new(),
        format!("- Legs: {}", legs.join(", ")),
        format!("- Files: {}", files.join(", ")),
        format!(
            "- Baseline: {} successful runs on `{}`",
            arguments.n_runs, arguments.baseline_branch
        ),
        "- Merge remains operator-owned.".to_owned(),
    ];
    if let Some(harness) = &plan.harness {
        body.push(format!(
            "- Harness predicted packed spread: {:.1}s",
            harness.predicted_packed_spread
        ));
        body.push(format!(
            "- Harness baseline observed slowest shard: {:.1}s",
            harness.baseline_slowest_wall_clock
        ));
        body.push(format!(
            "- Harness baseline summed runner time: {:.1}s",
            harness.baseline_runner_seconds
        ));
        body.push(format!(
            "- Harness approved slowest-shard threshold: {:.1}s",
            harness.approved_slowest_wall_clock
        ));
        if let Some(note) = &arguments.experimental_wall_clock_override {
            body.push(format!("- Experimental wall-clock override: {note}"));
        }
    }
    if let Some(rust) = &plan.rust {
        body.push(format!(
            "- Rust coverage shards: {} to {}",
            rust.current_shard_count, rust.shard_count
        ));
        body.push(format!(
            "- Rust baseline observed slowest shard: {:.1}s",
            rust.baseline_slowest_wall_clock
        ));
        body.push(format!(
            "- Rust approved slowest-shard threshold: {:.1}s",
            rust.approved_slowest_wall_clock
        ));
    }
    body.join("\n") + "\n"
}

fn format_plan_rejection(response: &PlanResponse) -> String {
    if response.violations.is_empty() {
        "rebalance plan was rejected".to_owned()
    } else {
        format!(
            "rebalance plan was rejected: {}",
            response.violations.join("; ")
        )
    }
}

fn selected_repository(
    requested: Option<&GitHubRepositoryRef>,
    origin: GitHubRepositoryRef,
) -> Result<GitHubRepositoryRef, String> {
    match requested {
        Some(repository) if repository != &origin => Err(
            "--repo must match the origin remote because the rebalance branch is pushed to origin"
                .to_owned(),
        ),
        Some(repository) => Ok(repository.clone()),
        None => Ok(origin),
    }
}

async fn list_workflow_ids(
    service: &dyn GitHubActionsService,
    repository: &GitHubRepositoryRef,
    workflow: &str,
    branch: &str,
    head_sha: &str,
    cancellation: &Cancellation,
) -> Result<Vec<u64>, String> {
    let runs = service
        .list_workflow_runs(
            repository,
            &verification_run_filters(workflow, branch, head_sha),
            cancellation,
        )
        .await
        .map_err(|error| format!("cannot list verification workflow runs: {error}"))?;
    workflow_ids_from_runs(runs, head_sha)
}

fn workflow_ids_from_runs(runs: Vec<WorkflowRun>, head_sha: &str) -> Result<Vec<u64>, String> {
    validate_verification_runs(&runs, head_sha)?;
    Ok(runs.into_iter().map(|run| run.database_id).collect())
}

fn verification_run_filters(workflow: &str, branch: &str, head_sha: &str) -> WorkflowRunFilters {
    WorkflowRunFilters {
        branch: Some(branch.to_owned()),
        workflow: Some(workflow.to_owned()),
        event: Some(WORKFLOW_EVENT.to_owned()),
        commit: Some(head_sha.to_owned()),
        limit: WORKFLOW_LIST_LIMIT,
        ..WorkflowRunFilters::default()
    }
}

async fn wait_for_completed_run(
    service: &dyn GitHubActionsService,
    repository: &GitHubRepositoryRef,
    workflow: &str,
    branch: &str,
    head_sha: &str,
    excluded: &[u64],
    cancellation: &Cancellation,
) -> Result<u64, String> {
    wait_for_completed_run_from(
        || async {
            service
                .list_workflow_runs(
                    repository,
                    &verification_run_filters(workflow, branch, head_sha),
                    cancellation,
                )
                .await
                .map_err(|error| format!("cannot wait for verification workflow: {error}"))
        },
        head_sha,
        excluded,
    )
    .await
}

async fn wait_for_completed_run_from<F, Fut>(
    mut list_runs: F,
    head_sha: &str,
    excluded: &[u64],
) -> Result<u64, String>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<Vec<WorkflowRun>, String>>,
{
    let started = tokio::time::Instant::now();
    loop {
        let runs = list_runs().await?;
        if let Some(run_id) = select_verification_run(&runs, excluded, head_sha)? {
            return Ok(run_id);
        }
        if started.elapsed() >= WORKFLOW_WAIT_LIMIT {
            return Err("verification workflow did not complete before its deadline".to_owned());
        }
        tokio::time::sleep(WORKFLOW_POLL).await;
    }
}

fn select_verification_run(
    runs: &[WorkflowRun],
    excluded: &[u64],
    head_sha: &str,
) -> Result<Option<u64>, String> {
    validate_verification_runs(runs, head_sha)?;
    let candidates = runs
        .iter()
        .filter(|run| !excluded.contains(&run.database_id))
        .collect::<Vec<_>>();
    let [run] = candidates.as_slice() else {
        return if candidates.is_empty() {
            Ok(None)
        } else {
            Err("verification workflow selection is ambiguous".to_owned())
        };
    };
    if run.status != "completed" {
        return Ok(None);
    }
    if run.conclusion.as_deref() == Some("success") {
        Ok(Some(run.database_id))
    } else {
        Err(format!(
            "verification workflow {} completed with {:?}",
            run.database_id, run.conclusion
        ))
    }
}

fn validate_verification_runs(runs: &[WorkflowRun], head_sha: &str) -> Result<(), String> {
    runs.iter()
        .all(|run| run.event == WORKFLOW_EVENT && run.head_sha == head_sha)
        .then_some(())
        .ok_or_else(|| {
            "verification workflow listing did not honor event and head revision filters".to_owned()
        })
}

fn parse_run_count(value: &str) -> Result<usize, String> {
    value
        .parse::<usize>()
        .ok()
        .filter(|count| (1..=larch_core::MAX_CI_TIMING_RUNS).contains(count))
        .ok_or_else(|| {
            format!(
                "expected an integer from 1 through {}, got {value:?}",
                larch_core::MAX_CI_TIMING_RUNS
            )
        })
}
fn parse_rust_shard_count(value: &str) -> Result<u32, String> {
    value
        .parse::<u32>()
        .ok()
        .filter(|count| (1..=MAX_RUST_COVERAGE_SHARDS).contains(count))
        .ok_or_else(|| {
            format!(
                "expected a Rust coverage shard count from 1 through {MAX_RUST_COVERAGE_SHARDS}, got {value:?}"
            )
        })
}
fn parse_positive_f64(value: &str) -> Result<f64, String> {
    value
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite() && *value > 0.0)
        .ok_or_else(|| format!("expected a positive finite number, got {value:?}"))
}
fn parse_experiment_note(value: &str) -> Result<String, String> {
    let value = value.trim();
    (!value.is_empty())
        .then(|| value.to_owned())
        .ok_or_else(|| {
            "experimental wall-clock override must name the documented experiment".to_owned()
        })
}
fn parse_branch_prefix(value: &str) -> Result<String, String> {
    let valid = !value.is_empty()
        && value.len() <= 100
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
    valid
        .then(|| value.to_owned())
        .ok_or_else(|| "branch prefix must use lowercase letters, digits, and hyphens".to_owned())
}
fn parse_selector(value: &str) -> Result<String, String> {
    let valid = !value.is_empty()
        && value.len() <= 255
        && !value.chars().any(char::is_whitespace)
        && !value.starts_with('-');
    valid.then(|| value.to_owned()).ok_or_else(|| {
        "workflow and branch selectors must be nonempty and contain no whitespace".to_owned()
    })
}
fn parse_compile_affinity(value: &str) -> Result<CompileAffinityArgument, String> {
    let invalid = || "compile affinity must use TARGET=GROUP:SECONDS".to_owned();
    if value.contains(['\n', '\r']) {
        return Err(invalid());
    }
    let mut options = larch_core::ParseOptions::legacy();
    options.malformed_lines = larch_core::MalformedLinePolicy::Reject;
    let document = larch_core::KvDocument::parse(value, options).map_err(|_| invalid())?;
    let [row] = document.rows() else {
        return Err(invalid());
    };
    let (target, remainder) = (row.key(), row.value());
    let (group, seconds) = remainder
        .rsplit_once(':')
        .ok_or_else(|| "compile affinity must use TARGET=GROUP:SECONDS".to_owned())?;
    if target.is_empty()
        || group.is_empty()
        || target.chars().chain(group.chars()).any(char::is_whitespace)
    {
        return Err(
            "compile affinity target and group must be nonempty without whitespace".to_owned(),
        );
    }
    let setup_seconds = seconds
        .parse::<f64>()
        .ok()
        .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
        .ok_or_else(|| {
            "compile affinity setup seconds must be non-negative and finite".to_owned()
        })?;
    Ok(CompileAffinityArgument {
        target: target.to_owned(),
        group: group.to_owned(),
        setup_seconds,
    })
}
#[cfg(test)]
#[path = "../tests/support/rebalance_tests_workflow_unit.rs"]
mod tests;
