use std::borrow::Cow;
use std::str::FromStr;
use std::time::Duration;

use sentry_sdk::protocol::{Context, Event};
use sentry_sdk::types::Dsn;
use serde_json::Value;
use thiserror::Error;
use tracing::Subscriber;
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::Layer;
use tracing_subscriber::registry::LookupSpan;

use ::sentry as sentry_sdk;

const REDACTED: &str = "[REDACTED]";
const TRACING_FIELDS_CONTEXT: &str = "Rust Tracing Fields";

/// Errors returned when Sentry configuration is invalid.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum InitError {
    #[error("SENTRY_DSN is invalid")]
    InvalidDsn,
    #[error("SENTRY_ENVIRONMENT is required when SENTRY_DSN is configured")]
    MissingEnvironment,
}

/// Initializes Sentry from `SENTRY_DSN`, `SENTRY_ENVIRONMENT`, and `SENTRY_RELEASE`.
///
/// An unset or blank DSN disables Sentry and returns `Ok(None)`. Keep the
/// returned guard alive for the process lifetime; dropping it flushes queued
/// events with a five-second deadline.
pub fn init_from_env() -> Result<Option<sentry_sdk::ClientInitGuard>, InitError> {
    let dsn = std::env::var("SENTRY_DSN").ok();
    let environment = std::env::var("SENTRY_ENVIRONMENT").ok();
    let release = std::env::var("SENTRY_RELEASE").ok();

    init(dsn.as_deref(), environment.as_deref(), release.as_deref())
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

    Ok(Some(options.before_send(redact_event)))
}

/// Returns an `ERROR`-only Sentry layer for composition with a service subscriber.
///
/// The layer sends error events only. It does not export tracing spans.
pub fn layer<S>() -> impl Layer<S> + Send + Sync + 'static
where
    S: Subscriber + for<'span> LookupSpan<'span>,
{
    sentry_sdk::integrations::tracing::ErrorLayer::new().with_filter(LevelFilter::ERROR)
}

fn redact_event(event: Event<'static>) -> Option<Event<'static>> {
    let mut value = serde_json::to_value(event).ok()?;
    redact_value(&mut value, None);
    let mut event = serde_json::from_value(value).ok()?;
    include_error_field_in_message(&mut event);
    Some(event)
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
    let Some(Context::Other(fields)) = event.contexts.get(TRACING_FIELDS_CONTEXT) else {
        return;
    };
    let Some(error) = fields.get("error") else {
        return;
    };
    let error = error
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| error.to_string());
    let message = event.message.as_deref().unwrap_or_default();

    event.message = Some(if message.is_empty() {
        error.clone()
    } else {
        format!("{message}: {error}")
    });
    event.fingerprint = vec![Cow::Borrowed("{{ default }}"), Cow::Owned(error)].into();
}

#[cfg(test)]
mod tests {
    use rstest::{fixture, rstest};
    use sentry_sdk::protocol::{Breadcrumb, Request, User};
    use serde_json::{Value, json};
    use tracing_subscriber::prelude::*;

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
        sentry_sdk::ClientOptions::new().before_send(redact_event)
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
                    options.before_send.is_some(),
                )
            })
        });
        let expected = Ok(Some((
            Dsn::from_str("https://public@example.com/1").ok(),
            Some(Cow::Owned("staging".to_owned())),
            Some(Cow::Owned("fake-release".to_owned())),
            Duration::from_secs(5),
            true,
        )));

        assert_eq!(actual, expected);
    }

    #[rstest]
    #[case::database_timeout("database timeout")]
    #[case::connection_refused("connection refused")]
    fn error_layer_includes_error_field_and_does_not_capture_other_levels(
        #[case] error: &str,
        test_client_options: sentry_sdk::ClientOptions,
    ) {
        let events = sentry_sdk::test::with_captured_events_options(
            || {
                let subscriber = tracing_subscriber::registry().with(layer());
                tracing::subscriber::with_default(subscriber, || {
                    tracing::info!("informational event");
                    tracing::warn!("warning event");
                    let span = tracing::info_span!("request", token = "do-not-send-span");
                    let _entered = span.enter();
                    tracing::error!(error = %error, "request failed");
                });
            },
            test_client_options,
        );

        assert_eq!(
            normalized_events(events),
            vec![json!({
                    "event_id": "<event-id>",
                    "timestamp": "<timestamp>",
                    "message": format!("request failed: {error}"),
                    "fingerprint": ["{{ default }}", error],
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
        let actual = redact_event(event).map(normalize_event);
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

        assert_eq!(actual, Some(normalize_event(expected)));
    }

    fn normalize_event(event: Event<'static>) -> Value {
        normalized_events(vec![event])
            .into_iter()
            .next()
            .unwrap_or(Value::Null)
    }
}
