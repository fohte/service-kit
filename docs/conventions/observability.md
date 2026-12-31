# Observability conventions

Audience: implementers of the kit, and operators who integrate it into a service.

Conventions for the observability layer shared by `@fohte/service-kit` (Node) and `fohte-service-kit` (Rust crate). Treat this document as the source of truth: when the Node or Rust implementation changes, update both implementations and this document in the same PR.

## Design policy

### Separate span and error responsibilities

- Span / metric / log: send via the OpenTelemetry SDK to an OTLP-compatible backend.
- Error event: send to Sentry (via `Sentry.captureException`, or by letting the Sentry SDK pick up unhandled exceptions).
- Do not double-send spans to Sentry. Specifically, do not register `SentrySpanProcessor` or `SentrySampler`.
- The Sentry SDK is wired into OpenTelemetry only to keep Sentry's scope in sync with the OTel context (register `SentryContextManager` on the OTel SDK). Trace-context propagation always uses OTel's default W3C propagator — never `SentryPropagator`, whose `extract()` only understands the `sentry-trace` header and silently drops an incoming `traceparent`, breaking distributed tracing against services that don't ship spans to Sentry.

This way the Sentry event quota is consumed by error events only.

## Environment variables

Every service reads the following environment variables. Values are expected to be injected by the operator's secret-delivery mechanism; the library itself ships no defaults.

