import { describe, expect, it } from 'vitest'
import {
  mobileMarkdownTableLayout,
  mobileMarkdownTableNaturalWidths
} from './mobile-markdown-table-layout'

const LONG_PROSE =
  'Fit mode wraps this long second column onto several lines so every word stays visible on the phone'

const sum = (values: number[]): number => values.reduce((total, value) => total + value, 0)

describe('mobileMarkdownTableLayout', () => {
  it('fills the available width, splitting it evenly when the columns want the same', () => {
    const layout = mobileMarkdownTableLayout({
      rows: [
        ['A', 'B'],
        ['x', 'y']
      ],
      availableWidth: 360,
      textScale: 1
    })

    expect(layout).toEqual({ mode: 'fit', widths: [180, 180] })
  })

  it('keeps every column at its minimum and gives the spare width to the column with more content', () => {
    const rows = [
      ['Setting', 'Description'],
      ['Column layout', LONG_PROSE]
    ]
    const natural = mobileMarkdownTableNaturalWidths(rows, 1)
    const layout = mobileMarkdownTableLayout({ rows, availableWidth: 300, textScale: 1 })

    expect(layout.mode).toBe('fit')
    if (layout.mode !== 'fit') {
      throw new Error('expected a fit layout')
    }
    expect(sum(natural)).toBeGreaterThan(300)
    expect(sum(layout.widths)).toBeCloseTo(300)
    for (const width of layout.widths) {
      expect(width).toBeGreaterThanOrEqual(72)
    }
    expect(layout.widths[1]!).toBeGreaterThan(layout.widths[0]!)
  })

  it('stacks when the minimum widths of all columns cannot fit', () => {
    const headers = ['a', 'b', 'c', 'd', 'e', 'f']
    expect(
      mobileMarkdownTableLayout({ rows: [headers, headers], availableWidth: 300, textScale: 1 })
    ).toEqual({
      mode: 'stacked'
    })
  })

  it('scrolls a header-only table that cannot fit, since there is no row to stack', () => {
    const headers = ['a', 'b', 'c', 'd', 'e', 'f']
    const layout = mobileMarkdownTableLayout({ rows: [headers], availableWidth: 300, textScale: 1 })

    expect(layout.mode).toBe('scroll')
  })

  it('scrolls with natural widths when one unbroken token is wider than the available width', () => {
    const token = `https://example.com/${'a'.repeat(60)}`
    const rows = [
      ['Link', 'Note'],
      [token, 'short']
    ]
    const layout = mobileMarkdownTableLayout({ rows, availableWidth: 360, textScale: 1 })

    expect(layout).toEqual({ mode: 'scroll', widths: mobileMarkdownTableNaturalWidths(rows, 1) })
    expect(sum(layout.mode === 'scroll' ? layout.widths : [])).toBeGreaterThan(360)
  })

  it('stacks a table that fits at 1x once the text scale pushes its minimums past the width', () => {
    const rows = [
      ['Setting', 'Setting', 'Setting', 'Setting'],
      ['on', 'on', 'on', 'on']
    ]

    expect(mobileMarkdownTableLayout({ rows, availableWidth: 360, textScale: 1 }).mode).toBe('fit')
    expect(mobileMarkdownTableLayout({ rows, availableWidth: 360, textScale: 1.5 })).toEqual({
      mode: 'stacked'
    })
  })

  it('scales every width with the text scale, so the same table fits at the same proportions', () => {
    const rows = [
      ['Setting', 'Description'],
      ['Column layout', LONG_PROSE]
    ]
    const at1 = mobileMarkdownTableLayout({ rows, availableWidth: 360, textScale: 1 })
    const at2 = mobileMarkdownTableLayout({ rows, availableWidth: 720, textScale: 2 })

    expect(at1.mode).toBe('fit')
    expect(at2.mode).toBe('fit')
    if (at1.mode !== 'fit' || at2.mode !== 'fit') {
      throw new Error('expected fit layouts')
    }
    at1.widths.forEach((width, column) => {
      expect(at2.widths[column]).toBeCloseTo(width * 2)
    })
  })

  it('draws no columns for a table without a header', () => {
    expect(mobileMarkdownTableLayout({ rows: [], availableWidth: 360, textScale: 1 })).toEqual({
      mode: 'fit',
      widths: []
    })
  })
})

describe('mobileMarkdownTableNaturalWidths', () => {
  it('estimates wide glyphs at two columns each', () => {
    const [wide] = mobileMarkdownTableNaturalWidths([['h'], ['文'.repeat(10)]], 1)
    // 20 columns at 7px, plus the cell chrome of 17px.
    expect(wide).toBe(20 * 7 + 17)
  })

  it('caps a prose-heavy column at the maximum natural width', () => {
    const [prose] = mobileMarkdownTableNaturalWidths([['h'], [LONG_PROSE]], 1)
    expect(prose).toBe(220)
  })
})
