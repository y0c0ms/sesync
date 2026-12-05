import { act } from 'react-test-renderer'
import { afterEach, describe, expect, it, vi } from 'vitest'

vi.mock('react-native', () => ({
  Animated: {
    Value: class {},
    View: 'AnimatedView',
    loop: () => ({}),
    sequence: () => ({}),
    timing: () => ({})
  },
  Pressable: 'Pressable',
  ScrollView: 'ScrollView',
  StyleSheet: { create: (styles: unknown) => styles, hairlineWidth: 1 },
  Text: 'Text',
  TextInput: 'TextInput',
  View: 'View'
}))

import { MachineHistoryFilters, MachineHistoryListItem } from './machine-history-section'
import { harnessChips, historyListItems, historySessions } from './machine-history'
import type { MachineCatalogRow } from './machine-page-reply-schema'
import { findByLabel, textOf, trackRenderers } from './machine-page-test-tree'

const tree = trackRenderers()
afterEach(() => tree.unmount())

const NOW = new Date(2026, 11, 5, 12).getTime()

function row(id: string, overrides: Partial<MachineCatalogRow>): MachineCatalogRow {
  return {
    worktreeId: id,
    repoId: 'repo',
    path: '/home/u/projects/alpha',
    displayName: `title ${id}`,
    isArchived: false,
    liveTerminalCount: 0,
    conversationAgent: 'spidair',
    agents: [],
    lastActivityAt: NOW,
    ...overrides
  }
}

const sessions = historySessions([
  row('s1', {}),
  row('o1', {
    conversationAgent: 'opencode',
    displayName: 'CodeTeacher lesson',
    path: '/home/u/projects/CodeTeacher'
  })
])

describe('MachineHistoryFilters', () => {
  it('shows each harness with its count and marks the selected one', () => {
    const renderer = tree.mount(MachineHistoryFilters, {
      chips: harnessChips(sessions),
      selectedHarness: 'opencode',
      onSelectHarness: () => {},
      query: '',
      onQueryChange: () => {}
    })
    expect(findByLabel(renderer, 'OpenCode, 1 session').props.accessibilityState).toEqual({
      selected: true
    })
    expect(findByLabel(renderer, 'spidair, 1 session').props.accessibilityState).toEqual({
      selected: false
    })
  })

  it('selects a harness chip and reports the search text', () => {
    const onSelectHarness = vi.fn()
    const onQueryChange = vi.fn()
    const renderer = tree.mount(MachineHistoryFilters, {
      chips: harnessChips(sessions),
      selectedHarness: 'spidair',
      onSelectHarness,
      query: '',
      onQueryChange
    })
    act(() => findByLabel(renderer, 'OpenCode, 1 session').props.onPress())
    expect(onSelectHarness).toHaveBeenCalledWith('opencode')
    act(() => findByLabel(renderer, 'Search titles and folders').props.onChangeText('lesson'))
    expect(onQueryChange).toHaveBeenCalledWith('lesson')
  })
})

describe('MachineHistoryListItem', () => {
  const items = historyListItems(sessions, new Date(NOW))

  it('renders a day header as a label', () => {
    const header = items.find((item) => item.kind === 'day')
    if (header === undefined) {
      throw new Error('no day header')
    }
    expect(
      textOf(
        tree.mount(MachineHistoryListItem, {
          item: header,
          onOpen: () => {},
          resumingWorktreeId: null
        })
      )
    ).toBe('Today')
  })

  it('renders a session row that opens its session', () => {
    const onOpen = vi.fn()
    const item = items.find(
      (entry) => entry.kind === 'session' && entry.session.worktreeId === 's1'
    )
    if (item === undefined) {
      throw new Error('no session row for s1')
    }
    const renderer = tree.mount(MachineHistoryListItem, { item, onOpen, resumingWorktreeId: null })
    expect(textOf(renderer)).toContain('title s1')
    expect(textOf(renderer)).toContain('alpha')
    act(() => findByLabel(renderer, 'title s1, alpha').props.onPress())
    expect(onOpen).toHaveBeenCalledWith(expect.objectContaining({ worktreeId: 's1' }))
  })

  it('marks the row being resumed and holds the others', () => {
    const item = items.find(
      (entry) => entry.kind === 'session' && entry.session.worktreeId === 's1'
    )
    if (item === undefined) {
      throw new Error('no session row for s1')
    }
    const renderer = tree.mount(MachineHistoryListItem, {
      item,
      onOpen: () => {},
      resumingWorktreeId: 's1'
    })
    expect(textOf(renderer)).toContain('Resuming…')
    expect(findByLabel(renderer, 'title s1, alpha').props.disabled).toBe(true)
  })
})
