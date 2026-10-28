import { createElement } from 'react'
import { act, create, type ReactTestInstance, type ReactTestRenderer } from 'react-test-renderer'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { MobileMarkdown } from './MobileMarkdown'
import { styles } from './mobile-markdown-styles'

const windowDimensions = vi.hoisted(() => ({ width: 360, height: 780, fontScale: 1, scale: 1 }))

vi.mock('react-native', () => ({
  Linking: { openURL: () => Promise.resolve() },
  Modal: 'Modal',
  Platform: { OS: 'ios' },
  Pressable: 'Pressable',
  ScrollView: 'ScrollView',
  StyleSheet: { create: (styles: unknown) => styles, hairlineWidth: 1 },
  Text: 'Text',
  View: 'View',
  useWindowDimensions: () => windowDimensions
}))
vi.mock('react-native-safe-area-context', () => ({
  useSafeAreaInsets: () => ({ top: 0, right: 0, bottom: 0, left: 0 })
}))
vi.mock('./pr-sidebar/MermaidDiagram', () => ({ MermaidDiagram: 'MermaidDiagram' }))

const LONG_PROSE =
  'Fit mode wraps this long second column onto several lines so every word stays visible on the phone'

let renderer: ReactTestRenderer | null = null

afterEach(() => {
  act(() => renderer?.unmount())
  renderer = null
  windowDimensions.fontScale = 1
})

function markdownTable(headers: string[], rows: string[][]): string {
  return [headers, headers.map(() => '---'), ...rows]
    .map((row) => `| ${row.join(' | ')} |`)
    .join('\n')
}

/** Renders `content` and reports the container width the way the table's onLayout does. */
function renderAt(content: string, availableWidth: number, textScale = 1): ReactTestRenderer {
  act(() => renderer?.unmount())
  act(() => {
    renderer = create(createElement(MobileMarkdown, { content, textScale }))
  })
  const measuring = renderer!.root.findAll(
    (node) => String(node.type) === 'View' && typeof node.props.onLayout === 'function'
  )
  act(() => measuring[0]!.props.onLayout({ nativeEvent: { layout: { width: availableWidth } } }))
  return renderer!
}

/** Host text nodes drawn with `style` among their style entries: a cell, a card field, a label. */
function drawnWith(scope: ReactTestInstance, style: unknown): ReactTestInstance[] {
  return scope.findAll(
    (node) => String(node.type) === 'Text' && [node.props.style].flat(Infinity).includes(style)
  )
}

function cellWidths(root: ReactTestRenderer): number[][] {
  return root.root
    .findAll((node) => String(node.type) === 'View' && node.props.style === styles.tableRow)
    .map((row) =>
      row.children.map((cell) => {
        const entry = [(cell as ReactTestInstance).props.style]
          .flat(Infinity)
          .find((style) => style && typeof style === 'object' && 'width' in style) as {
          width: number
        }
        return entry.width
      })
    )
}

function textOf(node: ReactTestInstance | string): string {
  if (typeof node === 'string') {
    return node
  }
  return node.children.map(textOf).join('')
}

