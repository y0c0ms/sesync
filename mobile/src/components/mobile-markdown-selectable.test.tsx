import { createElement } from 'react'
import { act, create, type ReactTestRenderer } from 'react-test-renderer'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { MobileMarkdown } from './MobileMarkdown'

vi.mock('react-native', () => ({
  Linking: { openURL: () => Promise.resolve() },
  Platform: { OS: 'ios' },
  Pressable: 'Pressable',
  ScrollView: 'ScrollView',
  StyleSheet: { create: (styles: unknown) => styles, hairlineWidth: 1 },
  Text: 'Text',
  View: 'View',
  useWindowDimensions: () => ({ width: 360, height: 780, fontScale: 1, scale: 1 })
}))

vi.mock('./pr-sidebar/MermaidDiagram', () => ({ MermaidDiagram: 'MermaidDiagram' }))
vi.mock('react-native-safe-area-context', () => ({
  useSafeAreaInsets: () => ({ top: 0, right: 0, bottom: 0, left: 0 })
}))

type TestNode = {
  type: string
  props: Record<string, unknown>
  children: (TestNode | string)[] | null
}

/** Every Text that is not nested inside another Text, paired with the full prose
 *  it renders. Nested inline spans inherit selection, so only these carry it. */
function outermostTextNodes(
  node: TestNode | string,
  insideText = false
): { text: string; selectable: boolean }[] {
  if (typeof node === 'string') {
    return []
  }
  const children = node.children ?? []
  if (node.type === 'Text' && !insideText) {
    return [{ text: flattenText(node), selectable: node.props.selectable === true }]
  }
  return children.flatMap((child) => outermostTextNodes(child, insideText || node.type === 'Text'))
}

function flattenText(node: TestNode | string): string {
  if (typeof node === 'string') {
    return node
  }
  return (node.children ?? []).map(flattenText).join('')
}

function renderMarkdown(props: Parameters<typeof MobileMarkdown>[0]): TestNode {
  let renderer: ReactTestRenderer | null = null
  act(() => {
    renderer = create(createElement(MobileMarkdown, { rangeSelectable: true, ...props }))
  })
  const tree = renderer!.toJSON() as unknown as TestNode
  act(() => renderer!.unmount())
  return tree
}

function selectableFor(tree: TestNode, needle: string): boolean {
  const match = outermostTextNodes(tree).find((entry) => entry.text.includes(needle))
  if (!match) {
    throw new Error(`no Text rendered "${needle}"`)
  }
  return match.selectable
}

describe('MobileMarkdown selection', () => {
  afterEach(() => vi.clearAllMocks())

  // Regress paragraphs left non-selectable when other blocks gained iOS selection.
  it.each([
    ['paragraph', 'Paragraph prose here.'],
    ['heading', 'Heading prose'],
    ['quote', 'Quote prose'],
    ['code', 'const code = 1'],
    ['list item', 'List item prose']
  ])('makes %s prose selectable', (_label, needle) => {
    const content = [
      '# Heading prose',
      '',
      'Paragraph prose here.',
      '',
      '> Quote prose',
      '',
      '```ts',
      'const code = 1',
      '```',
      '',
      '- List item prose',
      '',
      '| Head A | Head B |',
      '| --- | --- |',
      '| Cell A | Cell B |'
    ].join('\n')
    expect(selectableFor(renderMarkdown({ content }), needle)).toBe(true)
  })

  // Inline table cells stay unselectable: a selectable span takes the touch a horizontal pan needs.
  it('keeps inline table cells unselectable, leaving selection to the full-screen viewer', () => {
    const tree = renderMarkdown({
      content: '| Head A | Head B |\n| --- | --- |\n| Cell A | Cell B |'
    })
    expect(selectableFor(tree, 'Head A')).toBe(false)
    expect(selectableFor(tree, 'Cell A')).toBe(false)
  })

  it('makes the empty-content fallback selectable', () => {
    const tree = renderMarkdown({ content: '', fallback: 'Fallback prose' })
    expect(selectableFor(tree, 'Fallback prose')).toBe(true)
  })

  it('keeps inline spans inside their selectable block rather than splitting it', () => {
    const tree = renderMarkdown({ content: 'Prose with `code` and **bold** inline.' })
    const blocks = outermostTextNodes(tree)
    expect(blocks).toHaveLength(1)
    expect(blocks[0]!.selectable).toBe(true)
    expect(blocks[0]!.text).toBe('Prose with code and bold inline.')
  })
})
