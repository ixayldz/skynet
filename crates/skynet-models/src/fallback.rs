//! `[models] fallback_planner` (`docs/10-CONFIG.md`): when the planner cannot start a turn
//! because its key is rejected, it is overloaded or rate limited, the turn goes to the
//! fallback model instead. Errors after a stream started are not retried (actions may
//! already have run).

use std::sync::Arc;

use async_trait::async_trait;
use skynet_core::model::{
    Capabilities, ChatRequest, EventStream, ModelAdapter, ModelError, ModelId,
};
use tokio_util::sync::CancellationToken;

/// A planner with a fallback model.
pub struct FallbackAdapter {
    primary: Arc<dyn ModelAdapter>,
    fallback: Arc<dyn ModelAdapter>,
}

impl FallbackAdapter {
    /// Uses `fallback` when `primary` fails to start a turn with a provider-side error.
    #[must_use]
    pub fn new(primary: Arc<dyn ModelAdapter>, fallback: Arc<dyn ModelAdapter>) -> Self {
        Self { primary, fallback }
    }
}

/// Errors that mean "this provider cannot serve now", not "this request is wrong".
fn should_fall_back(error: &ModelError) -> bool {
    matches!(
        error,
        ModelError::Auth | ModelError::Overloaded | ModelError::RateLimited { .. }
    )
}

#[async_trait]
impl ModelAdapter for FallbackAdapter {
    fn id(&self) -> &ModelId {
        self.primary.id()
    }

    fn caps(&self) -> &Capabilities {
        self.primary.caps()
    }

    async fn stream(
        &self,
        req: ChatRequest,
        cancel: CancellationToken,
    ) -> Result<EventStream, ModelError> {
        match self.primary.stream(req.clone(), cancel.clone()).await {
            Err(error) if should_fall_back(&error) && !cancel.is_cancelled() => {
                tracing::warn!(
                    primary = %self.primary.id().0,
                    fallback = %self.fallback.id().0,
                    %error,
                    "planner unavailable; using the fallback planner"
                );
                eprintln!(
                    "note: {} is unavailable ({error}); using the fallback planner {}",
                    self.primary.id().0,
                    self.fallback.id().0
                );
                self.fallback.stream(req, cancel).await
            }
            other => other,
        }
    }

    async fn warm(&self) -> Result<(), ModelError> {
        self.primary.warm().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FakeAdapter;
    use futures::StreamExt;
    use skynet_core::model::StreamEvent;

    struct Failing(ModelId, Capabilities, fn() -> ModelError);

    #[async_trait]
    impl ModelAdapter for Failing {
        fn id(&self) -> &ModelId {
            &self.0
        }
        fn caps(&self) -> &Capabilities {
            &self.1
        }
        async fn stream(
            &self,
            _: ChatRequest,
            _: CancellationToken,
        ) -> Result<EventStream, ModelError> {
            Err((self.2)())
        }
    }

    fn failing(error: fn() -> ModelError) -> Arc<dyn ModelAdapter> {
        Arc::new(Failing(
            ModelId("anthropic:x".to_owned()),
            Capabilities::default(),
            error,
        ))
    }

    fn backup() -> Arc<dyn ModelAdapter> {
        Arc::new(FakeAdapter::from_script(
            "deepseek:backup",
            "done \"ok\"",
            Capabilities::default(),
            1,
        ))
    }

    async fn first_line(adapter: &FallbackAdapter) -> Result<Option<String>, ModelError> {
        let mut stream = adapter
            .stream(ChatRequest::simple("s", "u"), CancellationToken::new())
            .await?;
        while let Some(event) = stream.next().await {
            if let StreamEvent::ActLine(line) = event {
                return Ok(Some(line));
            }
        }
        Ok(None)
    }

    #[tokio::test]
    async fn provider_errors_go_to_the_fallback_request_errors_do_not() {
        for error in [
            (|| ModelError::Auth) as fn() -> ModelError,
            || ModelError::Overloaded,
            || ModelError::RateLimited { retry_after: None },
        ] {
            let adapter = FallbackAdapter::new(failing(error), backup());
            assert_eq!(
                first_line(&adapter).await,
                Ok(Some("done \"ok\"".to_owned()))
            );
        }
        let adapter = FallbackAdapter::new(failing(|| ModelError::ContextTooLong), backup());
        assert_eq!(first_line(&adapter).await, Err(ModelError::ContextTooLong));
        assert_eq!(adapter.id().0, "anthropic:x");
    }
}
