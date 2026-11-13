import { createElement } from 'react'
import { act, create, type ReactTestRenderer } from 'react-test-renderer'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { MobileHomeAccountUsageCards } from './MobileHomeAccountUsageCards'
import type { AccountsSnapshot } from '../components/AccountUsage'

vi.mock('react-native', () => ({
  Pressable: 'Pressable',
  StyleSheet: { create: <T,>(styles: T) => styles },
  Text: 'Text',
  View: 'View'
}))
vi.mock('../components/AgentIcons', () => ({
  ClaudeIcon: 'ClaudeIcon',
  OpenAIIcon: 'OpenAIIcon',
  OpenCodeIcon: 'OpenCodeIcon'
}))

const snapshot = (opencode: AccountsSnapshot['opencode']): AccountsSnapshot => ({
  claude: { accounts: [], activeAccountId: null },
  codex: { accounts: [], activeAccountId: null },
  opencode,
  rateLimits: {
    claude: null,
    codex: null,
    opencode: opencode
      ? {
          provider: 'opencode-go',
          session: { usedPercent: 2, windowMinutes: 300, resetsAt: null, resetDescription: null },
          weekly: { usedPercent: 63, windowMinutes: 10080, resetsAt: null, resetDescription: null },
          monthly: { usedPercent: 82, windowMinutes: 43200, resetsAt: null, resetDescription: null },
          updatedAt: 10,
          error: null,
          status: 'ok'
        }
      : null,
    claudeTarget: { runtime: 'host', wslDistro: null },
    codexTarget: { runtime: 'host', wslDistro: null },
    opencodeTarget: { runtime: 'host', wslDistro: null },
    inactiveClaudeAccounts: [],
    inactiveCodexAccounts: [],
    inactiveOpencodeAccounts: []
  }
})

const host = { id: 'h1', name: 'desk', os: 'linux' } as never

describe('MobileHomeAccountUsageCards and OpenCode Go', () => {
  let renderer: ReactTestRenderer | null = null
  afterEach(() => {
    act(() => renderer?.unmount())
    renderer = null
  })

  const render = (snap: AccountsSnapshot) => {
    act(() => {
      renderer = create(
        createElement(MobileHomeAccountUsageCards, { items: [{ host, snapshot: snap }], onOpen: () => {} })
      )
    })
    return renderer!.root
  }

  it('shows the OpenCode Go login with its three windows, month included', () => {
    const root = render(
      snapshot({ accounts: [{ id: 'opencode-go#0', email: 'OpenCode Go' }], activeAccountId: 'opencode-go#0' })
    )
    const texts = root.findAll((n) => String(n.type) === 'Text').map((n) => n.props.children)
    expect(texts).toContain('OpenCode Go')
    expect(texts).toContain('2%')
    expect(texts).toContain('63%')
    expect(texts).toContain('82%')
    const labels = root
      .findAll((n) => String(n.type) === 'Text' && n.props.children === 'mo')
    expect(labels.length).toBe(1)
  })

  it('renders only the heading for a bridge that does not send the opencode lane', () => {
    const root = render(snapshot(undefined))
    const texts = root.findAll((n) => String(n.type) === 'Text').map((n) => n.props.children)
    expect(texts).toEqual(['Account usage'])
  })
})
