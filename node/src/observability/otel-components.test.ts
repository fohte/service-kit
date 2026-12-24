import { PeriodicExportingMetricReader } from '@opentelemetry/sdk-metrics'
import { describe, expect, it } from 'vitest'

import {
  createInstrumentations,
  createMetricReader,
} from '#observability/otel-components'

describe('createMetricReader', () => {
  it('returns undefined when no metrics endpoint is configured', () => {
    expect(
      createMetricReader({
        OTEL_EXPORTER_OTLP_TRACES_ENDPOINT: 'https://otlp.example/v1/traces',
      }),
    ).toBeUndefined()
  })

  it('returns a PeriodicExportingMetricReader when a metrics endpoint resolves', () => {
    expect(
      createMetricReader({
        OTEL_EXPORTER_OTLP_ENDPOINT: 'https://otlp.example',
      }),
    ).toBeInstanceOf(PeriodicExportingMetricReader)
  })
})

describe('createInstrumentations', () => {
  it('excludes the openai instrumentation', () => {
    const names = createInstrumentations().map((i) => i.instrumentationName)
    expect(names.includes('@opentelemetry/instrumentation-openai')).toBe(false)
  })

  it('still includes other auto instrumentations', () => {
    const names = createInstrumentations().map((i) => i.instrumentationName)
    expect(names.includes('@opentelemetry/instrumentation-http')).toBe(true)
  })
})
