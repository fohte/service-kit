import { Result } from 'neverthrow'

export interface OtelEnv {
  readonly OTEL_EXPORTER_OTLP_ENDPOINT?: string | undefined
  readonly OTEL_EXPORTER_OTLP_TRACES_ENDPOINT?: string | undefined
  readonly OTEL_EXPORTER_OTLP_METRICS_ENDPOINT?: string | undefined
  readonly OTEL_EXPORTER_OTLP_HEADERS?: string | undefined
  readonly OTEL_EXPORTER_OTLP_TRACES_HEADERS?: string | undefined
  readonly OTEL_EXPORTER_OTLP_METRICS_HEADERS?: string | undefined
  readonly OTEL_SERVICE_NAME?: string | undefined
  readonly OTEL_RESOURCE_ATTRIBUTES?: string | undefined
}

const readBaseEndpoint = (env: OtelEnv): string =>
  env.OTEL_EXPORTER_OTLP_ENDPOINT?.trim() ?? ''

// Per the OTLP exporter spec, `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` is used
// verbatim while `OTEL_EXPORTER_OTLP_ENDPOINT` is a base URL that has the
// signal path (`/v1/traces`) appended. Passing a base URL as `url` verbatim
// (the SDK's default when `url` is set explicitly) makes collectors return
// 404 and silently drops every span, so we join the signal path here.
// Signal-specific takes precedence even when set to an empty string — that
// case falls through the trim to `''` and triggers `createNodeSdk`'s
// missing-endpoint throw rather than silently using the base URL.
// https://opentelemetry.io/docs/specs/otel/protocol/exporter/
export const resolveTracesEndpoint = (env: OtelEnv): string => {
  if (env.OTEL_EXPORTER_OTLP_TRACES_ENDPOINT !== undefined) {
    return env.OTEL_EXPORTER_OTLP_TRACES_ENDPOINT.trim()
  }
  const base = readBaseEndpoint(env)
  if (base.length === 0) return ''
  return `${base.replace(/\/+$/, '')}/v1/traces`
}

// Same resolution as `resolveTracesEndpoint`, but for the metrics signal.
// Metrics are additive: unlike traces, a missing endpoint here is not a
// `createNodeSdk` error — it just leaves the metric reader unset and callers
// fall back to the OTel API's no-op MeterProvider.
export const resolveMetricsEndpoint = (env: OtelEnv): string => {
  if (env.OTEL_EXPORTER_OTLP_METRICS_ENDPOINT !== undefined) {
    return env.OTEL_EXPORTER_OTLP_METRICS_ENDPOINT.trim()
  }
  const base = readBaseEndpoint(env)
  if (base.length === 0) return ''
  return `${base.replace(/\/+$/, '')}/v1/metrics`
}

const tryDecodeURIComponent = Result.fromThrowable(
  decodeURIComponent,
  () => undefined,
)

const safeDecode = (raw: string): string =>
  tryDecodeURIComponent(raw).unwrapOr(raw)

// Parses `key1=value1,key2=value2` per the W3C Baggage encoding used by the
// OTEL_RESOURCE_ATTRIBUTES and OTEL_EXPORTER_OTLP_HEADERS spec. Entries with
// an empty key or value are dropped so callers don't accidentally emit blank
// resource attributes or auth headers.
export const parseKeyValueList = (
  raw: string | undefined,
): Record<string, string> => {
  if (raw === undefined || raw.length === 0) return {}
  const out: Record<string, string> = {}
  for (const pair of raw.split(',')) {
    const eq = pair.indexOf('=')
    if (eq < 0) continue
    const key = safeDecode(pair.slice(0, eq).trim())
    const value = safeDecode(pair.slice(eq + 1).trim())
    if (key.length === 0 || value.length === 0) continue
    out[key] = value
  }
  return out
}

// Signal-specific headers fully replace the generic ones per the OTLP spec's
// "takes precedence" wording, matching how the Python/Java OTel SDKs interpret
// it. Merging would leak generic-only keys (e.g. a shared `Authorization`)
// into traces exports that intentionally set a different header set. An
// empty `OTEL_EXPORTER_OTLP_TRACES_HEADERS` still takes precedence and yields
// no headers rather than falling back to the generic value.
export const resolveTracesHeaders = (env: OtelEnv): Record<string, string> => {
  if (env.OTEL_EXPORTER_OTLP_TRACES_HEADERS !== undefined) {
    return parseKeyValueList(env.OTEL_EXPORTER_OTLP_TRACES_HEADERS)
  }
  return parseKeyValueList(env.OTEL_EXPORTER_OTLP_HEADERS)
}

export const resolveMetricsHeaders = (env: OtelEnv): Record<string, string> => {
  if (env.OTEL_EXPORTER_OTLP_METRICS_HEADERS !== undefined) {
    return parseKeyValueList(env.OTEL_EXPORTER_OTLP_METRICS_HEADERS)
  }
  return parseKeyValueList(env.OTEL_EXPORTER_OTLP_HEADERS)
}
