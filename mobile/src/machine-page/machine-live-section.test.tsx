import { act } from 'react-test-renderer'
import { afterEach, describe, expect, it, vi } from 'vitest'

vi.mock('react-native', () => ({
  Animated: {
    Value: class {},
    View: 'AnimatedView',
    loop: () => ({ start() {}, stop() {} }),
    sequence: () => ({}),
    timing: () => ({})
  },
  Pressable: 'Pressable',
  StyleSheet: { create: (styles: unknown) => styles, hairlineWidth: 1 },
  Text: 'Text',
  View: 'View'
}))

import { MachineLiveSection } from './machine-live-section'
import { buildLivePanes } from './machine-live-panes'
import type { MachineTerminalRow } from './machine-page-reply-schema'
import { findByLabel, textOf, trackRenderers } from './machine-page-test-tree'

const tree = trackRenderers()
afterEach(() => tree.unmount())

function terminal(handle: string, overrides: Partial<MachineTerminalRow> = {}): MachineTerminalRow {
  return {
    handle,
    title: `title ${handle}`,
    worktreeId: `wt-${handle}`,
    worktreePath: '/home/u/projects/alpha',
    ...overrides
  }
}

const panes = buildLivePanes(
  [
    terminal('idle-agent', { agentIdentity: 'pi', title: 'quiet one' }),
    terminal('shell-a', { worktreePath: '/home/u/projects/beta' }),
    terminal('work-agent', { agentIdentity: 'opencode', title: 'busy one' }),
    terminal('shell-b')
  ],
  new Map([
    ['idle-agent', 'idle'],
    ['work-agent', 'working']
  ])
)

describe('MachineLiveSection', () => {
  it('lists agents working first, with harness, folder and state word', () => {
    const renderer = tree.mount(MachineLiveSection, {
      status: 'ready',
      panes,
      errorMessage: null,
      paneError: null,
      onOpenPane: () => {},
      onRetry: () => {}
    })
    expect(textOf(renderer)).toContain('2 agents · 2 shells')
    expect(textOf(renderer)).toContain('OpenCode · alpha')
    const text = textOf(renderer)
    expect(text.indexOf('busy one')).toBeLessThan(text.indexOf('quiet one'))
    expect(text).toContain('working')
    expect(text).toContain('idle')
  })

  it('folds shells into one row that expands to their folders', () => {
    const renderer = tree.mount(MachineLiveSection, {
      status: 'ready',
      panes,
      errorMessage: null,
      paneError: null,
      onOpenPane: () => {},
      onRetry: () => {}
    })
    expect(textOf(renderer)).not.toContain('beta')
    act(() => findByLabel(renderer, '2 shells').props.onPress())
    expect(textOf(renderer)).toContain('beta')
  })

  it('opens the pane of a tapped agent with its conversation', () => {
    const onOpenPane = vi.fn()
    const renderer = tree.mount(MachineLiveSection, {
      status: 'ready',
      panes,
      errorMessage: null,
      paneError: null,
      onOpenPane,
      onRetry: () => {}
    })
    act(() => findByLabel(renderer, 'Open busy one').props.onPress())
    expect(onOpenPane).toHaveBeenCalledWith({ worktreeId: 'wt-work-agent', handle: 'work-agent' })
  })

  it('hides the shells row when no pane is a plain shell', () => {
    const renderer = tree.mount(MachineLiveSection, {
      status: 'ready',
      panes: buildLivePanes([terminal('only-agent', { agentIdentity: 'pi' })], new Map()),
      errorMessage: null,
      paneError: null,
      onOpenPane: () => {},
      onRetry: () => {}
    })
    expect(textOf(renderer)).not.toContain('shell')
  })

  it('shows the loading state before the first read', () => {
    const renderer = tree.mount(MachineLiveSection, {
      status: 'loading',
      panes: null,
      errorMessage: null,
      paneError: null,
      onOpenPane: () => {},
      onRetry: () => {}
    })
    expect(textOf(renderer)).toContain('Loading the machine’s panes…')
  })

  it('shows the offline state with no panes to show', () => {
    const renderer = tree.mount(MachineLiveSection, {
      status: 'offline',
      panes: null,
      errorMessage: null,
      paneError: null,
      onOpenPane: () => {},
      onRetry: () => {}
    })
    expect(textOf(renderer)).toContain('Offline. Live panes appear when the machine reconnects.')
  })

  it('shows the read error with a retry that re-reads', () => {
    const onRetry = vi.fn()
    const renderer = tree.mount(MachineLiveSection, {
      status: 'error',
      panes: null,
      errorMessage: 'herdr is not running',
      paneError: null,
      onOpenPane: () => {},
      onRetry
    })
    expect(textOf(renderer)).toContain('herdr is not running')
    act(() => findByLabel(renderer, 'Try again').props.onPress())
    expect(onRetry).toHaveBeenCalledOnce()
  })

  it('says so when the machine has no agents running', () => {
    const renderer = tree.mount(MachineLiveSection, {
      status: 'ready',
      panes: buildLivePanes([], new Map()),
      errorMessage: null,
      paneError: null,
      onOpenPane: () => {},
      onRetry: () => {}
    })
    expect(textOf(renderer)).toContain('No agents are running on this machine.')
  })
})