| Variable                              | Required    | Purpose                                                                                                                                                                                                                                                                                   |
| ------------------------------------- | ----------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `OTEL_EXPORTER_OTLP_ENDPOINT`         | yes\*       | OTLP exporter base URL. The signal path (`/v1/traces`, `/v1/metrics`) is appended automatically, matching the OTLP spec. Set the base URL (e.g. `https://otlp-gateway-prod-ap-northeast-0.grafana.net/otlp`) — do not include the signal path yourself, or the collector will return 404. |
| `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT`  | yes\*       | Traces-specific override used verbatim. Prefer this over `OTEL_EXPORTER_OTLP_ENDPOINT` when the backend expects a fully-qualified traces URL. \*Either this or `OTEL_EXPORTER_OTLP_ENDPOINT` is required.                                                                                 |
| `OTEL_EXPORTER_OTLP_METRICS_ENDPOINT` | no          | Metrics-specific override used verbatim, same precedence rule as `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT`. If neither this nor `OTEL_EXPORTER_OTLP_ENDPOINT` resolves to a metrics endpoint, metrics are not exported and `@opentelemetry/api`'s no-op MeterProvider stays in effect.         |
| `OTEL_EXPORTER_OTLP_HEADERS`          | yes         | OTLP auth headers shared by all signals (e.g. `Authorization=Basic ...`)                                                                                                                                                                                                                  |
| `OTEL_EXPORTER_OTLP_TRACES_HEADERS`   | no          | Traces-specific header override used verbatim when set, fully replacing `OTEL_EXPORTER_OTLP_HEADERS` (per the OTLP spec's "takes precedence" wording — signal-specific keys are not merged with generic ones).                                                                            |
| `OTEL_EXPORTER_OTLP_METRICS_HEADERS`  | no          | Metrics-specific header override, same precedence rule as `OTEL_EXPORTER_OTLP_TRACES_HEADERS`.                                                                                                                                                                                            |
| `OTEL_SERVICE_NAME`                   | yes         | Same value as the `service.name` resource attribute                                                                                                                                                                                                                                       |
| `OTEL_RESOURCE_ATTRIBUTES`            | no          | Additional resource attributes (e.g. `deployment.environment=production`)                                                                                                                                                                                                                 |
| `SENTRY_DSN`                          | conditional | Sentry project DSN; required when Sentry is enabled                                                                                                                                                                                                                                       |
| `SENTRY_ENVIRONMENT`                  | conditional | Sentry environment (e.g. `production`, `staging`); required when `SENTRY_DSN` is set                                                                                                                                                                                                      |
| `SENTRY_RELEASE`                      | no          | Release identifier (e.g. git commit SHA), injected from CI                                                                                                                                                                                                                                |

When `SENTRY_DSN` is unset or blank, Sentry is disabled and `SENTRY_ENVIRONMENT` is ignored. When `SENTRY_DSN` is set, `SENTRY_ENVIRONMENT` must be non-empty.

All `OTEL_*` variables follow the OpenTelemetry standard ([OpenTelemetry Environment Variable Specification](https://opentelemetry.io/docs/specs/otel/configuration/sdk-environment-variables/), [OTLP exporter spec](https://opentelemetry.io/docs/specs/otel/protocol/exporter/)). The library introduces no custom prefix.

## Redact patterns

The Node package's default redactor masks sensitive values in logs, span attributes, and Sentry events by the following rules. The Rust Sentry integration uses the same key rules for Sentry events.

- Mask the value when the key name matches one of the following case-insensitive regexes. Each pattern matches a bare key or a suffix preceded by `_`:
  - `/(?:^|_)TOKEN$/i` (e.g. `token`, `SLACK_BOT_TOKEN`, `github_token`)
  - `/(?:^|_)DSN$/i` (e.g. `dsn`, `SENTRY_DSN`, `database_dsn`)
  - `/(?:^|_)API[_-]?KEY$/i` (e.g. `api_key`, `api-key`, `OPENAI_API_KEY`)
- Mask the value of the HTTP header `Authorization` (case-insensitive).

The masked value is replaced by the literal `[REDACTED]`. Node services can extend the patterns through options. Rust services currently use only the built-in patterns.

## Resource attributes

The OTel resource carries the following attributes.

| Attribute                | Required | Example                                  |
| ------------------------ | -------- | ---------------------------------------- |
| `service.name`           | yes      | Same value as `OTEL_SERVICE_NAME`        |
| `deployment.environment` | no       | `production` / `staging` / `development` |

If `service.name` is missing, the library fails fast at init.

## Startup order

Initialize the observability layer in this order during service bootstrap.

1. **Sentry init**: call `Sentry.init({ dsn, environment, release, ... })` first. The Sentry SDK installs global hooks that must be in place before the OTel SDK starts.
2. **Build the OTel SDK**: construct `NodeSDK` (Node) or `opentelemetry::sdk` (Rust). Register only `SentryContextManager` as the Sentry integration, keeping OTel's default W3C propagator — do not add `SentryPropagator`, or any Sentry-derived span processor or sampler.
3. **`sdk.start()`**: start the OTel SDK.
4. **`Sentry.validateOpenTelemetrySetup()`**: run Sentry's self-diagnostic to confirm the OTel wiring matches expectations.

Breaking this order disables Sentry's trace correlation or causes spans to be double-sent.

## Shutdown order

On SIGTERM / SIGINT, flush both SDKs concurrently.

```ts
await Promise.allSettled([sdk.shutdown(), Sentry.close(timeoutMs)])
```

- Run concurrently: a slow flush on one side must not block the other.
- Use `Promise.allSettled`: keep waiting for the other side even if one rejects.
- Be idempotent: a duplicate SIGTERM must return safely as a no-op (guard with an `alreadyShuttingDown` flag).
- Pass a sensible timeout (e.g. 5 seconds) to each SDK so shutdown cannot hang indefinitely.

On the Rust side, `Drop` is synchronous (Rust has no async `Drop`), so Sentry's `ClientInitGuard` cannot be flushed inside `tokio::join!`. Await the OTel exporter's async flush first, then drop the guard (either by letting it leave scope or by calling `drop(guard)` explicitly) so its blocking flush runs last.

## Node

### API

`@fohte/service-kit/observability` exports `initObservability` as the entry point integrators are expected to call, plus the low-level building blocks (`createNodeSdk`, `initSentry`, `redactEvent`, `captureWithFingerprint`) used to assemble it. It also exports `captureException` for sending exceptions through the initialized Sentry SDK.

```ts
import { initObservability } from '@fohte/service-kit/observability'

const observability = initObservability(process.env, {
  // optional extensions
})
// SIGTERM / SIGINT handlers that flush both SDKs and re-deliver the signal
// are installed by `initObservability` itself — the integrator does not need
// to wire them. Call `observability.shutdown()` directly for non-signal exits.
```

Pass `registerSignalHandlers: false` when composing shutdown through `@fohte/service-kit/shutdown` instead, so the service has a single SIGTERM/SIGINT owner — see [Shutdown conventions](./shutdown.md#composing-with-observability).

`initObservabilityIfConfigured(env, options?)` wraps the `isObservabilityConfigured(env) ? initObservability(env, options) : undefined` guard that a service's bootstrap file otherwise repeats, as a single call:

```ts
import { initObservabilityIfConfigured } from '@fohte/service-kit/observability'

initObservabilityIfConfigured(process.env)
```

`initObservability(env, options)` does the following:

1. Read `env`. Fail fast (throw) if neither Sentry nor OpenTelemetry is configured — provide dummy values in development if telemetry is intentionally disabled. Use `isObservabilityConfigured(env)` to probe the env before calling.
2. Treat each SDK independently: only Sentry is initialized when just `SENTRY_*` is set, only OTel is started when just `OTEL_*` is set, and both run when both are set.
3. If Sentry is configured, initialize Sentry first so its global hooks are in place before OTel starts.
4. If OTel is configured, build `NodeSDK` with an OTLP trace exporter and, when a metrics endpoint resolves, an OTLP `PeriodicExportingMetricReader`. When Sentry is also enabled, register `SentryContextManager` (the default W3C propagator stays in place regardless of Sentry). Call `start()`.
5. If both SDKs are enabled, call `Sentry.validateOpenTelemetrySetup()` to confirm the wiring.
6. Unless `registerSignalHandlers` is `false`, register per-instance SIGTERM / SIGINT handlers that flush both SDKs and re-deliver the signal so Node's default termination still runs. The listeners detach themselves on first `shutdown()` call so a subsequent `initObservability` in the same process re-registers fresh handlers.
7. Return a handle with a `shutdown()` method. `shutdown()` is idempotent and runs `Promise.allSettled([sdk.shutdown(), Sentry.close(timeoutMs)])`.
8. If initialization throws after a partial start, log an `observability_init_failed` warn event, kick off a best-effort flush of whichever SDK had already started, and re-throw so the caller fails fast.

`createNodeSdk` disables `@opentelemetry/instrumentation-openai` in the auto-instrumentation set unconditionally. It records request/response bodies only via OTel Logs, and since `initObservability` does not configure a logs exporter, every GENERATION it emits carries an empty body and shows up as a duplicate in Langfuse.

Metric views drop every instrument from `@opentelemetry/instrumentation-http` and `@opentelemetry/instrumentation-undici`, plus `v8js.gc.duration`. Other runtime metrics and application-created metrics remain available through the configured metrics reader.

When OTel is enabled, `initObservability` registers gauges for `process.memoryUsage()` RSS, external memory, and array buffers, plus `/proc/self/smaps` RSS grouped into `glibc`, `v8`, and `other`. The smaps gauges are exported only when a metrics reader is configured, use only a `region` attribute, and are omitted when procfs is unavailable. The `glibc` group includes `[heap]` and writable anonymous mappings larger than 1 MiB and no larger than 64 MiB that start on a 64 MiB boundary and either span the full range or are immediately followed by an inaccessible anonymous mapping ending at that same boundary. The `v8` group includes anonymous mappings with a V8 name and each 256 KiB anonymous mapping aligned to 256 KiB. Anonymous mapping classification is heuristic; mappings that do not meet these conditions remain under `other`. Linux smaps read failures produce a single warning through the configured logger. Together these add at most six series per service and use the existing periodic reader, whose default export interval is 60 seconds.

### Options

| Option                   | Type                                            | Purpose                                                                                                                                                               |
| ------------------------ | ----------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `logger`                 | `{ info(payload, msg); warn(payload, msg) }`    | Logger for init / shutdown events and process memory smaps read-failure warnings. Defaults to a no-op.                                                                |
| `defaultServiceName`     | `string`                                        | Fallback `service.name` used when neither env var carries one.                                                                                                        |
| `extraSecretKeyPatterns` | `RegExp[]`                                      | Additional key patterns to redact on top of the defaults (see Redact patterns above).                                                                                 |
| `extraStringTruncators`  | `Array<{ pattern: RegExp; maxLength: number }>` | Truncate string values whose key matches `pattern` to `maxLength` characters.                                                                                         |
| `extraSpanProcessors`    | `SpanProcessor[]`                               | Additional span processors to register on the OTel SDK.                                                                                                               |
| `sampler`                | `Sampler`                                       | Override the OTel sampler. Defaults to the SDK's standard sampler.                                                                                                    |
| `extraIgnoreErrors`      | `Array<string \| RegExp>`                       | Additional `ignoreErrors` patterns forwarded to Sentry on top of the noise defaults.                                                                                  |
| `sentryOptions`          | `Partial<Sentry.NodeOptions>`                   | Extra options forwarded to `Sentry.init` (e.g. `tracesSampleRate`).                                                                                                   |
| `shutdownTimeoutMs`      | `number`                                        | Per-SDK timeout passed to `Sentry.close`. Defaults to 5000 ms.                                                                                                        |
| `registerSignalHandlers` | `boolean`                                       | Whether to register `initObservability`'s own SIGTERM/SIGINT handlers. Defaults to `true`; set `false` when composing shutdown through `@fohte/service-kit/shutdown`. |

A service-specific rule such as "truncate the body of a chat message to 200 characters" is expressible through options alone, without modifying the library:

```ts
initObservability(process.env, {
  extraStringTruncators: [
    { pattern: /^chat\.message\.body$/i, maxLength: 200 },
  ],
})
```

### ESM loader hook

`@fohte/service-kit/otel-register` registers an ESM hook as a side effect on import. Node's ESM loader bypasses `require()`, so without this hook registered before the service loads, `@opentelemetry/auto-instrumentations-node` never patches built-in modules like `http`, and no server-side spans are created.

The preload loads the synchronous hook API from the same `import-in-the-middle` installation resolved by `@opentelemetry/instrumentation`. When `supportsSyncHooks()` returns `true`, it intercepts only `http` and `https` imports, including `node:` specifiers, without creating a loader worker. ESM-only instrumentation for other modules is not applied in this mode. If the synchronous API is unavailable or the Node.js runtime does not support it, the preload falls back to `@opentelemetry/instrumentation`'s asynchronous hook across all modules.

Preload it via `node --import`, ahead of the service entry point:

```sh
node --import @fohte/service-kit/otel-register dist/index.js
```

Both hook implementations resolve from `@fohte/service-kit`'s dependency graph, so consumers do not need to install `@opentelemetry/instrumentation` or `import-in-the-middle` directly, even under pnpm's strict `node_modules`.

The registration is unconditional: passing `--import` is itself the opt-in, so it runs regardless of whether OTel is configured at runtime, and it throws synchronously if `@opentelemetry/instrumentation` is not installed. Only wire `--import @fohte/service-kit/otel-register` into services that install it (directly, or transitively via `@opentelemetry/auto-instrumentations-node`).

### Dependencies

`@sentry/node` and the `@opentelemetry/*` packages other than `@opentelemetry/api` are declared as regular `dependencies` — consumers get a working install without pinning every OTel/Sentry package themselves. Consumers that need to capture exceptions should import `captureException` from `@fohte/service-kit/observability` instead of adding a direct `@sentry/node` dependency, so events use the SDK instance initialized by the kit.

```ts
import { captureException } from '@fohte/service-kit/observability'

captureException(new Error('request failed'))
```

Only `@opentelemetry/api` stays a `peerDependency` (with `peerDependenciesMeta.optional`), since the OTel API forbids multiple instances in one process: a consumer that calls the API directly (e.g. `trace.getTracer()`) must resolve the same instance the kit uses internally. Install it explicitly, matching the peer range: `pnpm add @opentelemetry/api@^1.9.1`.

## Rust

### Logging

`fohte_service_kit::logging` provides the env-driven structured logging piece, independent of the OTel/Sentry integration described below.

```rust
use fohte_service_kit::logging::{self, Config};

logging::init(&Config::new("MYAPP_LOG", log_dir, "myapp.log"))?;
```

`init(config)` reads the env var named by `config.env_var` as an `EnvFilter` directive (`info`, `my_crate=debug`, ...), falling back to `info` when unset, empty, or malformed, and disabling logging entirely when the value is `off` (case-insensitive). It then installs a global `tracing` subscriber that writes newline-delimited JSON to `<config.dir>/<config.filename_prefix>.YYYY-MM-DD`, rotating daily and keeping `config.retention` files (default 7; `0` disables pruning entirely rather than retaining none, matching `tracing-appender`'s own `max_log_files` semantics). A second call in the same process is a genuine no-op — the directory-creation and rotation-file-pruning side effects run at most once, matching the fact that the global subscriber itself can only be installed once. If a _different_ subscriber was already installed elsewhere in the process before `init`'s first call, `logging::InitError::SubscriberAlreadySet` is returned instead of silently doing nothing. Directory-creation or file-appender failures are likewise returned as `logging::InitError` rather than swallowed, so the caller decides the acceptable tolerance for a logging failure.

### Sentry error reporting

`fohte_service_kit::sentry` initializes the Sentry client from `SENTRY_DSN`, `SENTRY_ENVIRONMENT`, and `SENTRY_RELEASE`, and provides a tracing layer for services that build their own subscriber. Add the layer to the existing subscriber so structured stdout logging and Sentry error reporting share the same events:

```rust
use fohte_service_kit::sentry;
use tracing_subscriber::{prelude::*, util::SubscriberInitExt};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Initialize before starting a Tokio runtime and keep the guard until shutdown.
    let _sentry_guard = sentry::init_from_env()?;

    let subscriber = tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::new("info"))
        .with(tracing_subscriber::fmt::layer())
        .with(sentry::layer());
    subscriber.try_init()?;

    if let Err(error) = run_server() {
        // Returning Err from main does not create a Sentry event.
        tracing::error!(error = %error, "server stopped with an error");
        return Err(error.into());
    }

    Ok(())
}
```

Use `try_init()` so errors logged through the `log` crate are forwarded to `tracing` and reach Sentry.

When `SENTRY_DSN` is unset, empty, or whitespace-only, initialization succeeds without a Sentry client. A non-empty but invalid DSN or an unset, empty, or whitespace-only `SENTRY_ENVIRONMENT` returns an initialization error. `SENTRY_RELEASE` is optional. Keep the returned guard alive for the service lifetime; dropping it flushes pending events with a bounded timeout.

When Sentry is enabled, the runtime image must include CA certificates (for example, the `ca-certificates` package); initialization panics when they are missing.

The layer sends only `tracing::Level::ERROR` events to Sentry. `INFO` and `WARN` events are not sent, and spans are not sent. When a tracing event has an `error` field, its value is included in the Sentry event message, including when it is recorded as a `&dyn std::error::Error`, so different errors can create separate issues. Record failures that must reach Sentry as `tracing::error!` events before returning them from `main` or a request handler.

Apply one filter to the subscriber as a whole, as in the example. Do not attach a per-layer filter with `with_filter` to the stdout or Sentry layer: `tracing::enabled!` and `log::log_enabled!` perform an enable check without emitting an event, and a per-layer filter can then suppress the next event on that thread. The subscriber-wide filter must allow `ERROR`; if it disables an `ERROR` event, that event cannot reach Sentry.

When Sentry is enabled, panics are also reported as `fatal` events independently of the tracing layer.

Before Sentry receives an event, the default redactor replaces values with `[REDACTED]` when a key matches `/(?:^|_)TOKEN$/i`, `/(?:^|_)DSN$/i`, or `/(?:^|_)API[_-]?KEY$/i`, and masks the HTTP header `Authorization` case-insensitively. These rules apply to event data, including nested values and breadcrumbs; they match field names and do not scan message text. They do not change stdout or log output from the service's own subscriber or redact span attributes, and Rust currently has no option for adding patterns.

The Rust Sentry integration does not provide OpenTelemetry export. If a service uses an OpenTelemetry SDK separately, flush that SDK before dropping the Sentry guard so the Sentry guard's synchronous flush runs at the end of shutdown.
