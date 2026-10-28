import { spacing } from '../theme/mobile-theme'

// Measured 12px advances: 6.4 regular, 6.9 bold, up to 8.7 per bold glyph. Estimation sizes columns and decides
// wrapping; the layout never measures glyphs.
const AVERAGE_GLYPH_WIDTH = 7
const WIDEST_GLYPH_WIDTH = 9
// Horizontal padding plus the right border of `styles.tableCell`.
const CELL_CHROME = spacing.sm * 2 + 1
// The narrowest column that still reads as prose; a table whose columns cannot all reach it stacks into cards.
const MIN_COLUMN_WIDTH = 72
// Natural widths are capped so one prose-heavy column cannot take the whole table.
const MAX_COLUMN_WIDTH = 220
const WHITESPACE = /\s/

/** How a table draws on the phone. `widths` are dp, one per column. `fit` wraps every cell inside the width;
 *  `stacked` draws each data row as a card of `Header: value` lines; `scroll` keeps natural widths and pans
 *  horizontally, used only when a single unbroken token is wider than the available width. */
export type MarkdownTableLayout =
  | { mode: 'fit'; widths: number[] }
  | { mode: 'stacked' }
  | { mode: 'scroll'; widths: number[] }

type ColumnSize = { natural: number; minimum: number }

/** Estimated width of one cell's drawn text at 12px: the full run, and its longest unbreakable word. */
function textWidth(text: string): { total: number; longestWord: number } {
  let columns = 0
  let word = 0
  let longestWord = 0
  for (const char of text) {
    // CJK, kana, Hangul, fullwidth forms and emoji draw about two Latin glyphs wide.
    const wide = char.codePointAt(0)! >= 0x2e80
    columns += wide ? 2 : 1
    // Lines break at spaces and around wide glyphs; only a longer unbroken run must stay whole.
    word = wide || WHITESPACE.test(char) ? 0 : word + 1
    longestWord = Math.max(longestWord, word)
  }
  return { total: columns * AVERAGE_GLYPH_WIDTH, longestWord: longestWord * WIDEST_GLYPH_WIDTH }
}

/** Per column, the width it wants (natural) and the least it can take (minimum), at 12px. `rows` holds each
 *  cell's drawn text, header row first. */
function columnSizes(rows: readonly (readonly string[])[]): ColumnSize[] {
  return (rows[0] ?? []).map((_, column) => {
    let widest = 0
    let longestWord = 0
    for (const row of rows) {
      const cell = textWidth(row[column] ?? '')
      widest = Math.max(widest, cell.total)
      longestWord = Math.max(longestWord, cell.longestWord)
    }
    // An unbroken word is never split by the layout, so a column is at least as wide as its longest one.
    const minimum = Math.max(MIN_COLUMN_WIDTH, longestWord + CELL_CHROME)
    const natural = Math.max(minimum, Math.min(MAX_COLUMN_WIDTH, widest + CELL_CHROME))
    return { natural, minimum }
  })
}

/** Layout of one table in `availableWidth` dp. `textScale` is the factor the drawn text is scaled by: the
 *  reader's zoom times the system font scale, since both grow the glyphs and the cells must hold them. */
export function mobileMarkdownTableLayout({
  rows,
  availableWidth,
  textScale
}: {
  rows: readonly (readonly string[])[]
  availableWidth: number
  textScale: number
}): MarkdownTableLayout {
  const sizes = columnSizes(rows)
  if (sizes.length === 0) {
    return { mode: 'fit', widths: [] }
  }
  // Sizes are at 12px, so compare them with the available width at that same size.
  const available = availableWidth / textScale
  const natural = sizes.map((size) => size.natural)
  const minimum = sizes.map((size) => size.minimum)
  const minimumSum = minimum.reduce((total, width) => total + width, 0)
  const toDp = (widths: number[]): number[] => widths.map((width) => width * textScale)

  // A header-only table has no card to stack into, so it scrolls instead of stacking.
  if (minimum.some((width) => width > available) || (minimumSum > available && rows.length < 2)) {
    return { mode: 'scroll', widths: toDp(natural) }
  }
  if (minimumSum > available) {
    return { mode: 'stacked' }
  }
  const naturalSum = natural.reduce((total, width) => total + width, 0)
  if (naturalSum <= available) {
    // Everything fits: the table fills the width, with each column growing in proportion to its content.
    return { mode: 'fit', widths: toDp(natural.map((width) => (width * available) / naturalSum)) }
  }
  // Each column keeps its minimum; the spare width goes where the content asks for more.
  const spare = available - minimumSum
  const wanted = naturalSum - minimumSum
  return {
    mode: 'fit',
    widths: toDp(
      minimum.map((width, column) => width + (spare * (natural[column]! - width)) / wanted)
    )
  }
}

/** Each column at its natural width, in dp: the widths a full-screen table scrolls through. */
export function mobileMarkdownTableNaturalWidths(
  rows: readonly (readonly string[])[],
  textScale: number
): number[] {
  return columnSizes(rows).map((size) => size.natural * textScale)
}
