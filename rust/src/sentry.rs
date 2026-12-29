use std::str::FromStr;
use std::time::Duration;

use sentry_sdk::protocol::{Context, Event};
use sentry_sdk::types::Dsn;
use serde_json::Value;
use thiserror::Error;
use tracing::{Event as TracingEvent, Level, Subscriber};
use tracing_subscriber::layer::{Context as LayerContext, Layer};
use tracing_subscriber::registry::LookupSpan;

use ::sentry as sentry_sdk;

const REDACTED: &str = "[REDACTED]";
const TRACING_FIELDS_CONTEXT: &str = "Rust Tracing Fields";
// Reserve this extra key for tracing fields moved out of Sentry's tagged contexts.
const TRACING_CONTEXT_TYPES_EXTRA_KEY: &str = "Rust Tracing Context Types";

/// Errors returned when Sentry configuration is invalid.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum InitError {
    #[error("SENTRY_DSN is invalid")]
    InvalidDsn,
    #[error("SENTRY_ENVIRONMENT is required when SENTRY_DSN is configured")]
    MissingEnvironment,
}

/// A handle that keeps the Sentry client alive until it is dropped.
#[must_use = "keep the returned guard alive for the process lifetime"]
pub struct SentryGuard {
    _guard: Option<sentry_sdk::ClientInitGuard>,
}

/// Initializes Sentry from `SENTRY_DSN`, `SENTRY_ENVIRONMENT`, and `SENTRY_RELEASE`.
///
/// An unset or blank DSN disables Sentry and returns an inert guard. Keep the
/// returned guard alive for the process lifetime; dropping it flushes queued
/// events with a five-second deadline.
#[must_use = "keep the returned guard alive for the process lifetime"]
pub fn init_from_env() -> Result<SentryGuard, InitError> {
    let dsn = match std::env::var("SENTRY_DSN") {
        Ok(dsn) => Some(dsn),
        Err(std::env::VarError::NotPresent) => None,
        Err(std::env::VarError::NotUnicode(_)) => return Err(InitError::InvalidDsn),
    };
    let environment = std::env::var("SENTRY_ENVIRONMENT").ok();
    let release = std::env::var("SENTRY_RELEASE").ok();

    init(dsn.as_deref(), environment.as_deref(), release.as_deref())
        .map(|guard| SentryGuard { _guard: guard })
}

fn init(
    dsn: Option<&str>,
    environment: Option<&str>,
    release: Option<&str>,
) -> Result<Option<sentry_sdk::ClientInitGuard>, InitError> {
    options_from_config(dsn, environment, release).map(|options| options.map(init_with_options))
}

fn init_with_options(options: sentry_sdk::ClientOptions) -> sentry_sdk::ClientInitGuard {
    sentry_sdk::init(options)
}

fn options_from_config(
    dsn: Option<&str>,
    environment: Option<&str>,
    release: Option<&str>,
) -> Result<Option<sentry_sdk::ClientOptions>, InitError> {
    let Some(dsn) = dsn.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    Dsn::from_str(dsn).map_err(|_| InitError::InvalidDsn)?;
    let environment = environment
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or(InitError::MissingEnvironment)?;

    let mut options = sentry_sdk::ClientOptions::new()
        .dsn(dsn)
        .environment(environment.to_owned())
        .shutdown_timeout(Duration::from_secs(5));
    if let Some(release) = release {
        options = options.release(release.to_owned());
    }

    Ok(Some(options.before_send(before_send)))
}

/// Returns an `ERROR`-only Sentry layer for composition with a service subscriber.
///
/// The layer sends error events only. It does not export tracing spans.
pub fn layer<S>() -> impl Layer<S> + Send + Sync + 'static
where
    S: Subscriber + for<'span> LookupSpan<'span>,
{
    ErrorOnlyLayer {
        inner: sentry_sdk::integrations::tracing::ErrorLayer::new(),
    }
}

struct ErrorOnlyLayer<L> {
    inner: L,
}

impl<S, L> Layer<S> for ErrorOnlyLayer<L>
where
    S: Subscriber + for<'span> LookupSpan<'span>,
    L: Layer<S>,
{
    fn on_event(&self, event: &TracingEvent<'_>, context: LayerContext<'_, S>) {
        if *event.metadata().level() == Level::ERROR {
            self.inner.on_event(event, context);
        }
    }
}

