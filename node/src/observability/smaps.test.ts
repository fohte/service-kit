import { err } from 'neverthrow'
import { describe, expect, it, vi } from 'vitest'

import { readLinuxSmaps, readSmapsRssBreakdown } from '#observability/smaps'

const smapsMapping = (
  range: string,
  permissions: string,
  rssKb: number,
  name = '',
): string =>
  [
    `${range} ${permissions} 00000000 00:00 0${name ? ` ${name}` : ''}`,
    `Rss: ${rssKb.toString()} kB`,
  ].join('\n')

const sparseV8PagesFixture = Array.from({ length: 16 }, (_, index) => {
  const start = 0x100000000 + index * 0x1000000
  return smapsMapping(
    `${start.toString(16)}-${(start + 0x40000).toString(16)}`,
    'rw-p',
    256,
  )
}).join('\n')

const smapsFixture = [
  smapsMapping('10000000-10001000', 'rw-p', 4, '[heap]'),
  smapsMapping('20000000-21000000', 'rw-p', 16384),
  smapsMapping('40000000-40aaa000', 'rw-p', 2),
  smapsMapping('40aaa000-44000000', '---p', 0),
  smapsMapping('50000000-54000000', 'rw-p', 3),
  smapsMapping('c0000000-c0001000', 'rw-p', 8, '/usr/lib/libexample.so'),
  sparseV8PagesFixture,
  smapsMapping('200001000-200041000', 'rw-p', 256),
  smapsMapping('8101200000-8121200000', 'rw-p', 12288),
].join('\n')

const unalignedV8PageFixture = smapsMapping('100001000-100041000', 'rw-p', 256)

const smapsReadSnapshot = (result: unknown, readCalls: unknown) => ({
  result,
  readCalls,
})

describe('readSmapsRssBreakdown', () => {
  it('classifies arena-shaped mappings and scattered V8 pages while leaving ambiguous mappings in other', () => {
    expect(readSmapsRssBreakdown(smapsFixture)).toEqual({
      glibc: 9 * 1024,
      v8: 4 * 1024 * 1024,
      other: 28 * 1024 * 1024 + 264 * 1024,
    })
  })

  it.each([
    {
      name: 'one aligned anonymous V8-sized page',
      smaps: smapsMapping('100000000-100040000', 'rw-p', 256),
      expected: { glibc: 0, v8: 256 * 1024, other: 0 },
    },
    {
      name: 'a V8-named anonymous mapping',
      smaps: smapsMapping('30000000-30200000', 'rw-p', 1536, '[anon:V8 Heap]'),
      expected: { glibc: 0, v8: 1536 * 1024, other: 0 },
    },
    {
      name: 'an unaligned anonymous mapping with the V8 page size',
      smaps: unalignedV8PageFixture,
      expected: { glibc: 0, v8: 0, other: 256 * 1024 },
    },
    {
      name: 'a fully used arena without a guard mapping',
      smaps: smapsMapping('50000000-54000000', 'rw-p', 3),
      expected: { glibc: 3 * 1024, v8: 0, other: 0 },
    },
    {
      name: 'a large aligned anonymous mapping without arena shape',
      smaps: smapsMapping('20000000-21000000', 'rw-p', 16384),
      expected: { glibc: 0, v8: 0, other: 16 * 1024 * 1024 },
    },
    {
      name: 'a large non-aligned anonymous reservation',
      smaps: smapsMapping('8101200000-8121200000', 'rw-p', 12288),
      expected: { glibc: 0, v8: 0, other: 12 * 1024 * 1024 },
    },
  ])('classifies $name', ({ smaps, expected }) => {
    expect(readSmapsRssBreakdown(smaps)).toEqual(expected)
  })
})

describe('readLinuxSmaps', () => {
  it('does not read procfs on non-Linux platforms', () => {
    const readSmaps = vi.fn(() => smapsFixture)

    expect(
      smapsReadSnapshot(
        readLinuxSmaps('darwin', readSmaps),
        readSmaps.mock.calls,
      ),
    ).toEqual(smapsReadSnapshot(undefined, []))
  })

  it('returns Linux procfs read errors as a Result', () => {
    const readSmaps = vi.fn(() => {
      throw new Error('EACCES')
    })
    const result = readLinuxSmaps('linux', readSmaps)?.mapErr((error) =>
      error instanceof Error ? error.message : String(error),
    )
    expect(smapsReadSnapshot(result, readSmaps.mock.calls)).toEqual(
      smapsReadSnapshot(err('EACCES'), [[]]),
    )
  })
})
