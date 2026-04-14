use anyhow::{anyhow, ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Instant;

pub const BACKEND_DETERMINISTIC_FAKE_PROVIDER: &str = "deterministic_fake_provider";
pub const BACKEND_DETERMINISTIC_PLAN_JSON_PROVIDER: &str = "deterministic_plan_json_provider";
pub const BACKEND_DETERMINISTIC_RETRY_FALLBACK_PROVIDER: &str =
    "deterministic_retry_fallback_provider";
pub const BACKEND_DETERMINISTIC_TOOL_REASONING_JSON_PROVIDER: &str =
    "deterministic_tool_reasoning_json_provider";
const BACKEND_DETERMINISTIC_TRANSIENT_PRIMARY_PROVIDER: &str =
    "deterministic_transient_primary_provider";

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct EvalManifest {
    pub version: u32,
    pub baseline_commit: String,
    pub cases: Vec<EvalCase>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct EvalCase {
    pub id: String,
    pub status: EvalCaseStatus,
    #[serde(default)]
    pub backend: Option<String>,
    pub surface: String,
    pub size: String,
    pub prompt: String,
    pub verifier: OutputVerifier,
    pub latency_budget_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvalCaseStatus {
    Implemented,
    Planned,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OutputVerifier {
    ContainsAll { values: Vec<String> },
    JsonFields { fields: Vec<String> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvalCaseResult {
    pub case_id: String,
    pub output: String,
    pub verified: bool,
    pub latency_ms: u128,
    pub backend_used: String,
    pub attempts: usize,
    pub fallback_used: bool,
}

impl EvalCaseResult {
    pub fn within_latency_budget(&self, case: &EvalCase) -> bool {
        self.latency_ms <= u128::from(case.latency_budget_ms)
    }
}

pub trait PromptProvider {
    fn complete(&self, prompt: &str) -> String;
}

pub trait FalliblePromptProvider {
    fn complete(&self, prompt: &str) -> Result<String>;
}

impl<T: PromptProvider> FalliblePromptProvider for T {
    fn complete(&self, prompt: &str) -> Result<String> {
        Ok(PromptProvider::complete(self, prompt))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetryPolicy {
    pub max_attempts: usize,
}

impl RetryPolicy {
    pub fn new(max_attempts: usize) -> Result<Self> {
        ensure!(
            max_attempts > 0,
            "retry policy requires at least one attempt"
        );
        Ok(Self { max_attempts })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptExecutionResult {
    pub output: String,
    pub backend_used: String,
    pub attempts: usize,
    pub fallback_used: bool,
}

pub fn execute_with_retry_and_fallback(
    prompt: &str,
    primary_backend: &str,
    primary_provider: &dyn FalliblePromptProvider,
    fallback_backend: &str,
    fallback_provider: &dyn FalliblePromptProvider,
    retry_policy: &RetryPolicy,
) -> Result<PromptExecutionResult> {
    let mut last_primary_error: Option<anyhow::Error> = None;
    for attempt in 1..=retry_policy.max_attempts {
        match primary_provider.complete(prompt) {
            Ok(output) => {
                return Ok(PromptExecutionResult {
                    output,
                    backend_used: primary_backend.to_string(),
                    attempts: attempt,
                    fallback_used: false,
                });
            }
            Err(error) => last_primary_error = Some(error),
        }
    }

    match fallback_provider.complete(prompt) {
        Ok(output) => Ok(PromptExecutionResult {
            output,
            backend_used: fallback_backend.to_string(),
            attempts: retry_policy.max_attempts + 1,
            fallback_used: true,
        }),
        Err(fallback_error) => {
            let primary_error_message = last_primary_error
                .expect("retry policy guarantees at least one primary attempt")
                .to_string();
            Err(anyhow!(
                "primary backend `{primary_backend}` failed after {} attempts; last primary error: {primary_error_message}; fallback backend `{fallback_backend}` failed: {fallback_error}",
                retry_policy.max_attempts
            ))
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct DeterministicFakeProvider;

impl PromptProvider for DeterministicFakeProvider {
    fn complete(&self, prompt: &str) -> String {
        format!("MVP response: I heard `{prompt}`. Model integration is pending.")
    }
}

#[derive(Clone, Debug, Default)]
pub struct DeterministicPlanJsonProvider;

impl PromptProvider for DeterministicPlanJsonProvider {
    fn complete(&self, prompt: &str) -> String {
        json!({
            "plan": [
                "parse request",
                "select deterministic runtime path",
                "return stable output envelope"
            ],
            "tools": ["none"],
            "final_answer": format!("Deterministic plan output for: {prompt}"),
        })
        .to_string()
    }
}

#[derive(Clone, Debug, Default)]
pub struct DeterministicToolReasoningJsonProvider;

impl PromptProvider for DeterministicToolReasoningJsonProvider {
    fn complete(&self, prompt: &str) -> String {
        json!({
            "diagnosis": format!(
                "deterministic analysis complete for prompt: {prompt}"
            ),
            "target_files": ["./.agents/agents.md", "./.agents/skills/tooling.md"],
            "patch_summary": "apply stable deterministic config and tooling updates"
        })
        .to_string()
    }
}

#[derive(Clone, Debug, Default)]
struct DeterministicAlwaysFailProvider;

impl FalliblePromptProvider for DeterministicAlwaysFailProvider {
    fn complete(&self, _prompt: &str) -> Result<String> {
        Err(anyhow!("deterministic primary provider failed"))
    }
}

pub struct AgentLoopRuntime<P> {
    provider: P,
}

impl<P: PromptProvider> AgentLoopRuntime<P> {
    pub fn new(provider: P) -> Self {
        Self { provider }
    }

    pub fn execute_prompt(&self, prompt: &str) -> String {
        self.provider.complete(prompt)
    }

    fn execute_case_prompt(&self, case: &EvalCase) -> Result<PromptExecutionResult> {
        match case.backend.as_deref() {
            Some(BACKEND_DETERMINISTIC_FAKE_PROVIDER) => Ok(PromptExecutionResult {
                output: self.execute_prompt(&case.prompt),
                backend_used: BACKEND_DETERMINISTIC_FAKE_PROVIDER.to_string(),
                attempts: 1,
                fallback_used: false,
            }),
            Some(BACKEND_DETERMINISTIC_PLAN_JSON_PROVIDER) => Ok(PromptExecutionResult {
                output: PromptProvider::complete(&DeterministicPlanJsonProvider, &case.prompt),
                backend_used: BACKEND_DETERMINISTIC_PLAN_JSON_PROVIDER.to_string(),
                attempts: 1,
                fallback_used: false,
            }),
            Some(BACKEND_DETERMINISTIC_RETRY_FALLBACK_PROVIDER) => {
                let policy = RetryPolicy { max_attempts: 2 };
                execute_with_retry_and_fallback(
                    &case.prompt,
                    BACKEND_DETERMINISTIC_TRANSIENT_PRIMARY_PROVIDER,
                    &DeterministicAlwaysFailProvider,
                    BACKEND_DETERMINISTIC_TOOL_REASONING_JSON_PROVIDER,
                    &DeterministicToolReasoningJsonProvider,
                    &policy,
                )
            }
            Some(backend) => Err(anyhow!(
                "eval case `{}` backend `{backend}` is not supported",
                case.id
            )),
            None => Err(anyhow!(
                "implemented eval case `{}` is missing backend",
                case.id
            )),
        }
    }

    pub fn run_case(&self, case: &EvalCase) -> Result<EvalCaseResult> {
        let started_at = Instant::now();
        let execution = self.execute_case_prompt(case)?;

        Ok(EvalCaseResult {
            case_id: case.id.clone(),
            verified: verify_output(&case.verifier, &execution.output),
            output: execution.output,
            latency_ms: started_at.elapsed().as_millis(),
            backend_used: execution.backend_used,
            attempts: execution.attempts,
            fallback_used: execution.fallback_used,
        })
    }

    pub fn run_implemented_case_by_id(
        &self,
        manifest: &EvalManifest,
        case_id: &str,
    ) -> Result<EvalCaseResult> {
        let case = find_case_by_id(manifest, case_id)
            .ok_or_else(|| anyhow!("eval case `{case_id}` was not found in manifest"))?;

        ensure!(
            case.status == EvalCaseStatus::Implemented,
            "eval case `{case_id}` is not implemented"
        );

        self.run_case(case)
    }
}

pub fn default_eval_manifest_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/evals/agent-loop/manifest.json")
}

pub fn load_eval_manifest(path: &Path) -> Result<EvalManifest> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read eval manifest from {}", path.display()))?;

    serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse eval manifest json from {}", path.display()))
}

pub fn verify_output(verifier: &OutputVerifier, output: &str) -> bool {
    match verifier {
        OutputVerifier::ContainsAll { values } => values.iter().all(|value| output.contains(value)),
        OutputVerifier::JsonFields { fields } => match serde_json::from_str::<Value>(output) {
            Ok(Value::Object(json)) => fields.iter().all(|field| json.contains_key(field)),
            Ok(_) | Err(_) => false,
        },
    }
}

pub fn find_case_by_id<'a>(manifest: &'a EvalManifest, case_id: &str) -> Option<&'a EvalCase> {
    manifest.cases.iter().find(|case| case.id == case_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load_manifest() -> EvalManifest {
        let path = default_eval_manifest_path();
        load_eval_manifest(path.as_path()).expect("manifest fixture should load")
    }

    #[test]
    fn default_manifest_path_points_to_fixture_file() {
        let path = default_eval_manifest_path();
        assert!(path.exists());
        assert!(path.is_file());
    }

    #[test]
    fn loads_eval_manifest_fixture() {
        let manifest = load_manifest();
        assert_eq!(manifest.version, 1);
        assert_eq!(
            manifest.baseline_commit,
            "a9a13f119653a832262f8f148a20ff8cc0d4034f"
        );
        let mvp_case = find_case_by_id(&manifest, "mvp_text_roundtrip")
            .expect("mvp_text_roundtrip case should exist");
        assert_eq!(
            mvp_case.backend.as_deref(),
            Some("deterministic_fake_provider")
        );

        let medium_case = find_case_by_id(&manifest, "medium_tool_reasoning")
            .expect("medium_tool_reasoning case should exist");
        assert_eq!(
            medium_case.backend.as_deref(),
            Some(BACKEND_DETERMINISTIC_RETRY_FALLBACK_PROVIDER)
        );
        assert_eq!(medium_case.status, EvalCaseStatus::Implemented);

        let medium_plan_case = find_case_by_id(&manifest, "medium_agent_plan_execution")
            .expect("medium_agent_plan_execution case should exist");
        assert_eq!(
            medium_plan_case.backend.as_deref(),
            Some("deterministic_plan_json_provider")
        );
        assert_eq!(medium_plan_case.status, EvalCaseStatus::Implemented);
    }

    #[test]
    fn loading_manifest_errors_for_missing_file() {
        let missing = std::env::temp_dir().join("dotagents-runtime-no-manifest.json");
        let error = load_eval_manifest(missing.as_path()).expect_err("missing file should fail");
        assert!(error
            .to_string()
            .contains("failed to read eval manifest from"));
    }

    #[test]
    fn loading_manifest_errors_for_invalid_json() {
        let invalid = std::env::temp_dir().join(format!(
            "dotagents-runtime-invalid-{}.json",
            std::process::id()
        ));
        std::fs::write(&invalid, "{ invalid").expect("invalid fixture should be written");

        let error = load_eval_manifest(invalid.as_path()).expect_err("invalid json should fail");
        assert!(error
            .to_string()
            .contains("failed to parse eval manifest json from"));

        std::fs::remove_file(invalid).expect("temp fixture should be removed");
    }

    #[test]
    fn executes_mvp_case_with_deterministic_fake_provider() {
        let manifest = load_manifest();
        let runtime = AgentLoopRuntime::new(DeterministicFakeProvider);
        let result = runtime
            .run_implemented_case_by_id(&manifest, "mvp_text_roundtrip")
            .expect("implemented case should execute");
        let case = find_case_by_id(&manifest, "mvp_text_roundtrip").expect("case should exist");

        assert_eq!(result.case_id, "mvp_text_roundtrip");
        assert!(result.verified);
        assert!(result.output.contains("MVP response"));
        assert!(result.output.contains(&case.prompt));
        assert_eq!(result.backend_used, BACKEND_DETERMINISTIC_FAKE_PROVIDER);
        assert_eq!(result.attempts, 1);
        assert!(!result.fallback_used);
        assert!(result.within_latency_budget(case));
    }

    #[test]
    fn missing_case_id_returns_error() {
        let manifest = load_manifest();
        let runtime = AgentLoopRuntime::new(DeterministicFakeProvider);
        let error = runtime
            .run_implemented_case_by_id(&manifest, "does-not-exist")
            .expect_err("missing case id should fail");

        assert!(error.to_string().contains("was not found"));
    }

    #[test]
    fn planned_case_is_rejected() {
        let manifest = load_manifest();
        let runtime = AgentLoopRuntime::new(DeterministicFakeProvider);
        let error = runtime
            .run_implemented_case_by_id(&manifest, "medium_agents_layering")
            .expect_err("planned case should not execute");

        assert!(error.to_string().contains("is not implemented"));
    }

    #[test]
    fn executes_medium_plan_case_with_verified_output() {
        let manifest = load_manifest();
        let runtime = AgentLoopRuntime::new(DeterministicFakeProvider);
        let result = runtime
            .run_implemented_case_by_id(&manifest, "medium_agent_plan_execution")
            .expect("implemented medium case should execute");
        let case =
            find_case_by_id(&manifest, "medium_agent_plan_execution").expect("case should exist");

        assert_eq!(result.case_id, "medium_agent_plan_execution");
        assert!(result.verified);
        assert_eq!(
            result.backend_used,
            BACKEND_DETERMINISTIC_PLAN_JSON_PROVIDER
        );
        assert_eq!(result.attempts, 1);
        assert!(!result.fallback_used);
        assert!(result.within_latency_budget(case));
    }

    #[test]
    fn implemented_case_requires_backend() {
        let mut manifest = load_manifest();
        let case = manifest
            .cases
            .iter_mut()
            .find(|case| case.id == "mvp_text_roundtrip")
            .expect("mvp case should exist");
        case.backend = None;

        let runtime = AgentLoopRuntime::new(DeterministicFakeProvider);
        let error = runtime
            .run_implemented_case_by_id(&manifest, "mvp_text_roundtrip")
            .expect_err("implemented case without backend should fail");

        assert!(error.to_string().contains("is missing backend"));
    }

    #[test]
    fn unknown_backend_is_rejected() {
        let mut manifest = load_manifest();
        let case = manifest
            .cases
            .iter_mut()
            .find(|case| case.id == "mvp_text_roundtrip")
            .expect("mvp case should exist");
        case.backend = Some("unknown_backend".to_string());

        let runtime = AgentLoopRuntime::new(DeterministicFakeProvider);
        let error = runtime
            .run_implemented_case_by_id(&manifest, "mvp_text_roundtrip")
            .expect_err("unknown backend should fail");

        assert!(error.to_string().contains("is not supported"));
    }

    #[test]
    fn find_case_by_id_returns_none_for_unknown_case() {
        let manifest = load_manifest();
        assert!(find_case_by_id(&manifest, "missing").is_none());
    }

    #[test]
    fn verifier_checks_contains_all_values() {
        let verifier = OutputVerifier::ContainsAll {
            values: vec!["alpha".to_string(), "beta".to_string()],
        };

        assert!(verify_output(&verifier, "alpha and beta"));
        assert!(!verify_output(&verifier, "alpha only"));
    }

    #[test]
    fn verifier_checks_json_fields() {
        let verifier = OutputVerifier::JsonFields {
            fields: vec!["plan".to_string(), "tools".to_string()],
        };

        assert!(verify_output(
            &verifier,
            "{\"plan\":\"x\",\"tools\":[\"filesystem\"],\"final_answer\":\"ok\"}"
        ));
        assert!(!verify_output(&verifier, "{\"plan\":\"x\"}"));
        assert!(!verify_output(&verifier, "\"scalar\""));
        assert!(!verify_output(&verifier, "not-json"));
    }

    #[derive(Clone, Debug)]
    struct AlwaysFailingProvider;

    impl FalliblePromptProvider for AlwaysFailingProvider {
        fn complete(&self, _prompt: &str) -> Result<String> {
            Err(anyhow!("deterministic primary failure"))
        }
    }

    #[derive(Clone, Debug)]
    struct DeterministicFallbackProvider;

    impl FalliblePromptProvider for DeterministicFallbackProvider {
        fn complete(&self, prompt: &str) -> Result<String> {
            Ok(format!("fallback output for `{prompt}`"))
        }
    }

    #[test]
    fn retry_policy_rejects_zero_attempts() {
        let error = RetryPolicy::new(0).expect_err("zero-attempt policy should fail");
        assert!(error
            .to_string()
            .contains("retry policy requires at least one attempt"));
    }

    #[test]
    fn retry_fallback_executor_uses_fallback_after_primary_retries() {
        let policy = RetryPolicy::new(2).expect("policy should build");
        let result = execute_with_retry_and_fallback(
            "summarize config drift",
            "primary_backend",
            &AlwaysFailingProvider,
            "fallback_backend",
            &DeterministicFallbackProvider,
            &policy,
        )
        .expect("fallback should succeed");

        assert_eq!(result.backend_used, "fallback_backend");
        assert!(result.fallback_used);
        assert_eq!(result.attempts, 3);
        assert_eq!(
            result.output,
            "fallback output for `summarize config drift`".to_string()
        );
    }

    #[test]
    fn retry_fallback_executor_uses_primary_when_first_attempt_succeeds() {
        let policy = RetryPolicy::new(3).expect("policy should build");
        let result = execute_with_retry_and_fallback(
            "summarize config drift",
            "primary_backend",
            &DeterministicFallbackProvider,
            "fallback_backend",
            &AlwaysFailingProvider,
            &policy,
        )
        .expect("primary should succeed immediately");

        assert_eq!(result.backend_used, "primary_backend");
        assert!(!result.fallback_used);
        assert_eq!(result.attempts, 1);
        assert_eq!(
            result.output,
            "fallback output for `summarize config drift`".to_string()
        );
    }

    #[test]
    fn retry_fallback_executor_returns_error_when_both_providers_fail() {
        let policy = RetryPolicy::new(2).expect("policy should build");
        let error = execute_with_retry_and_fallback(
            "summarize config drift",
            "primary_backend",
            &AlwaysFailingProvider,
            "fallback_backend",
            &AlwaysFailingProvider,
            &policy,
        )
        .expect_err("both failing providers should return error");

        let message = error.to_string();
        assert!(message.contains("primary backend `primary_backend` failed after 2 attempts"));
        assert!(message.contains("fallback backend `fallback_backend` failed"));
    }

    #[test]
    fn executes_medium_tool_reasoning_case_with_retry_fallback_backend() {
        let manifest = load_manifest();
        let runtime = AgentLoopRuntime::new(DeterministicFakeProvider);
        let result = runtime
            .run_implemented_case_by_id(&manifest, "medium_tool_reasoning")
            .expect("implemented medium_tool_reasoning should execute");
        let case = find_case_by_id(&manifest, "medium_tool_reasoning").expect("case should exist");

        assert_eq!(
            case.backend.as_deref(),
            Some(BACKEND_DETERMINISTIC_RETRY_FALLBACK_PROVIDER)
        );
        assert_eq!(result.case_id, "medium_tool_reasoning");
        assert!(result.verified);
        assert!(result.fallback_used);
        assert_eq!(
            result.backend_used,
            BACKEND_DETERMINISTIC_TOOL_REASONING_JSON_PROVIDER
        );
        assert_eq!(result.attempts, 3);
        assert!(result.within_latency_budget(case));
    }
}
