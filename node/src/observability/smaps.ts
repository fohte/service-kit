import { readFileSync } from 'node:fs'

import { Result } from 'neverthrow'

const KIB = 1024
const MIB = KIB * KIB
const THREAD_ARENA_SIZE = 64 * MIB
const V8_PAGE_SIZE = 256 * KIB

type SmapsRegion = 'glibc' | 'v8' | 'other'

interface SmapsMapping {
  readonly start: number
  readonly end: number
  readonly permissions: string
  rss: number
  readonly name: string
}

type SmapsReadResult = Result<string, unknown> | undefined

const parseSmapsMappings = (smaps: string): SmapsMapping[] => {
  const mappings: SmapsMapping[] = []
  let current: SmapsMapping | undefined

  for (const line of smaps.split('\n')) {
    const header =
      /^([0-9a-f]+)-([0-9a-f]+)\s+(\S+)\s+\S+\s+\S+\s+\S+(?:\s+(.*))?$/i.exec(
        line,
      )
    if (header) {
      if (current) mappings.push(current)
      current = {
        start: Number.parseInt(header[1] ?? '0', 16),
        end: Number.parseInt(header[2] ?? '0', 16),
        permissions: header[3] ?? '',
        rss: 0,
        name: header[4] ?? '',
      }
      continue
    }

    const rss = /^Rss:\s+(\d+)\s+kB$/i.exec(line)
    if (current && rss) current.rss = Number(rss[1]) * KIB
  }

  if (current) mappings.push(current)
  return mappings
}

const isAnonymousMapping = (mapping: SmapsMapping): boolean =>
  mapping.name.length === 0 || /^\[anon:/i.test(mapping.name)

const isThreadArenaMapping = (
  mappings: readonly SmapsMapping[],
  index: number,
): boolean => {
  const mapping = mappings[index]
  if (!mapping) return false

  const size = mapping.end - mapping.start
  const hasArenaShape =
    isAnonymousMapping(mapping) &&
    mapping.permissions.includes('w') &&
    mapping.start % THREAD_ARENA_SIZE === 0 &&
    size > MIB &&
    size <= THREAD_ARENA_SIZE
  if (!hasArenaShape) return false
  if (size === THREAD_ARENA_SIZE) return true

  const guardMapping = mappings[index + 1]
  return (
    guardMapping !== undefined &&
    guardMapping.start === mapping.end &&
    guardMapping.end === mapping.start + THREAD_ARENA_SIZE &&
    guardMapping.permissions.startsWith('---') &&
    isAnonymousMapping(guardMapping)
  )
}

export const readSmapsRssBreakdown = (
  smaps: string,
): Record<SmapsRegion, number> => {
  const mappings = parseSmapsMappings(smaps)
  const totals: Record<SmapsRegion, number> = {
    glibc: 0,
    v8: 0,
    other: 0,
  }

  for (const [index, mapping] of mappings.entries()) {
    const isAnonymous = isAnonymousMapping(mapping)
    const isV8Page =
      isAnonymous &&
      mapping.end - mapping.start === V8_PAGE_SIZE &&
      mapping.start % V8_PAGE_SIZE === 0
    const region: SmapsRegion =
      mapping.name === '[heap]' || isThreadArenaMapping(mappings, index)
        ? 'glibc'
        : isAnonymous && (mapping.name.toLowerCase().includes('v8') || isV8Page)
          ? 'v8'
          : 'other'
    totals[region] += mapping.rss
  }

  return totals
}

export const readLinuxSmaps = (
  platform: NodeJS.Platform = process.platform,
  readSmaps = (): string => readFileSync('/proc/self/smaps', 'utf8'),
): SmapsReadResult => {
  if (platform !== 'linux') return undefined
  return Result.fromThrowable(readSmaps, (error: unknown) => error)()
}
