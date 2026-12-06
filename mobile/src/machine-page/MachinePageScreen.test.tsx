import { act, type ReactTestRenderer } from 'react-test-renderer'
import { afterEach, beforeEach, describe, expect, it, vi, type Mock } from 'vitest'
import { createElement, Fragment, type ReactNode } from 'react'
import type { RpcClient } from '../transport/rpc-client'
import type { RpcResponse } from '../transport/types'
import { stubRpcClient } from '../transport/rpc-client-test-stub'

const NOW = 1_800_000_000_000

const host = vi.hoisted(() => {
  const state: { client: RpcClient | null; state: 'connected' | 'auth-failed' } = {
    client: null,
    state: 'connected'
  }
  return {
    ...state,
    push: vi.fn(),
    leaveHostRoute: vi.fn()
  }
})

vi.mock('react-native', async () => {
  return {
    Animated: {
      Value: class {},
      View: 'AnimatedView',
      loop: () => ({ start() {}, stop() {} }),
      sequence: () => ({}),
      timing: () => ({})
    },
    FlatList: (props: {
      data: readonly unknown[]
      keyExtractor: (item: unknown) => string
      renderItem: (info: { item: unknown }) => ReactNode
      ListHeaderComponent: ReactNode
      ListEmptyComponent: ReactNode
    }) =>
      createElement(
        'FlatList',
        null,
        props.ListHeaderComponent,
        props.data.length === 0
          ? props.ListEmptyComponent
          : props.data.map((item) =>
              createElement(Fragment, { key: props.keyExtractor(item) }, props.renderItem({ item }))
            )
      ),
    Modal: 'Modal',
    Pressable: 'Pressable',
    ScrollView: 'ScrollView',
    StyleSheet: { create: (styles: unknown) => styles, hairlineWidth: 1 },
    Text: 'Text',
    TextInput: 'TextInput',
    View: 'View'
  }
})
vi.mock('react-native-safe-area-context', () => ({ SafeAreaView: 'SafeAreaView' }))
vi.mock('../transport/host-client-hooks', () => ({
  useHostClient: () => ({ client: host.client, clientId: 'client-1', state: host.state }),
  useForceReconnect: () => null
}))
vi.mock('expo-router', () => ({ useRouter: () => ({ push: host.push }) }))
vi.mock('../transport/use-open-mobile-host-edit', () => ({ useOpenMobileHostEdit: () => () => {} }))
vi.mock('../transport/host-descriptor-store', () => ({
  useHostDescriptor: () => ({ machineName: 'yocomsMain' })
}))
vi.mock('../hooks/use-now', () => ({ useNow: () => NOW }))
vi.mock('../navigation/route-handoff', () => ({ useRouteHandoff: () => ({}) }))
vi.mock('../host-route-exit', () => ({ leaveHostRoute: host.leaveHostRoute }))

import { MachinePageScreen } from './MachinePageScreen'
import { findByLabel, textOf, trackRenderers } from './machine-page-test-tree'

const tree = trackRenderers()
const HOST_ID = 'host-1'
type SendRequest = (method: string, params: unknown, options?: unknown) => Promise<RpcResponse>
let sendRequest: Mock<SendRequest>

const CATALOG = {
  worktrees: [
    {
      worktreeId: 'wt-live',
      repoId: 'repo-skills',
      path: '/w/SkillsOutlie',
      displayName: 'Git tab',
      isArchived: false,
      liveTerminalCount: 2,
      conversationAgent: 'omp',
      agents: [
        {
          paneKey: 'term_a',
          state: 'working',
          interrupted: false,
          stateStartedAt: NOW,
          updatedAt: NOW
        }
      ],
      lastActivityAt: NOW
    },
    {
      worktreeId: 'wt-old',
      repoId: 'repo-skills',
      path: '/w/SkillsOutlie',
      displayName: 'Night run',
      isArchived: false,
      liveTerminalCount: 0,
      conversationAgent: 'spidair',
      agents: [],
      lastActivityAt: NOW - 3_600_000
    },
    {
      worktreeId: 'wt-claude',
      repoId: 'repo-cl',
      path: '/w/CodeTeacher',
      displayName: 'Lesson',
      isArchived: false,
      liveTerminalCount: 0,
      conversationAgent: 'claude',
      agents: [],
      lastActivityAt: NOW - 2 * 86_400_000
    }
  ]
}