describe('MobileMarkdown tables', () => {
  it('lays out at natural widths in a scrolling table until the container is measured', () => {
    act(() => {
      renderer = create(
        createElement(MobileMarkdown, { content: markdownTable(['A', 'B'], [['1', '2']]) })
      )
    })
    const scroll = renderer!.root.findAll(
      (node) => String(node.type) === 'ScrollView' && node.props.horizontal
    )
    expect(scroll).toHaveLength(1)
    expect(drawnWith(renderer!.root, styles.tableCell)).toHaveLength(4)
  })

  it('fits every column inside the width, with one width per column in every row', () => {
    const root = renderAt(
      markdownTable(
        ['Setting', 'Description'],
        [
          ['Column layout', LONG_PROSE],
          ['Scrolling', 'Short']
        ]
      ),
      300
    )

    const widths = cellWidths(root)
    expect(widths).toHaveLength(3)
    for (const row of widths) {
      expect(row).toEqual(widths[0])
      // The table's 1dp left border and 1dp of pixel-rounding slack sit outside the cells: 298dp of the 300dp container.
      expect(row.reduce((total, width) => total + width, 0)).toBeCloseTo(298)
    }
    expect(widths[0]![1]!).toBeGreaterThan(widths[0]![0]!)
  })

  it('keeps inline cells unselectable so a horizontal pan is not taken by text selection', () => {
    const root = renderAt(markdownTable(['A', 'B'], [['1', '2']]), 300)

    const cells = drawnWith(root.root, styles.tableCell)
    expect(cells).toHaveLength(4)
    for (const cell of cells) {
      expect(cell.props.selectable).toBe(false)
    }
  })

  it('draws each data row as a card of Header: value lines when the columns cannot fit', () => {
    const headers = ['Alpha', 'Beta', 'Gamma', 'Delta', 'Epsilon', 'Zeta']
    const root = renderAt(
      markdownTable(headers, [
        ['1', '2', '3', '4', '5', '6'],
        ['a', 'b', 'c', 'd', 'e', 'f']
      ]),
      300
    )

    expect(drawnWith(root.root, styles.tableCell)).toHaveLength(0)
    const cards = root.root.findAll(
      (node) => String(node.type) === 'View' && node.props.style === styles.tableCard
    )
    expect(cards).toHaveLength(2)
    expect(drawnWith(cards[0]!, styles.tableCardField).map(textOf)).toEqual(
      headers.map((header, column) => `${header}: ${column + 1}`)
    )
  })

  it('stacks a table that fits at 1x once the text scale pushes its minimums past the width', () => {
    const cards = (scale: number): number => {
      windowDimensions.fontScale = scale
      const root = renderAt(
        markdownTable(['Setting', 'Setting', 'Setting', 'Setting'], [['on', 'on', 'on', 'on']]),
        360
      )
      return root.root.findAll(
        (node) => String(node.type) === 'View' && node.props.style === styles.tableCard
      ).length
    }

    expect(cards(1)).toBe(0)
    expect(cards(1.5)).toBe(1)
  })

  it('scrolls horizontally with a visible indicator when one unbroken token cannot wrap', () => {
    const token = `https://example.com/${'a'.repeat(60)}`
    const root = renderAt(markdownTable(['Link', 'Note'], [[token, 'short']]), 360)

    const scroll = root.root.findAll(
      (node) => String(node.type) === 'ScrollView' && node.props.horizontal
    )
    expect(scroll).toHaveLength(1)
    expect(scroll[0]!.props.showsHorizontalScrollIndicator).toBe(true)
    for (const cell of drawnWith(root.root, styles.tableCell)) {
      expect(cell.props.selectable).toBe(false)
    }
  })

  it('gives a column whose text is repeated the same width as the column it matches', () => {
    const root = renderAt(
      markdownTable(
        ['A', 'B', 'C'],
        [['docs', '[docs](https://example.com/a/very/long/path)', '文档文档']]
      ),
      360
    )

    const [widths] = cellWidths(root)
    expect(widths![1]).toBeCloseTo(widths![0]!)
    expect(widths![2]!).toBeGreaterThan(widths![0]!)
  })

  it('opens the table full screen on long press, with selectable cells, and closes it', () => {
    const root = renderAt(markdownTable(['A', 'B'], [['1', LONG_PROSE]]), 300)
    expect(root.root.findAll((node) => String(node.type) === 'Modal')).toHaveLength(0)

    const longPress = root.root.findAll(
      (node) => String(node.type) === 'Pressable' && typeof node.props.onLongPress === 'function'
    )
    expect(longPress).toHaveLength(1)
    act(() => longPress[0]!.props.onLongPress())

    const modal = root.root.findAll((node) => String(node.type) === 'Modal')
    expect(modal).toHaveLength(1)
    expect(modal[0]!.props.visible).toBe(true)
    const viewerCells = drawnWith(modal[0]!, styles.tableCell)
    expect(viewerCells).toHaveLength(4)
    for (const cell of viewerCells) {
      expect(cell.props.selectable).toBe(true)
    }

    const close = modal[0]!.findAll(
      (node) => String(node.type) === 'Pressable' && node.props.accessibilityLabel === 'Close table'
    )
    act(() => close[0]!.props.onPress())
    expect(root.root.findAll((node) => String(node.type) === 'Modal')).toHaveLength(0)
  })
})