fn before_send(event: Event<'static>) -> Option<Event<'static>> {
    let mut event = redact_event(event);
    include_error_field_in_message(&mut event);
    Some(event)
}

fn redact_event(mut event: Event<'static>) -> Event<'static> {
    preserve_context_type_fields(&mut event);
    let Ok(mut value) = serde_json::to_value(event) else {
        return redaction_failure_event();
    };
    redact_value(&mut value, None);
    serde_json::from_value(value).unwrap_or_else(|_| redaction_failure_event())
}

fn preserve_context_type_fields(event: &mut Event<'static>) {
    let mut type_fields = serde_json::Map::new();
    for (context_name, context) in &mut event.contexts {
        if let Context::Other(fields) = context
            && let Some(value) = fields.remove("type")
        {
            type_fields.insert(context_name.clone(), value);
        }
    }

    if !type_fields.is_empty() {
        event.extra.insert(
            TRACING_CONTEXT_TYPES_EXTRA_KEY.to_owned(),
            Value::Object(type_fields),
        );
    }
}

fn redaction_failure_event() -> Event<'static> {
    Event {
        message: Some("Sentry event redaction failed; the original event was omitted.".to_owned()),
        level: sentry_sdk::Level::Error,
        ..Event::default()
    }
}

fn redact_value(value: &mut Value, key: Option<&str>) {
    if key.is_some_and(is_secret_key) {
        *value = Value::String(REDACTED.to_owned());
        return;
    }

    match value {
        Value::Array(values) => {
            for value in values {
                redact_value(value, key);
            }
        }
        Value::Object(values) => {
            for (key, value) in values {
                redact_value(value, Some(key));
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

fn is_secret_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    key == "authorization"
        || has_key_suffix(&key, "token")
        || has_key_suffix(&key, "dsn")
        || ["apikey", "api_key", "api-key"]
            .into_iter()
            .any(|suffix| has_key_suffix(&key, suffix))
}

fn has_key_suffix(key: &str, suffix: &str) -> bool {
    key == suffix
        || key
            .strip_suffix(suffix)
            .is_some_and(|prefix| prefix.ends_with('_'))
}

fn include_error_field_in_message(event: &mut Event<'static>) {
    let mut errors = Vec::new();
    if let Some(Context::Other(fields)) = event.contexts.get(TRACING_FIELDS_CONTEXT)
        && let Some(error) = fields.get("error")
    {
        errors.push(
            error
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| error.to_string()),
        );
    }
    let exception_error = event.exception.last().and_then(|exception| {
        let mechanism = exception.mechanism.as_ref()?;
        if mechanism.ty == "tracing" {
            exception.value.clone()
        } else {
            None
        }
    });
    if let Some(error) = exception_error
        && !errors.contains(&error)
    {
        errors.push(error);
    }

    let message = event.message.as_deref().unwrap_or_default();
    errors.retain(|error| !error.is_empty() && !message.ends_with(error));
    if errors.is_empty() {
        return;
    }

    let error = errors.join(": ");
    event.message = Some(if message.is_empty() {
        error
    } else {
        format!("{message}: {error}")
    });
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use rstest::{fixture, rstest};
    use sentry_sdk::protocol::{Breadcrumb, Request, User};
    use serde_json::{Value, json};
    use tracing_subscriber::prelude::*;
    use tracing_subscriber::util::SubscriberInitExt;

    use super::*;

    fn normalized_events(events: Vec<Event<'static>>) -> Vec<Value> {
        events
            .into_iter()
            .map(|event| {
                let mut value = serde_json::to_value(event).unwrap_or(Value::Null);
                normalize_json(&mut value, None);
                value
            })
            .collect()
    }

    #[fixture]
    fn test_client_options() -> sentry_sdk::ClientOptions {
        options_from_config(Some("https://public@example.com/1"), Some("test"), None)
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    fn normalize_json(value: &mut Value, key: Option<&str>) {
        match key {
            Some("event_id") => *value = json!("<event-id>"),
            Some("timestamp") => *value = json!("<timestamp>"),
            Some("file") => *value = json!("<file>"),
            Some("line") => *value = json!("<line>"),
            Some("trace_id" | "span_id" | "parent_span_id") => *value = json!("<trace-id>"),
            Some("stacktrace") => *value = json!("<stacktrace>"),
            _ => match value {
                Value::Array(values) => {
                    for value in values {
                        normalize_json(value, key);
                    }
                }
                Value::Object(values) => {
                    for (key, value) in values {
                        normalize_json(value, Some(key));
                    }
                }
                Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
            },
        }
    }

    #[rstest]
    #[case::missing_dsn(None, Some("test"), None, Ok(false))]
    #[case::empty_dsn(Some(""), Some("test"), None, Ok(false))]
    #[case::blank_dsn(Some("  \t"), Some("test"), None, Ok(false))]
    #[case::empty_dsn_without_environment(Some(""), None, None, Ok(false))]
    fn init_skips_unconfigured_dsn(
        #[case] dsn: Option<&str>,
        #[case] environment: Option<&str>,
        #[case] release: Option<&str>,
        #[case] expected: Result<bool, InitError>,
    ) {
        let actual = init(dsn, environment, release).map(|guard| guard.is_some());

        assert_eq!(actual, expected);
    }

    #[rstest]
    #[case::invalid_dsn(Some("invalid"), Some("test"), InitError::InvalidDsn)]
    #[case::missing_environment(
        Some("https://public@example.com/1"),
        None,
        InitError::MissingEnvironment
    )]
    #[case::blank_environment(
        Some("https://public@example.com/1"),
        Some("  "),
        InitError::MissingEnvironment
    )]
    fn init_rejects_invalid_configuration(
        #[case] dsn: Option<&str>,
        #[case] environment: Option<&str>,
        #[case] expected: InitError,
    ) {
        let actual = init(dsn, environment, None).err();

        assert_eq!(actual, Some(expected));
    }

    #[rstest]
    fn options_read_release_environment_and_shutdown_timeout() {
        let actual = options_from_config(
            Some("https://public@example.com/1"),
            Some("staging"),
            Some("fake-release"),
        )
        .map(|options| {
            options.map(|options| {
                (
                    options.dsn,
                    options.environment,
                    options.release,
                    options.shutdown_timeout,
                )
            })
        });
        let expected = Ok(Some((
            Dsn::from_str("https://public@example.com/1").ok(),
            Some(Cow::Owned("staging".to_owned())),
            Some(Cow::Owned("fake-release".to_owned())),
            Duration::from_secs(5),
        )));

        assert_eq!(actual, expected);
    }

    #[derive(Clone, Copy)]
    enum EnabledCheck {
        Tracing,
        Log,
    }

    #[derive(Clone, Copy)]
    enum ErrorCase {
        Standard,
        Numeric,
        TypeField(&'static str),
        AfterEnabledCheck(EnabledCheck),
    }

    #[rstest]
    #[case::fixed_message(
        "database timeout",
        Some("request failed"),
        "request failed: database timeout",
        Some("database timeout"),
        ErrorCase::Standard
    )]
    #[case::message_already_ends_with_error(
        "database timeout",
        Some("request failed: database timeout"),
        "request failed: database timeout",
        Some("database timeout"),
        ErrorCase::Standard
    )]
    #[case::error_as_message(
        "connection refused",
        None,
        "connection refused",
        None,
        ErrorCase::Standard
    )]
    #[case::numeric_error(
        "503",
        Some("request failed"),
        "request failed: 503",
        Some("503"),
        ErrorCase::Numeric
    )]
    #[case::type_field(
        "database timeout",
        Some("request failed"),
        "request failed: database timeout",
        Some("database timeout"),
        ErrorCase::TypeField("webhook")
    )]
    #[case::type_field_matches_context(
        "database timeout",
        Some("request failed"),
        "request failed: database timeout",
        Some("database timeout"),
        ErrorCase::TypeField("os")
    )]
    #[case::tracing_enabled_check(
        "database timeout",
        Some("request failed"),
        "request failed: database timeout",
        Some("database timeout"),
        ErrorCase::AfterEnabledCheck(EnabledCheck::Tracing)
    )]
    #[case::log_enabled_check(
        "database timeout",
        Some("request failed"),
        "request failed: database timeout",
        Some("database timeout"),
        ErrorCase::AfterEnabledCheck(EnabledCheck::Log)
    )]
    fn error_layer_includes_error_field_and_does_not_capture_other_levels(
        #[case] error: &str,
        #[case] fixed_message: Option<&str>,
        #[case] expected_message: &str,
        #[case] expected_context_error: Option<&str>,
        #[case] error_case: ErrorCase,
        test_client_options: sentry_sdk::ClientOptions,
    ) {
        let events = sentry_sdk::test::with_captured_events_options(
            || {
                let subscriber = tracing_subscriber::registry()
                    .with(tracing_subscriber::fmt::layer())
                    .with(layer());
                let _guard = subscriber.set_default();
                tracing::info!("informational event");
                tracing::warn!("warning event");
                let span = tracing::info_span!("request", token = "do-not-send-span");
                let _entered = span.enter();
                if let ErrorCase::AfterEnabledCheck(enabled_check) = error_case {
                    match enabled_check {
                        EnabledCheck::Tracing => {
                            assert!(tracing::enabled!(target: "other", Level::INFO));
                        }
                        EnabledCheck::Log => {
                            assert!(log::log_enabled!(target: "other", log::Level::Info));
                        }
                    }
                }
                match error_case {
                    ErrorCase::Standard | ErrorCase::AfterEnabledCheck(_) => {
                        if let Some(message) = fixed_message {
                            tracing::error!(error = %error, api_key = "event-secret", "{message}");
                        } else {
                            tracing::error!(error = %error, api_key = "event-secret");
                        }
                    }
                    ErrorCase::Numeric => {
                        tracing::error!(error = 503, api_key = "event-secret", "request failed");
                    }
                    ErrorCase::TypeField(type_field) => {
                        tracing::error!(r#type = type_field, error = %error, api_key = "event-secret", "request failed");
                    }
                }
            },
            test_client_options,
        );

        let tracing_error = if matches!(error_case, ErrorCase::Numeric) {
            Some(json!(503))
        } else {
            expected_context_error.map(|error| json!(error))
        };
        let tracing_fields = match tracing_error {
            Some(error) => json!({
                "type": "unknown",
                "api_key": "[REDACTED]",
                "error": error,
            }),
            None => json!({
                "type": "unknown",
                "api_key": "[REDACTED]",
            }),
        };
        let mut expected = json!({
                "event_id": "<event-id>",
                "timestamp": "<timestamp>",
                "environment": "test",
                "message": expected_message,
                "logger": "fohte_service_kit::sentry::tests",
                "platform": "native",
                "sdk": {
                    "name": "sentry.rust",
                    "packages": [{
                        "name": "cargo:sentry",
                        "version": "0.49.6",
                    }],
                    "version": "0.49.6",
                },
                "contexts": {
                    "Rust Tracing Fields": {
                        "type": "unknown",
                        "error": error,
                        "api_key": "[REDACTED]",
                    },
                    "Rust Tracing Location": {
                        "file": "<file>",
                        "line": "<line>",
                        "module_path": "fohte_service_kit::sentry::tests",
                        "type": "unknown",
                    },
                    "trace": {
                        "span_id": "<trace-id>",
                        "trace_id": "<trace-id>",
                        "type": "trace",
                    },
                },
        });
        expected["contexts"]["Rust Tracing Fields"] = tracing_fields;
        if let ErrorCase::TypeField(type_field) = error_case {
            expected["extra"] = json!({
                "Rust Tracing Context Types": {
                    "Rust Tracing Fields": type_field,
                },
            });
        }

        assert_eq!(normalized_events(events), vec![expected]);
    }

    #[derive(Debug, thiserror::Error)]
    #[error("database timeout")]
    struct TestSourceError;

    #[derive(Debug, thiserror::Error)]
    #[error("database operation failed: {source}")]
    struct TestError {
        #[source]
        source: TestSourceError,
    }

    #[rstest]
    fn error_as_dyn_error_is_included_in_message(test_client_options: sentry_sdk::ClientOptions) {
        let events = sentry_sdk::test::with_captured_events_options(
            || {
                let subscriber = tracing_subscriber::registry().with(layer());
                tracing::subscriber::with_default(subscriber, || {
                    let span = tracing::info_span!("request");
                    let _entered = span.enter();
                    let error = TestError {
                        source: TestSourceError,
                    };
                    tracing::error!(
                        error = &error as &dyn std::error::Error,
                        api_key = "event-secret",
                        "request failed"
                    );
                });
            },
            test_client_options,
        );

        assert_eq!(
            normalized_events(events),
            vec![json!({
                "contexts": {
                    "Rust Tracing Fields": {
                        "api_key": "[REDACTED]",
                        "type": "unknown",
                    },
                    "Rust Tracing Location": {
                        "file": "<file>",
                        "line": "<line>",
                        "module_path": "fohte_service_kit::sentry::tests",
                        "type": "unknown",
                    },
                    "trace": {
                        "span_id": "<trace-id>",
                        "trace_id": "<trace-id>",
                        "type": "trace",
                    },
                },
                "environment": "test",
                "event_id": "<event-id>",
                "exception": {
                    "values": [{
                        "type": "TestSourceError",
                        "value": "database timeout",
                    }, {
                        "mechanism": {
                            "type": "tracing",
                        },
                        "type": "TestError",
                        "value": "database operation failed: database timeout",
                    }],
                },
                "logger": "fohte_service_kit::sentry::tests",
                "message": "request failed: database operation failed: database timeout",
                "platform": "native",
                "sdk": {
                    "name": "sentry.rust",
                    "packages": [{
                        "name": "cargo:sentry",
                        "version": "0.49.6",
                    }],
                    "version": "0.49.6",
                },
                "timestamp": "<timestamp>",
            })],
        );
    }

    #[rstest]
    fn panic_is_captured_as_a_sentry_event() {
        let transport = sentry_sdk::test::TestTransport::new();
        let options = options_from_config(Some("https://public@example.com/1"), Some("test"), None)
            .ok()
            .flatten()
            .map(|options| options.transport(transport.clone()));
        let guard = options.map(init_with_options);

        if guard.is_some() {
            let _ = std::panic::catch_unwind(|| {
                std::panic::panic_any("test panic");
            });
        }
        drop(guard);
        let events = transport.fetch_and_clear_events();

        assert_eq!(
            normalized_events(events),
            vec![json!({
                "contexts": {
                    "trace": {
                        "span_id": "<trace-id>",
                        "trace_id": "<trace-id>",
                        "type": "trace",
                    },
                },
                "environment": "test",
                "event_id": "<event-id>",
                "exception": {
                    "values": [{
                        "mechanism": {
                            "handled": false,
                            "type": "panic",
                        },
                        "stacktrace": "<stacktrace>",
                        "type": "panic",
                        "value": "test panic",
                    }],
                },
                "level": "fatal",
                "platform": "native",
                "sdk": {
                    "integrations": ["panic"],
                    "name": "sentry.rust",
                    "packages": [{
                        "name": "cargo:sentry",
                        "version": "0.49.6",
                    }],
                    "version": "0.49.6",
                },
                "timestamp": "<timestamp>",
            })],
        );
    }

    #[rstest]
    fn redact_event_masks_documented_secret_fields() {
        let breadcrumb = Breadcrumb {
            data: [("SLACK_BOT_TOKEN".to_owned(), json!("breadcrumb-secret"))]
                .into_iter()
                .collect(),
            ..Breadcrumb::default()
        };
        let event = Event {
            contexts: [(
                "Rust Tracing Fields".to_owned(),
                Context::Other(
                    [
                        ("SLACK_BOT_TOKEN".to_owned(), json!("context-secret")),
                        ("user_id".to_owned(), json!("safe-value")),
                    ]
                    .into_iter()
                    .collect(),
                ),
            )]
            .into_iter()
            .collect(),
            tags: [
                ("api_key".to_owned(), "tag-secret".to_owned()),
                ("request_id".to_owned(), "safe-value".to_owned()),
            ]
            .into_iter()
            .collect(),
            request: Some(Request {
                headers: [
                    (
                        "Authorization".to_owned(),
                        "Bearer request-secret".to_owned(),
                    ),
                    ("api_key".to_owned(), "header-secret".to_owned()),
                ]
                .into_iter()
                .collect(),
                env: [("SENTRY_DSN".to_owned(), "request-dsn".to_owned())]
                    .into_iter()
                    .collect(),
                ..Request::default()
            }),
            user: Some(User {
                other: [("token".to_owned(), json!("user-secret"))]
                    .into_iter()
                    .collect(),
                ..User::default()
            }),
            breadcrumbs: vec![breadcrumb].into(),
            extra: [
                ("token".to_owned(), json!("secret-token")),
                (
                    "nested".to_owned(),
                    json!({
                            "SENTRY_DSN": "secret-dsn",
                    "OPENAI_API_KEY": "secret-key",
                            "Authorization": "Bearer secret-token",
                            "request_id": "safe-value",
                        }),
                ),
            ]
            .into_iter()
            .collect(),
            ..Event::default()
        };
        let actual = normalize_event(redact_event(event));
        let expected_breadcrumb = Breadcrumb {
            data: [("SLACK_BOT_TOKEN".to_owned(), json!("[REDACTED]"))]
                .into_iter()
                .collect(),
            ..Breadcrumb::default()
        };
        let expected = Event {
            contexts: [(
                "Rust Tracing Fields".to_owned(),
                Context::Other(
                    [
                        ("SLACK_BOT_TOKEN".to_owned(), json!("[REDACTED]")),
                        ("user_id".to_owned(), json!("safe-value")),
                    ]
                    .into_iter()
                    .collect(),
                ),
            )]
            .into_iter()
            .collect(),
            tags: [
                ("api_key".to_owned(), "[REDACTED]".to_owned()),
                ("request_id".to_owned(), "safe-value".to_owned()),
            ]
            .into_iter()
            .collect(),
            request: Some(Request {
                headers: [
                    ("Authorization".to_owned(), "[REDACTED]".to_owned()),
                    ("api_key".to_owned(), "[REDACTED]".to_owned()),
                ]
                .into_iter()
                .collect(),
                env: [("SENTRY_DSN".to_owned(), "[REDACTED]".to_owned())]
                    .into_iter()
                    .collect(),
                ..Request::default()
            }),
            user: Some(User {
                other: [("token".to_owned(), json!("[REDACTED]"))]
                    .into_iter()
                    .collect(),
                ..User::default()
            }),
            breadcrumbs: vec![expected_breadcrumb].into(),
            extra: [
                ("token".to_owned(), json!("[REDACTED]")),
                (
                    "nested".to_owned(),
                    json!({
                        "SENTRY_DSN": "[REDACTED]",
                        "OPENAI_API_KEY": "[REDACTED]",
                        "Authorization": "[REDACTED]",
                        "request_id": "safe-value",
                    }),
                ),
            ]
            .into_iter()
            .collect(),
            ..Event::default()
        };

        assert_eq!(actual, normalize_event(expected));
    }

    #[rstest]
    #[case::api_key_with_hyphen("api-key", "[REDACTED]")]
    #[case::api_key_without_separator("apikey", "[REDACTED]")]
    #[case::prefixed_api_key_with_hyphen("X_API-KEY", "[REDACTED]")]
    #[case::token_inside_word("mytoken", "visible-value")]
    #[case::token_prefix("token_count", "visible-value")]
    fn redact_event_respects_key_suffix_boundaries(
        #[case] key: &str,
        #[case] expected_value: &str,
    ) {
        let event = Event {
            extra: [(key.to_owned(), json!("visible-value"))]
                .into_iter()
                .collect(),
            ..Event::default()
        };
        let actual = normalize_event(redact_event(event));
        let expected = Event {
            extra: [(key.to_owned(), json!(expected_value))]
                .into_iter()
                .collect(),
            ..Event::default()
        };

        assert_eq!(actual, normalize_event(expected));
    }

    fn normalize_event(event: Event<'static>) -> Value {
        normalized_events(vec![event])
            .into_iter()
            .next()
            .unwrap_or(Value::Null)
    }
}
