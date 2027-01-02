//! What the Rust SDK lacks around a provider, which an application can opt into.

use std::sync::Arc;

use async_trait::async_trait;
use open_feature::provider::NoOpProvider;
use open_feature::{
    EvaluationContext, EvaluationDetails, EvaluationError, EvaluationErrorCode, EvaluationReason,
    EvaluationResult, FlagMetadata, FlagMetadataValue, Hook, HookContext, HookHints, OpenFeature,
    Value,
};

/// An evaluation with the default value of the application.
#[derive(Debug, Clone)]
pub struct Detailed<T> {
    pub details: EvaluationDetails<T>,
    /// Why the default value is there, when something went wrong.
    pub error: Option<EvaluationError>,
}

/// Turns the result of `client.get_*_details` into details as the specification describes them.
///
/// The SDK takes no default value: an evaluation without a value is an `Err`, also for a flag
/// that is switched off. This gives the default of the application with the reason `DISABLED`
/// or `DEFAULT` and no error, and with the reason `ERROR` for an error.
pub fn detailed<T>(
    flag_key: &str,
    default: T,
    result: EvaluationResult<EvaluationDetails<T>>,
) -> Detailed<T> {
    let error = match result {
        Ok(details) => return Detailed { details, error: None },
        Err(error) => error,
    };
    let reason = match &error.code {
        EvaluationErrorCode::General(code) if code == "DISABLED" => EvaluationReason::Disabled,
        EvaluationErrorCode::General(code) if code == "DEFAULT" => EvaluationReason::Default,
        _ => EvaluationReason::Error,
    };
    let failed = reason == EvaluationReason::Error;
    Detailed {
        details: EvaluationDetails {
            flag_key: flag_key.to_owned(),
            value: default,
            reason: Some(reason),
            variant: None,
            flag_metadata: FlagMetadata::default(),
        },
        error: failed.then_some(error),
    }
}

/// The shutdown of specification 1.6.2: shuts the providers down and resets the API, so that its
/// hooks and context are gone. Clients that were created before keep working and answer with
/// errors. Call [`crate::BiatecFeatureProvider::shutdown`] for the provider itself: the SDK has
/// no shutdown of providers, and `OpenFeature::shutdown` alone leaves its clients panicking.
pub async fn shutdown(api: &mut OpenFeature) {
    api.shutdown().await;
    // The clients of before share the registry, which must not stay empty.
    api.set_provider(NoOpProvider::default()).await;
    *api = OpenFeature::default();
}

/// An event of OpenTelemetry for one evaluation.
#[derive(Debug, Clone, PartialEq)]
pub struct TelemetryEvent {
    /// `feature_flag.evaluation`
    pub name: &'static str,
    pub attributes: Vec<(&'static str, Value)>,
}

type Emit = Arc<dyn Fn(TelemetryEvent) + Send + Sync>;

/// The telemetry hook of Appendix D: one event `feature_flag.evaluation` for each evaluation,
/// with the attributes of the OpenTelemetry conventions. It has no dependency on OpenTelemetry.
pub struct TelemetryHook {
    emit: Emit,
    exclude_value: bool,
    exclude_context_id: bool,
}

impl TelemetryHook {
    /// `emit` takes each evaluation, for example as an event of the current span.
    pub fn new(emit: impl Fn(TelemetryEvent) + Send + Sync + 'static) -> Self {
        Self { emit: Arc::new(emit), exclude_value: false, exclude_context_id: false }
    }

    /// Leaves the value of the flag out, where it may be large or confidential.
    #[must_use]
    pub fn without_value(mut self) -> Self {
        self.exclude_value = true;
        self
    }

    /// Leaves the identifier of the subject out, which is the targeting key.
    #[must_use]
    pub fn without_context_id(mut self) -> Self {
        self.exclude_context_id = true;
        self
    }

    fn event(&self, context: &HookContext<'_>) -> Vec<(&'static str, Value)> {
        let mut attributes = vec![
            ("feature_flag.key", context.flag_key.into()),
            ("feature_flag.provider.name", context.provider_metadata.name.clone().into()),
        ];
        if !self.exclude_context_id
            && let Some(key) = &context.evaluation_context.targeting_key
        {
            attributes.push(("feature_flag.context.id", key.clone().into()));
        }
        attributes
    }

    fn send(&self, attributes: Vec<(&'static str, Value)>) {
        (self.emit)(TelemetryEvent { name: "feature_flag.evaluation", attributes });
    }
}

#[async_trait]
impl Hook for TelemetryHook {
    async fn before<'a>(
        &self,
        _: &HookContext<'a>,
        _: Option<&'a HookHints>,
    ) -> Result<Option<EvaluationContext>, EvaluationError> {
        Ok(None)
    }

    async fn after<'a>(
        &self,
        context: &HookContext<'a>,
        details: &EvaluationDetails<Value>,
        _: Option<&'a HookHints>,
    ) -> Result<(), EvaluationError> {
        let mut attributes = self.event(context);
        if let Some(reason) = &details.reason {
            let reason = reason.to_string().to_lowercase();
            attributes.push(("feature_flag.result.reason", reason.into()));
        }
        if let Some(variant) = &details.variant {
            attributes.push(("feature_flag.result.variant", variant.clone().into()));
        }
        if !self.exclude_value {
            attributes.push(("feature_flag.result.value", details.value.clone()));
        }
        for (from, to) in [
            ("contextId", "feature_flag.context.id"),
            ("flagSetId", "feature_flag.set.id"),
            ("version", "feature_flag.version"),
        ] {
            if let Some(FlagMetadataValue::String(text)) = details.flag_metadata.values.get(from)
                && !(from == "contextId" && self.exclude_context_id)
            {
                attributes.retain(|(name, _)| *name != to);
                attributes.push((to, text.clone().into()));
            }
        }
        self.send(attributes);
        Ok(())
    }

    async fn error<'a>(
        &self,
        context: &HookContext<'a>,
        error: &EvaluationError,
        _: Option<&'a HookHints>,
    ) {
        let mut attributes = self.event(context);
        let code = error.code.to_string();
        if matches!(code.as_str(), "DISABLED" | "DEFAULT") {
            attributes.push(("feature_flag.result.reason", code.to_lowercase().into()));
        } else {
            attributes.push(("feature_flag.result.reason", "error".into()));
            attributes.push(("error.type", code.to_lowercase().into()));
            if let Some(message) = &error.message {
                attributes.push(("error.message", message.clone().into()));
            }
        }
        self.send(attributes);
    }

    async fn finally<'a>(
        &self,
        _: &HookContext<'a>,
        _: &EvaluationDetails<Value>,
        _: Option<&'a HookHints>,
    ) {
    }
}
