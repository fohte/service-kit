import type { ContextManager, TextMapPropagator } from '@opentelemetry/api'
import { OTLPTraceExporter } from '@opentelemetry/exporter-trace-otlp-proto'
import type { Resource } from '@opentelemetry/resources'
import { resourceFromAttributes } from '@opentelemetry/resources'
import { NodeSDK } from '@opentelemetry/sdk-node'
import type { Sampler, SpanProcessor } from '@opentelemetry/sdk-trace-base'
import { BatchSpanProcessor } from '@opentelemetry/sdk-trace-base'
import { ATTR_SERVICE_NAME } from '@opentelemetry/semantic-conventions'

import {
  createInstrumentations,
  createMetricReader,
  createMetricViews,
} from './otel-components'
import {
  type OtelEnv,
  parseKeyValueList,
  resolveTracesEndpoint,
  resolveTracesHeaders,
} from './otel-env'

export type { OtelEnv }

export interface OtelOptions {
  readonly env: OtelEnv
  readonly defaultServiceName?: string | undefined
  readonly sampler?: Sampler | undefined
  readonly spanProcessors?: readonly SpanProcessor[] | undefined
  readonly propagator?: TextMapPropagator | undefined
  readonly contextManager?: ContextManager | undefined
}

export const isOtelConfigured = (env: OtelEnv): boolean =>
  resolveTracesEndpoint(env).length > 0

const resolveServiceName = (
  env: OtelEnv,
  extraAttributes: Record<string, string>,
  defaultServiceName: string | undefined,
): string => {
  const explicit = env.OTEL_SERVICE_NAME?.trim() ?? ''
  if (explicit.length > 0) return explicit
  const fromAttrs = extraAttributes[ATTR_SERVICE_NAME] ?? ''
  if (fromAttrs.length > 0) return fromAttrs
  return defaultServiceName?.trim() ?? ''
}

const buildResource = (env: OtelEnv, serviceName: string): Resource => {
  const extra = parseKeyValueList(env.OTEL_RESOURCE_ATTRIBUTES)
  return resourceFromAttributes({
    ...extra,
    [ATTR_SERVICE_NAME]: serviceName,
  })
}

const createOtlpTraceExporter = (env: OtelEnv): OTLPTraceExporter => {
  const url = resolveTracesEndpoint(env)
  const headers = resolveTracesHeaders(env)
  return new OTLPTraceExporter({
    ...(url.length > 0 ? { url } : {}),
    ...(Object.keys(headers).length > 0 ? { headers } : {}),
  })
}

export const createNodeSdk = (options: OtelOptions): NodeSDK => {
  const {
    env,
    defaultServiceName,
    sampler,
    spanProcessors,
    propagator,
    contextManager,
  } = options
  const endpoint = resolveTracesEndpoint(env)
  if (endpoint.length === 0) {
    // eslint-disable-next-line no-restricted-syntax -- createNodeSdk's public contract is to throw synchronously when required config is missing
    throw new Error(
      'OTEL_EXPORTER_OTLP_ENDPOINT (or OTEL_EXPORTER_OTLP_TRACES_ENDPOINT) is required to build the OpenTelemetry SDK. Provide a dummy endpoint in development if you do not have an OTLP collector configured.',
    )
  }
  const extraAttributes = parseKeyValueList(env.OTEL_RESOURCE_ATTRIBUTES)
  const serviceName = resolveServiceName(
    env,
    extraAttributes,
    defaultServiceName,
  )
  if (serviceName.length === 0) {
    // eslint-disable-next-line no-restricted-syntax -- createNodeSdk's public contract is to throw synchronously when required config is missing
    throw new Error(
      'OTEL_SERVICE_NAME (or `service.name` in OTEL_RESOURCE_ATTRIBUTES, or the `defaultServiceName` option) is required to build the OpenTelemetry SDK.',
    )
  }
  const traceExporter = createOtlpTraceExporter(env)
  const resource = buildResource(env, serviceName)
  const instrumentations = createInstrumentations()
  // NodeSDK's `spanProcessors` option replaces the default
  // BatchSpanProcessor(traceExporter) instead of appending to it, so prepend
  // it manually whenever the caller wires in extra processors.
  const hasExtraProcessors =
    spanProcessors !== undefined && spanProcessors.length > 0
  const mergedSpanProcessors = hasExtraProcessors
    ? [new BatchSpanProcessor(traceExporter), ...spanProcessors]
    : undefined
  const metricReader = createMetricReader(env)
  return new NodeSDK({
    resource,
    traceExporter,
    instrumentations,
    ...(sampler ? { sampler } : {}),
    ...(mergedSpanProcessors ? { spanProcessors: mergedSpanProcessors } : {}),
    ...(propagator ? { textMapPropagator: propagator } : {}),
    ...(contextManager ? { contextManager } : {}),
    views: createMetricViews(),
    // Always pass `metricReaders` (even as `[]`) rather than the deprecated
    // singular `metricReader` option. Omitting both makes NodeSDK fall back
    // to its own env-based auto-config (`getMetricReadersFromEnv`), which
    // defaults to an OTLP reader pointed at localhost:4318 — silently
    // reintroducing the no-endpoint case `createMetricReader` guards against.
    metricReaders: metricReader ? [metricReader] : [],
  })
}
