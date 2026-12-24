import { getNodeAutoInstrumentations } from '@opentelemetry/auto-instrumentations-node'
import { OTLPMetricExporter } from '@opentelemetry/exporter-metrics-otlp-proto'
import type { Instrumentation } from '@opentelemetry/instrumentation'
import {
  AggregationType,
  PeriodicExportingMetricReader,
  type ViewOptions,
} from '@opentelemetry/sdk-metrics'

import {
  type OtelEnv,
  resolveMetricsEndpoint,
  resolveMetricsHeaders,
} from './otel-env'

const createOtlpMetricExporter = (env: OtelEnv): OTLPMetricExporter => {
  const url = resolveMetricsEndpoint(env)
  const headers = resolveMetricsHeaders(env)
  return new OTLPMetricExporter({
    ...(url.length > 0 ? { url } : {}),
    ...(Object.keys(headers).length > 0 ? { headers } : {}),
  })
}

// The signal-specific-vs-base precedence is already resolved inside
// `resolveMetricsEndpoint` (via `!== undefined`); the `.length` check here
// only decides whether the already-resolved endpoint is non-empty. No metrics
// endpoint resolves when only OTEL_EXPORTER_OTLP_TRACES_ENDPOINT is set
// without a base OTEL_EXPORTER_OTLP_ENDPOINT — return `undefined` in that case
// rather than pointing OTLPMetricExporter at its localhost:4318 default.
export const createMetricReader = (
  env: OtelEnv,
): PeriodicExportingMetricReader | undefined => {
  const metricsEndpoint = resolveMetricsEndpoint(env)
  if (metricsEndpoint.length === 0) return undefined
  return new PeriodicExportingMetricReader({
    exporter: createOtlpMetricExporter(env),
  })
}

// `@opentelemetry/instrumentation-openai` records request/response bodies
// only via OTel Logs, not span attributes. No logs exporter is configured,
// so every GENERATION it emits has an empty body and is recorded as a
// duplicate in Langfuse. Disabled here so it's off for every consumer by
// default.
export const createInstrumentations = (): Instrumentation[] =>
  getNodeAutoInstrumentations({
    '@opentelemetry/instrumentation-openai': { enabled: false },
  })

export const createMetricViews = (): ViewOptions[] => [
  {
    meterName: '@opentelemetry/instrumentation-http',
    aggregation: { type: AggregationType.DROP },
  },
  {
    meterName: '@opentelemetry/instrumentation-undici',
    aggregation: { type: AggregationType.DROP },
  },
  {
    instrumentName: 'v8js.gc.duration',
    aggregation: { type: AggregationType.DROP },
  },
]
