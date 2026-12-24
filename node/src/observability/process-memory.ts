import { metrics } from '@opentelemetry/api'
import { Result } from 'neverthrow'

import { readLinuxSmaps, readSmapsRssBreakdown } from './smaps'

interface ProcessMemoryLogger {
  warn(payload: Record<string, unknown>, msg: string): void
}

export const registerProcessMemoryMetrics = (
  logger: ProcessMemoryLogger,
  getSmaps = readLinuxSmaps,
): void => {
  const meter = metrics.getMeter('@fohte/service-kit/observability')
  const rss = meter.createObservableGauge('nodejs.process.memory.rss.bytes')
  const external = meter.createObservableGauge(
    'nodejs.process.memory.external.bytes',
  )
  const arrayBuffers = meter.createObservableGauge(
    'nodejs.process.memory.array_buffers.bytes',
  )
  const smapsRss = meter.createObservableGauge(
    'nodejs.process.memory.smaps.rss.bytes',
  )
  let hasWarnedAboutSmapsRead = false

  meter.addBatchObservableCallback(
    (result) => {
      const memoryUsage = process.memoryUsage()
      result.observe(rss, memoryUsage.rss)
      result.observe(external, memoryUsage.external)
      result.observe(arrayBuffers, memoryUsage.arrayBuffers)

      const smaps = getSmaps()
      if (smaps === undefined) return
      if (!smaps.isOk()) {
        if (!hasWarnedAboutSmapsRead) {
          hasWarnedAboutSmapsRead = true
          const error = smaps.error
          // A logger failure must not discard observations buffered for this batch.
          Result.fromThrowable(
            () => {
              logger.warn(
                {
                  event: 'process_memory_smaps_read_failed',
                  error: error instanceof Error ? error.message : String(error),
                },
                'failed to read process smaps',
              )
            },
            (warningError: unknown) => warningError,
          )().match(
            () => undefined,
            () => undefined,
          )
        }
        return
      }

      const breakdown = readSmapsRssBreakdown(smaps.value)
      for (const [region, value] of Object.entries(breakdown)) {
        result.observe(smapsRss, value, { region })
      }
    },
    [rss, external, arrayBuffers, smapsRss],
  )
}
