import { act, type ReactTestInstance } from 'react-test-renderer'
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

import { MachineStartSheet } from './machine-start-sheet'
import type { FolderChoice } from './machine-folder-choices'
import type { StartFolderChoicesState } from './use-start-folder-choices'
import { findByLabel, textOf, trackRenderers } from './machine-page-test-tree'

const tree = trackRenderers()
afterEach(() => tree.unmount())

const ALPHA: FolderChoice = {
  repoId: 'repo-alpha',
  worktreeId: 'repo-alpha::/home/u/projects/alpha',
  path: '/home/u/projects/alpha',
  label: 'alpha',
  startsFresh: true,
  lastActivityAt: 1
}
const BETA: FolderChoice = {
  repoId: 'repo-beta',
  worktreeId: 'repo-beta::/home/u/projects/beta',
  path: '/home/u/projects/beta',
  label: 'beta',
  startsFresh: true,
  lastActivityAt: 0
}

function folders(overrides: Partial<StartFolderChoicesState>): StartFolderChoicesState {
  return { status: 'ready', choices: [ALPHA, BETA], errorMessage: null, ...overrides }
}

describe('MachineStartSheet', () => {
  it('starts the chosen harness in the chosen folder with the prompt', () => {
    const onStart = vi.fn()
    const renderer = tree.mount(MachineStartSheet, {
      folders: folders({}),
      busy: false,
      actionError: null,
      onStart,
      onClose: () => {}
    })
    expect(findByLabel(renderer, 'Start spidair').props.disabled).toBe(true)
    act(() => findByLabel(renderer, 'alpha').props.onPress())
    act(() => findByLabel(renderer, 'OpenCode').props.onPress())
    act(() => findByLabel(renderer, 'Start OpenCode in alpha').props.onPress())
    expect(onStart).toHaveBeenCalledWith({
      harness: 'opencode',
      folder: { worktreeId: 'repo-alpha::/home/u/projects/alpha', path: '/home/u/projects/alpha' },
      prompt: ''
    })
  })

  it('narrows the folder list by the typed filter', () => {
    const renderer = tree.mount(MachineStartSheet, {
      folders: folders({}),
      busy: false,
      actionError: null,
      onStart: () => {},
      onClose: () => {}
    })
    act(() => findByLabel(renderer, 'Filter folders').props.onChangeText('bet'))
    expect(findByLabel(renderer, 'beta').props.accessibilityLabel).toBe('beta')
    expect(textOf(renderer)).not.toContain('alpha')
  })

  it('labels a conversation-only folder as a resume, and a project as a fresh start', () => {
    const renderer = tree.mount(MachineStartSheet, {
      folders: folders({ choices: [ALPHA, { ...BETA, startsFresh: false }] }),
      busy: false,
      actionError: null,
      onStart: () => {},
      onClose: () => {}
    })
    const resumeText = (row: ReactTestInstance) =>
      row.findAll((node) => node.type === 'Text' && node.props.children === 'resume')
    expect(resumeText(findByLabel(renderer, 'beta'))).toHaveLength(1)
    expect(resumeText(findByLabel(renderer, 'alpha'))).toHaveLength(0)
  })

  it('hides the first prompt for a shell', () => {
    const renderer = tree.mount(MachineStartSheet, {
      folders: folders({}),
      busy: false,
      actionError: null,
      onStart: () => {},
      onClose: () => {}
    })
    expect(findByLabel(renderer, 'First prompt').type).toBe('TextInput')
    act(() => findByLabel(renderer, 'shell').props.onPress())
    expect(
      renderer.root.findAll((node) => node.props.accessibilityLabel === 'First prompt')
    ).toHaveLength(0)
  })

  it('reports loading, offline, error and an empty project list', () => {
    const cases: [Partial<StartFolderChoicesState>, string][] = [
      [{ status: 'loading', choices: [] }, 'Loading folders…'],
      [{ status: 'offline', choices: [] }, 'Offline. Folders need the machine to be connected.'],
      [{ status: 'error', choices: [], errorMessage: 'repo.list refused' }, 'repo.list refused'],
      [{ status: 'ready', choices: [] }, 'No projects on this machine yet.']
    ]
    for (const [overrides, text] of cases) {
      const renderer = tree.mount(MachineStartSheet, {
        folders: folders(overrides),
        busy: false,
        actionError: null,
        onStart: () => {},
        onClose: () => {}
      })
      expect(textOf(renderer)).toContain(text)
    }
  })
})
