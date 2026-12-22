use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub struct CompletionRun {
    owner: u64,
    cancel: CancellationToken,
}

impl CompletionRun {
    pub fn cancellation_token(&self) -> CancellationToken {
        self.cancel.clone()
    }
}

/// In-flight requests keyed by caller-owned ID and tool support learned per model.
#[derive(Default)]
pub struct CompletionRuns {
    inner: Mutex<HashMap<String, CompletionRun>>,
    next_owner: AtomicU64,
    tools_unsupported_models: Mutex<HashSet<String>>,
}

impl CompletionRuns {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn begin(&self, request_id: String) -> Result<CompletionRun, String> {
        let mut runs = self.inner.lock().await;
        if runs.contains_key(&request_id) {
            return Err(format!(
                "completion request `{request_id}` is already in flight"
            ));
        }
        let run = CompletionRun {
            owner: self.next_owner.fetch_add(1, Ordering::Relaxed),
            cancel: CancellationToken::new(),
        };
        runs.insert(request_id, run.clone());
        Ok(run)
    }

    pub async fn finish(&self, request_id: &str, run: &CompletionRun) -> bool {
        let mut runs = self.inner.lock().await;
        if runs
            .get(request_id)
            .is_some_and(|live| live.owner == run.owner)
        {
            runs.remove(request_id);
            true
        } else {
            false
        }
    }

    pub async fn cancel(&self, request_id: &str) -> bool {
        let runs = self.inner.lock().await;
        if let Some(run) = runs.get(request_id) {
            run.cancel.cancel();
            true
        } else {
            false
        }
    }

    pub async fn model_supports_tools(&self, model: &str) -> bool {
        !self.tools_unsupported_models.lock().await.contains(model)
    }

    pub async fn mark_model_tools_unsupported(&self, model: &str) {
        self.tools_unsupported_models
            .lock()
            .await
            .insert(model.to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn completion_runs_hold_cancelled_ids_until_owned_cleanup() {
        let runs = CompletionRuns::new();
        let first = runs.begin("req-1".into()).await.expect("first request");
        let second = runs.begin("req-2".into()).await.expect("second request");

        assert!(runs.cancel("req-1").await);
        assert!(first.cancellation_token().is_cancelled());
        assert!(!second.cancellation_token().is_cancelled());
        assert!(
            runs.begin("req-1".into()).await.is_err(),
            "cancelled id stays reserved until its task finishes"
        );
        assert!(!runs.cancel("missing").await);

        assert!(runs.finish("req-1", &first).await);
        let replacement = runs
            .begin("req-1".into())
            .await
            .expect("request id is reusable after owned cleanup");
        assert!(
            !runs.finish("req-1", &first).await,
            "stale cleanup cannot detach the replacement"
        );
        assert!(runs.cancel("req-1").await);
        assert!(replacement.cancellation_token().is_cancelled());
        assert!(!second.cancellation_token().is_cancelled());

        assert!(runs.finish("req-1", &replacement).await);
        assert!(runs.finish("req-2", &second).await);
    }

    #[tokio::test]
    async fn completion_runs_reject_duplicate_inflight_ids_but_not_finished_ids() {
        let runs = CompletionRuns::new();
        let run = runs.begin("req".into()).await.expect("begin");
        assert!(runs.begin("req".into()).await.is_err());
        assert!(runs.finish("req", &run).await);
        assert!(runs.begin("req".into()).await.is_ok());
    }

    #[tokio::test]
    async fn completion_runs_assume_tool_support_for_untried_models() {
        let c = CompletionRuns::new();
        assert!(c.model_supports_tools("translategemma").await);
        assert!(c.model_supports_tools("anything-else").await);
    }

    #[tokio::test]
    async fn marking_a_model_unsupported_persists_across_calls() {
        let c = CompletionRuns::new();
        c.mark_model_tools_unsupported("translategemma").await;
        assert!(!c.model_supports_tools("translategemma").await);
        // Other models unaffected.
        assert!(c.model_supports_tools("qwen3").await);
        // Idempotent re-mark.
        c.mark_model_tools_unsupported("translategemma").await;
        assert!(!c.model_supports_tools("translategemma").await);
    }

    #[tokio::test]
    async fn stale_completion_finish_preserves_current_generation() {
        let runs = CompletionRuns::new();
        let old = runs.begin("same-request".into()).await.expect("old");
        assert!(runs.finish("same-request", &old).await);
        let current = runs.begin("same-request".into()).await.expect("current");
        assert!(!runs.finish("same-request", &old).await);
        assert!(runs.begin("same-request".into()).await.is_err());
        assert!(runs.finish("same-request", &current).await);
        assert!(runs.begin("same-request".into()).await.is_ok());
    }
}
