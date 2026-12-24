import { metrics } from '@opentelemetry/api'
import {
  AggregationTemporality,
  InMemoryMetricExporter,
  MeterProvider,
  PeriodicExportingMetricReader,
} from '@opentelemetry/sdk-metrics'
import { err, ok } from 'neverthrow'
import { afterEach, describe, expect, it, vi } from 'vitest'

import { registerProcessMemoryMetrics } from '#observability/process-memory'

let meterProvider: MeterProvider | undefined

const smapsMapping = (range: string, rssKb: number, name = ''): string =>
  [
    `${range} rw-p 00000000 00:00 0${name ? ` ${name}` : ''}`,
    `Rss: ${rssKb.toString()} kB`,
  ].join('\n')

const smapsFixture = [
  smapsMapping('10000000-10001000', 4, '[heap]'),
  smapsMapping('100000000-100040000', 256),
  smapsMapping('c0000000-c0001000', 8, '/usr/lib/libexample.so'),
].join('\n')

const metricSnapshot = (
  exported: unknown,
  memoryUsageCalls: unknown,
  warnings: unknown,
) => ({
  exported,
  memoryUsageCalls,
  warnings,
})

afterEach(async () => {
  metrics.disable()
  await meterProvider?.shutdown()
  meterProvider = undefined
  vi.restoreAllMocks()
})

describe('registerProcessMemoryMetrics', () => {
  it.each([
    {
      name: 'procfs is unavailable',
      smaps: undefined,
      expectedSmaps: [],
      expectedWarnings: [],
      throwOnWarning: false,
    },
    {
      name: 'procfs is available',
      smaps: ok(smapsFixture),
      expectedSmaps: [
        { attributes: { region: 'glibc' }, value: 4 * 1024 },
        { attributes: { region: 'v8' }, value: 256 * 1024 },
        { attributes: { region: 'other' }, value: 8 * 1024 },
      ],
      expectedWarnings: [],
      throwOnWarning: false,
    },
    {
      name: 'procfs read fails',
      smaps: err(new Error('EACCES')),
      expectedSmaps: [],
      expectedWarnings: [
        {
          payload: {
            event: 'process_memory_smaps_read_failed',
            error: 'EACCES',
          },
          message: 'failed to read process smaps',
        },
      ],
      throwOnWarning: false,
    },
    {
      name: 'procfs read fails and logger throws',
      smaps: err(new Error('EACCES')),
      expectedSmaps: [],
      expectedWarnings: [
        {
          payload: {
            event: 'process_memory_smaps_read_failed',
            error: 'EACCES',
          },
          message: 'failed to read process smaps',
        },
      ],
      throwOnWarning: true,
    },
  ])(
    'exports memory gauges when $name',
    async ({
      smaps: smapsResult,
      expectedSmaps,
      expectedWarnings,
      throwOnWarning,
    }) => {
      const exporter = new InMemoryMetricExporter(
        AggregationTemporality.CUMULATIVE,
      )
      meterProvider = new MeterProvider({
        readers: [new PeriodicExportingMetricReader({ exporter })],
      })
      metrics.setGlobalMeterProvider(meterProvider)
      const memoryUsage = vi.spyOn(process, 'memoryUsage').mockReturnValue({
        rss: 1024,
        external: 2048,
        arrayBuffers: 512,
        heapTotal: 4096,
        heapUsed: 3072,
      })
      const warnings: Array<{
        readonly payload: Record<string, unknown>
        readonly message: string
      }> = []

      registerProcessMemoryMetrics(
        {
          warn: (payload, message) => {
            warnings.push({ payload, message })
            if (throwOnWarning) throw new Error('logger failure')
          },
        },
        () => smapsResult,
      )
      await meterProvider.forceFlush()

      const exported = exporter
        .getMetrics()
        .flatMap(({ scopeMetrics }) => scopeMetrics)
        .flatMap(({ metrics: scope }) => scope)
        .map(({ descriptor, dataPoints }) => ({
          name: descriptor.name,
          points: dataPoints.map(({ attributes, value }) => ({
            attributes,
            value,
          })),
        }))
        .sort((left, right) => left.name.localeCompare(right.name))

      const expected = [
        {
          name: 'nodejs.process.memory.array_buffers.bytes',
          points: [{ attributes: {}, value: 512 }],
        },
        {
          name: 'nodejs.process.memory.external.bytes',
          points: [{ attributes: {}, value: 2048 }],
        },
        {
          name: 'nodejs.process.memory.rss.bytes',
          points: [{ attributes: {}, value: 1024 }],
        },
        ...(smapsResult === undefined || smapsResult.isErr()
          ? []
          : [
              {
                name: 'nodejs.process.memory.smaps.rss.bytes',
                points: expectedSmaps,
              },
            ]),
      ].sort((left, right) => left.name.localeCompare(right.name))

      expect(
        metricSnapshot(exported, memoryUsage.mock.calls, warnings),
      ).toEqual(metricSnapshot(expected, [[]], expectedWarnings))
    },
  )

  it('logs only once when Linux smaps reads repeatedly fail', async () => {
    const exporter = new InMemoryMetricExporter(
      AggregationTemporality.CUMULATIVE,
    )
    meterProvider = new MeterProvider({
      readers: [new PeriodicExportingMetricReader({ exporter })],
    })
    metrics.setGlobalMeterProvider(meterProvider)
    const warnings: Array<{
      readonly payload: Record<string, unknown>
      readonly message: string
    }> = []

    registerProcessMemoryMetrics(
      {
        warn: (payload, message) => warnings.push({ payload, message }),
      },
      () => err(new Error('EACCES')),
    )
    await meterProvider.forceFlush()
    await meterProvider.forceFlush()

    expect(warnings).toEqual([
      {
        payload: {
          event: 'process_memory_smaps_read_failed',
          error: 'EACCES',
        },
        message: 'failed to read process smaps',
      },
    ])
  })
})
