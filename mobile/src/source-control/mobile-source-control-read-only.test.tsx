import { createElement } from 'react'
import { act, create, type ReactTestRenderer } from 'react-test-renderer'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { makeRenderFileRow } from './MobileSourceControlFileRows'
import { findAllByHostType } from '../test-support/react-test-renderer-host-nodes'
import type { MobileGitStatusEntryView } from './mobile-source-control-screen-state'
import { MobileSourceControlPanel } from './MobileSourceControlPanel'

const doubles = vi.hoisted(() => ({
  panelProps: [] as Array<Record<string, unknown>>,
  contentProps: [] as Array<Record<string, unknown>>,
  segmentProps: [] as Array<Record<string, unknown>>,
  branchCardRendered: 0,
  modalsRendered: 0
}))

vi.mock('react-native', () => ({
  ActivityIndicator: 'ActivityIndicator',
  Pressable: 'Pressable',
  SectionList: 'SectionList',
  StyleSheet: { create: (styles: unknown) => styles, hairlineWidth: 1, flatten: () => ({}) },
  Text: 'Text',
  View: 'View'
}))
vi.mock('react-native-safe-area-context', () => ({ SafeAreaView: 'SafeAreaView' }))
// Icons are inert strings here; any icon name the panel's import graph reaches resolves.
vi.mock('lucide-react-native', () => new Proxy({}, { has: () => true, get: (_target, name) => (name === 'then' ? undefined : name) }))
vi.mock('./MobileSourceControlHeader', () => ({ MobileSourceControlHeader: () => null }))
vi.mock('./MobileSourceControlContent', () => ({
  MobileSourceControlContent: (props: Record<string, unknown>) => {
    doubles.contentProps.push(props)
    return null
  }
}))
vi.mock('./MobileSourceControlModals', () => ({
  MobileSourceControlModals: () => {
    doubles.modalsRendered += 1
    return null
  }
}))
vi.mock('./MobileSourceControlSegments', () => ({
  MobileSourceControlSegments: (props: Record<string, unknown>) => {
    doubles.segmentProps.push(props)
    return null
  }
}))
vi.mock('./MobileSourceControlBranchCard', () => ({
  MobileSourceControlBranchCard: () => {
    doubles.branchCardRendered += 1
    return null
  }
}))
vi.mock('./MobileGitHistoryList', () => ({ MobileGitHistoryList: () => null }))
vi.mock('../components/pr-sidebar/MobilePrViewPanel', () => ({ MobilePrViewPanelBody: () => null }))
vi.mock('../components/mobile-pr-url', () => ({ openMobilePrUrl: () => {} }))
vi.mock('./use-mobile-source-control-action-sheet', () => ({
  useMobileSourceControlActionSheet: () => ({})
}))
vi.mock('../session/use-mobile-pr-sidebar-controller', () => ({
  useMobilePrSidebarController: () => ({
    prSidebarIsGithubRepo: false,
    prSidebarState: { kind: 'hidden' },
    prSidebarRepoProbeLoaded: false,
    refetchPRSidebar: () => Promise.resolve(),
    ensurePrSidebarDetails: () => Promise.resolve()
  })
}))
vi.mock('./use-mobile-source-control-state', () => ({
  useMobileSourceControlState: () => ({
    client: null,
    connState: 'connected',
    forceReconnect: null,
    insets: { top: 0, bottom: 0, left: 0, right: 0 },
    router: { back: () => {} },
    setRootRef: () => {},
    worktreeLabel: 'wt',
    screenState: { kind: 'ready' },
    busyAction: null,
    openingPath: null,
    openingBranchPath: null,
    loadStatus: () => Promise.resolve(),
    status: { branch: 'main', head: 'abc', conflictOperation: null },
    branchCompareResult: null,
    branchLabel: 'main',
    syncLabel: '',
    unstagedCount: 0,
    stagedCount: 0,
    branchEntries: [],
    abortConflictOperation: () => Promise.resolve()
  })
}))


function render(element: ReturnType<typeof createElement>): ReactTestRenderer {
  let renderer: ReactTestRenderer | undefined
  act(() => {
    renderer = create(element)
  })
  if (!renderer) {
    throw new Error('renderer did not mount')
  }
  return renderer
}

afterEach(() => {
  doubles.panelProps.length = 0
  doubles.contentProps.length = 0
  doubles.segmentProps.length = 0
  doubles.branchCardRendered = 0
  doubles.modalsRendered = 0
})

describe('read-only source control panel', () => {
  it('offers Changes and Commits only and no branch card or write modals', () => {
    const renderer = render(
      createElement(MobileSourceControlPanel, { hostId: 'h', worktreeId: 'w', readOnly: true })
    )
    renderer.unmount()
    const segments = doubles.segmentProps.at(-1)
    expect(segments?.tabs).toEqual(['changes', 'history'])
    expect(doubles.contentProps.at(-1)?.readOnly).toBe(true)
    expect(doubles.branchCardRendered).toBe(0)
    expect(doubles.modalsRendered).toBe(0)
  })

  it('lands a legacy PR request on Changes', () => {
    const renderer = render(
      createElement(MobileSourceControlPanel, {
        hostId: 'h',
        worktreeId: 'w',
        readOnly: true,
        initialTab: 'pr'
      })
    )
    renderer.unmount()
    expect(doubles.segmentProps.at(-1)?.active).toBe('changes')
  })

  it('keeps the full write surface when not read-only', () => {
    const renderer = render(
      createElement(MobileSourceControlPanel, { hostId: 'h', worktreeId: 'w' })
    )
    renderer.unmount()
    expect(doubles.segmentProps.at(-1)?.tabs).toBeUndefined()
    expect(doubles.contentProps.at(-1)?.readOnly).toBe(false)
    expect(doubles.modalsRendered).toBeGreaterThan(0)
  })
})

describe('read-only changed-file rows', () => {
  const entry = {
    path: 'src/app.ts',
    status: 'modified',
    area: 'unstaged',
    canOpen: true,
    canStage: true,
    canDiscard: true,
    stageActionId: 'stage:src/app.ts',
    unstageActionId: 'unstage:src/app.ts',
    discardActionId: 'discard:src/app.ts',
    conflictStatus: undefined
  } as unknown as MobileGitStatusEntryView

  const rowState = {
    busyAction: null,
    openingPath: null,
    openingBranchPath: null,
    openFile: () => Promise.resolve(),
    runGitAction: () => Promise.resolve(),
    setDiscardTarget: () => {}
  } as unknown as Parameters<typeof makeRenderFileRow>[0]

  it('renders a non-pressable row with no stage, unstage or discard control', () => {
    const FileRow = makeRenderFileRow(rowState, true)
    const renderer = render(createElement(FileRow, { item: entry }))
    const pressables = findAllByHostType(renderer.root, 'Pressable')
    renderer.unmount()
    expect(pressables).toHaveLength(1)
    expect(pressables[0]?.props.onPress).toBeUndefined()
    expect(pressables[0]?.props.disabled).toBe(true)
  })
})
