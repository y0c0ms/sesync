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
  Modal: 'Modal',
  Pressable: 'Pressable',
  ScrollView: 'ScrollView',
  StyleSheet: { create: (styles: unknown) => styles, hairlineWidth: 1 },
  Text: 'Text',
  TextInput: 'TextInput',
  View: 'View'
}))

import { historySessions, type HistorySession } from './machine-history'
import { MachineSessionSheet } from './machine-session-sheet'
import { findByLabel, textOf, trackRenderers } from './machine-page-test-tree'
import type { MachineCatalogRow } from './machine-page-reply-schema'

const tree = trackRenderers()
afterEach(() => tree.unmount())

function session(overrides: Partial<MachineCatalogRow>): HistorySession {
  const [first] = historySessions([
    {
      worktreeId: 'sess-1',
      repoId: 'repo',
      path: '/home/u/projects/alpha',
      displayName: 'Night run',
      isArchived: false,
      liveTerminalCount: 0,
      conversationAgent: 'omp',
      agents: [],
      lastActivityAt: 1,
      ...overrides
    }
  ])
  if (first === undefined) {
    throw new Error('fixture session is not listed')
  }
  return first
}

describe('MachineSessionSheet', () => {
  it('offers resume and read-only for the chosen session', () => {
    const onResume = vi.fn()
    const onRead = vi.fn()
    const chosen = session({})
    const renderer = tree.mount(MachineSessionSheet, {
      session: chosen,
      busy: false,
      actionError: null,
      onResume,
      onRead,
      onClose: () => {}
    })
    expect(textOf(renderer)).toContain('omp · /home/u/projects/alpha')
    act(() => findByLabel(renderer, 'Resume in a new herdr pane').props.onPress())
    expect(onResume).toHaveBeenCalledWith(chosen)
    act(() => findByLabel(renderer, 'Read it (no resume)').props.onPress())
    expect(onRead).toHaveBeenCalledWith(chosen)
  })

  it('disables resume while it runs and shows the failure', () => {
    const renderer = tree.mount(MachineSessionSheet, {
      session: session({}),
      busy: true,
      actionError: 'this host cannot start the agent',
      onResume: () => {},
      onRead: () => {},
      onClose: () => {}
    })
    expect(findByLabel(renderer, 'Resuming…').props.disabled).toBe(true)
    expect(textOf(renderer)).toContain('this host cannot start the agent')
  })

  it('renders nothing while no session is chosen', () => {
    const renderer = tree.mount(MachineSessionSheet, {
      session: null,
      busy: false,
      actionError: null,
      onResume: () => {},
      onRead: () => {},
      onClose: () => {}
    })
    expect(textOf(renderer)).toBe('')
  })
})