const TERMINALS = {
  terminals: [
    {
      handle: 'term_a',
      title: 'Git tab',
      worktreeId: 'wt-live',
      worktreePath: '/w/SkillsOutlie',
      agentIdentity: 'omp'
    },
    { handle: 'term_s', title: 'Git tab', worktreeId: 'wt-live', worktreePath: '/w/SkillsOutlie' }
  ],
  totalCount: 2,
  truncated: false
}

const LEAF_A = '6f1c2a3e-1b2c-4d5e-8f90-123456789abc'
const LEAF_S = '0b9d4c7a-2e3f-4a6b-9c1d-7e8f9a0b1c2d'
const LEAF_NEW = 'c0a1b2d3-4e5f-4a6b-8c7d-9e0f1a2b3c4d'
// The tab the page's new pane gets once the host lists it.
const NEW_PANE_TAB = {
  type: 'terminal',
  id: 'tab-new',
  leafId: LEAF_NEW,
  terminal: 'term_new',
  isActive: false
}
// The host's tab rows: the terminal `term_a` lives in tab-a, the leaf the session screen selects.
const SESSION_TABS = {
  tabs: [
    { type: 'terminal', id: 'tab-a', leafId: LEAF_A, terminal: 'term_a', isActive: false },
    { type: 'terminal', id: 'tab-s', leafId: LEAF_S, terminal: 'term_s', isActive: true }
  ]
}

const REPOS = {
  repos: [
    { id: 'repo-skills', displayName: 'SkillsOutlie', path: '/w/SkillsOutlie' },
    { id: 'repo-cl', displayName: 'CodeTeacher', path: '/w/CodeTeacher' }
  ]
}

function respond(result: unknown): RpcResponse {
  return { id: 'reply', ok: true, result }
}

// A pane the host opened shows up in the catalog as an agent that has settled into waiting.
let paneOpened = false
let sessionTabs: typeof SESSION_TABS = SESSION_TABS
const OPENED_PANE_ROW = {
  worktreeId: 'wt-new',
  repoId: 'repo-skills',
  path: '/w/SkillsOutlie',
  displayName: 'new',
  isArchived: false,
  liveTerminalCount: 1,
  conversationAgent: 'spidair',
  agents: [
    {
      paneKey: 'term_new',
      state: 'waiting',
      interrupted: false,
      stateStartedAt: NOW,
      updatedAt: NOW
    }
  ],
  lastActivityAt: NOW
}

function answer(method: string): RpcResponse {
  switch (method) {
    case 'terminal.list':
      return respond(TERMINALS)
    case 'worktree.ps':
      return respond({
        worktrees: paneOpened ? [...CATALOG.worktrees, OPENED_PANE_ROW] : CATALOG.worktrees
      })
    case 'repo.list':
      return respond(REPOS)
    case 'session.tabs.list':
      return respond(paneOpened ? { tabs: [...sessionTabs.tabs, NEW_PANE_TAB] } : sessionTabs)
    case 'session.tabs.createTerminal':
      paneOpened = true
      return respond({
        tab: { type: 'terminal', id: 'term_new', title: 'new', terminal: 'term_new' }
      })
    case 'terminal.send':
      return respond({ accepted: true })
    default:
      throw new Error(`unscripted request: ${method}`)
  }
}

// Lets the page's parallel reads settle: each read resolves after a few promise hops.
async function flush(): Promise<void> {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0))
  })
}

async function pressAsync(renderer: ReactTestRenderer, label: string): Promise<void> {
  await act(async () => {
    findByLabel(renderer, label).props.onPress()
  })
  await flush()
}

