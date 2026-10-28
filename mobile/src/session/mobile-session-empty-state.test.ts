import { describe, expect, it } from 'vitest'
import { resolveMobileSessionEmptyStateAction } from './mobile-session-empty-state'

describe('resolveMobileSessionEmptyStateAction', () => {
  it('resumes the conversation agent in herdr when the host reports one', () => {
    expect(
      resolveMobileSessionEmptyStateAction({
        conversationAgent: 'omp',
        connState: 'connected',
        createTabBusy: false
      })
    ).toEqual({ kind: 'resume', agent: 'omp', disabled: false })
  })

  it('disables resume while a create is busy or the connection is down', () => {
    expect(
      resolveMobileSessionEmptyStateAction({
        conversationAgent: 'omp',
        connState: 'connected',
        createTabBusy: true
      })
    ).toEqual({ kind: 'resume', agent: 'omp', disabled: true })
    expect(
      resolveMobileSessionEmptyStateAction({
        conversationAgent: 'claude',
        connState: 'reconnecting',
        createTabBusy: false
      })
    ).toEqual({ kind: 'resume', agent: 'claude', disabled: true })
  })

  it('keeps the new-tab picker when the conversation agent is absent or blank', () => {
    for (const conversationAgent of [undefined, null, '', '   ']) {
      expect(
        resolveMobileSessionEmptyStateAction({
          conversationAgent,
          connState: 'connected',
          createTabBusy: false
        })
      ).toEqual({ kind: 'picker', disabled: false })
    }
    expect(
      resolveMobileSessionEmptyStateAction({
        conversationAgent: null,
        connState: 'disconnected',
        createTabBusy: true
      })
    ).toEqual({ kind: 'picker', disabled: true })
  })
})
