import { describe, expect, it } from 'vitest'
import {
  resolveMobileSessionEmptyStateAction,
  showsMobileSessionEmptyState
} from './mobile-session-empty-state'

describe('resolveMobileSessionEmptyStateAction', () => {
  it('resumes the conversation agent in herdr when the host reports one', () => {
    expect(
      resolveMobileSessionEmptyStateAction({
        conversationAgent: 'omp',
        connState: 'connected',
        createTabBusy: false
      })
    ).toEqual({ kind: 'resume', agent: 'omp', disabled: false, title: 'Not running in herdr' })
  })

  it('disables resume while a create is busy or the connection is down', () => {
    expect(
      resolveMobileSessionEmptyStateAction({
        conversationAgent: 'omp',
        connState: 'connected',
        createTabBusy: true
      })
    ).toEqual({ kind: 'resume', agent: 'omp', disabled: true, title: 'Not running in herdr' })
    expect(
      resolveMobileSessionEmptyStateAction({
        conversationAgent: 'claude',
        connState: 'reconnecting',
        createTabBusy: false
      })
    ).toEqual({ kind: 'resume', agent: 'claude', disabled: true, title: 'Not running in herdr' })
  })

  it('keeps the new-tab picker when the conversation agent is absent or blank', () => {
    for (const conversationAgent of [undefined, null, '', '   ']) {
      expect(
        resolveMobileSessionEmptyStateAction({
          conversationAgent,
          connState: 'connected',
          createTabBusy: false
        })
      ).toEqual({ kind: 'picker', disabled: false, title: 'No tabs in this session' })
    }
    expect(
      resolveMobileSessionEmptyStateAction({
        conversationAgent: null,
        connState: 'disconnected',
        createTabBusy: true
      })
    ).toEqual({ kind: 'picker', disabled: true, title: 'No tabs in this session' })
  })
})

describe('showsMobileSessionEmptyState', () => {
  const loaded = {
    connState: 'connected' as const,
    terminalsLoaded: true,
    visibleTabCount: 0,
    activeHandle: null
  }

  it('shows once the connected host has loaded its tabs and none remain or are held', () => {
    expect(showsMobileSessionEmptyState(loaded)).toBe(true)
  })

  it('hides while the tab list is still loading or the connection is down', () => {
    expect(showsMobileSessionEmptyState({ ...loaded, terminalsLoaded: false })).toBe(false)
    expect(showsMobileSessionEmptyState({ ...loaded, connState: 'reconnecting' })).toBe(false)
  })

  it('hides while a tab exists or a handle is still held', () => {
    expect(showsMobileSessionEmptyState({ ...loaded, visibleTabCount: 1 })).toBe(false)
    expect(showsMobileSessionEmptyState({ ...loaded, activeHandle: 'term_1' })).toBe(false)
  })

  it('follows a closed herdr tab: shown once its handle is dropped, hidden again on resume', () => {
    // The tab was closed outside the phone: the list is empty but the handle still points at it.
    expect(showsMobileSessionEmptyState({ ...loaded, activeHandle: 'term_old' })).toBe(false)
    // The host confirmed no tabs twice, so the handle is dropped and the not-running state shows.
    expect(showsMobileSessionEmptyState({ ...loaded, activeHandle: null })).toBe(true)
    // Resume creates a tab with a new handle: the state clears before the tab list catches up.
    expect(showsMobileSessionEmptyState({ ...loaded, activeHandle: 'term_new' })).toBe(false)
    // The tab list lands with the resumed tab.
    expect(
      showsMobileSessionEmptyState({ ...loaded, visibleTabCount: 1, activeHandle: 'term_new' })
    ).toBe(false)
  })
})