// The machine page pushes the session route itself; these are the pushed hrefs for the session screen.
function sessionPushes(): unknown[] {
  return host.push.mock.calls.map((call) => call[0])
}

function requestsFor(method: string) {
  return sendRequest.mock.calls.filter((call) => call[0] === method)
}

beforeEach(() => {
  paneOpened = false
  sessionTabs = SESSION_TABS
  sendRequest = vi.fn<SendRequest>(async (method) => answer(method))
  host.client = stubRpcClient({ sendRequest })
  host.push.mockReset()
  host.state = 'connected'
  host.leaveHostRoute.mockReset()
})

afterEach(() => tree.unmount())

async function mountPage(): Promise<ReactTestRenderer> {
  let renderer!: ReactTestRenderer
  await act(async () => {
    renderer = tree.mount(MachinePageScreen, { hostId: HOST_ID })
  })
  await flush()
  return renderer
}

describe('machine page with a host', () => {
  it('shows the auth-failed banner while the host refuses this phone', async () => {
    host.state = 'auth-failed'
    const renderer = await mountPage()
    expect(textOf(renderer)).toContain('Authentication failed')
  })

  it('shows the live agents and the not-running sessions of the first harness', async () => {
    const renderer = await mountPage()
    const text = textOf(renderer)
    expect(text).toContain('yocomsMain')
    expect(text).toContain('online · herdr 1 agents · sesync synced')
    expect(text).toContain('1 agents · 1 shells')
    expect(text).toContain('Night run')
    expect(text).not.toContain('Lesson')
  })

  it('opens a live pane on its own tab, by the pane key the host lists for it', async () => {
    const renderer = await mountPage()
    await pressAsync(renderer, 'Open Git tab')
    expect(requestsFor('session.tabs.list')).toEqual([
      ['session.tabs.list', { worktree: 'id:wt-live' }]
    ])
    expect(host.push).toHaveBeenCalledWith({
      pathname: '/h/[hostId]/session/[worktreeId]',
      params: { hostId: HOST_ID, worktreeId: 'wt-live', paneKey: `tab-a:${LEAF_A}` }
    })
  })

  it('shows that a live pane has closed instead of opening its session', async () => {
    sessionTabs = { tabs: [] }
    const renderer = await mountPage()
    await pressAsync(renderer, 'Open Git tab')
    expect(textOf(renderer)).toContain('That pane has closed.')
    expect(host.push).not.toHaveBeenCalled()
  })

  it('resumes a not-running session in its folder and refreshes the lists', async () => {
    const renderer = await mountPage()
    await pressAsync(renderer, 'claude, 1 session')
    await pressAsync(renderer, 'Lesson, CodeTeacher')
    expect(requestsFor('session.tabs.createTerminal')).toEqual([
      [
        'session.tabs.createTerminal',
        expect.objectContaining({ worktree: 'id:wt-claude', agent: 'claude' })
      ]
    ])
    expect(sessionPushes()).toEqual([
      {
        pathname: '/h/[hostId]/session/[worktreeId]',
        params: { hostId: HOST_ID, worktreeId: 'wt-claude', paneKey: `tab-new:${LEAF_NEW}` }
      }
    ])
  })

  it('resumes a spidair session with its own agent kind in its folder', async () => {
    const renderer = await mountPage()
    await pressAsync(renderer, 'Night run, SkillsOutlie')
    expect(requestsFor('session.tabs.createTerminal')).toEqual([
      [
        'session.tabs.createTerminal',
        expect.objectContaining({ worktree: 'id:wt-old', agent: 'spidair' })
      ]
    ])
    expect(sessionPushes()).toEqual([
      {
        pathname: '/h/[hostId]/session/[worktreeId]',
        params: { hostId: HOST_ID, worktreeId: 'wt-old', paneKey: `tab-new:${LEAF_NEW}` }
      }
    ])
  })

  it('shows the host refusal on the not-running list when a resume fails', async () => {
    sendRequest.mockImplementation(async (method) =>
      method === 'session.tabs.createTerminal'
        ? {
            id: 'reply',
            ok: false,
            error: { code: 'bad_request', message: 'this host cannot resume the agent' }
          }
        : answer(method)
    )
    const renderer = await mountPage()
    await pressAsync(renderer, 'Night run, SkillsOutlie')
    expect(textOf(renderer)).toContain('this host cannot resume the agent')
    expect(host.push).not.toHaveBeenCalled()
  })

  it('starts a host agent in a project folder', async () => {
    const renderer = await mountPage()
    await pressAsync(renderer, 'New agent')
    await pressAsync(renderer, 'CodeTeacher')
    await pressAsync(renderer, 'OpenCode')
    await pressAsync(renderer, 'Start OpenCode in CodeTeacher')
    expect(
      renderer.root.findAll(
        (node) => node.props.accessibilityLabel === 'Start OpenCode in CodeTeacher'
      )
    ).toHaveLength(0)
    expect(requestsFor('session.tabs.createTerminal')).toEqual([
      [
        'session.tabs.createTerminal',
        expect.objectContaining({ worktree: 'id:repo-cl::/w/CodeTeacher', agent: 'opencode' })
      ]
    ])
    expect(sessionPushes()).toEqual([
      {
        pathname: '/h/[hostId]/session/[worktreeId]',
        params: {
          hostId: HOST_ID,
          worktreeId: 'repo-cl::/w/CodeTeacher',
          paneKey: `tab-new:${LEAF_NEW}`
        }
      }
    ])
  })

  it('starts spidair in a shell, types its command, then types the first prompt', async () => {
    const renderer = await mountPage()
    await pressAsync(renderer, 'New agent')
    await pressAsync(renderer, 'SkillsOutlie')
    act(() => findByLabel(renderer, 'First prompt').props.onChangeText('hello there'))
    await pressAsync(renderer, 'Start spidair in SkillsOutlie')
    const create = requestsFor('session.tabs.createTerminal')
    expect(create).toHaveLength(1)
    expect(create[0]?.[1]).toEqual(
      expect.objectContaining({ worktree: 'id:repo-skills::/w/SkillsOutlie' })
    )
    expect(create[0]?.[1]).not.toHaveProperty('agent')
    expect(requestsFor('terminal.send').map((call) => call[1])).toEqual([
      { terminal: 'term_new', text: 'spidair', enter: true },
      { terminal: 'term_new', text: 'hello there', enter: true }
    ])
  })

  it('opens the new pane with the startup refusal as its warning when the command does not reach it', async () => {
    sendRequest.mockImplementation(async (method) =>
      method === 'terminal.send'
        ? {
            id: 'reply',
            ok: false,
            error: {
              code: 'send_failed',
              message: 'agent w5:p33 is not an active named agent'
            }
          }
        : answer(method)
    )
    const renderer = await mountPage()
    await pressAsync(renderer, 'New agent')
    await pressAsync(renderer, 'SkillsOutlie')
    await pressAsync(renderer, 'Start spidair in SkillsOutlie')
    expect(sessionPushes()).toEqual([
      {
        pathname: '/h/[hostId]/session/[worktreeId]',
        params: {
          hostId: HOST_ID,
          worktreeId: 'repo-skills::/w/SkillsOutlie',
          paneKey: `tab-new:${LEAF_NEW}`,
          warning: 'agent w5:p33 is not an active named agent'
        }
      }
    ])
  })

  it('keeps the start sheet open and shows the host refusal', async () => {
    sendRequest.mockImplementation(async (method) =>
      method === 'session.tabs.createTerminal'
        ? {
            id: 'reply',
            ok: false,
            error: { code: 'bad_request', message: 'this host cannot start the agent' }
          }
        : answer(method)
    )
    const renderer = await mountPage()
    await pressAsync(renderer, 'New agent')
    await pressAsync(renderer, 'SkillsOutlie')
    await pressAsync(renderer, 'Start spidair in SkillsOutlie')
    expect(textOf(renderer)).toContain('this host cannot start the agent')
    expect(findByLabel(renderer, 'Start spidair in SkillsOutlie')).toBeDefined()
  })
})
