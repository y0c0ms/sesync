import { describe, expect, it } from 'vitest'
import type { RpcResponse } from '../transport/types'
import { terminalViewportUpdate } from './mobile-terminal-operations'
import {
  gridNeedsRefit,
  isTerminalViewportRefitTargetCurrent,
  reduceTerminalFrameHeightRefit,
  resolveTerminalUpdateViewportCapability,
  type TerminalFrameHeightRefitEvent,
  type TerminalFrameHeightRefitState
} from './terminal-viewport-refit-state'

describe('terminal viewport refit', () => {
  it('asks for a refit exactly when the grid disagrees with the frame fit', () => {
    expect(gridNeedsRefit({ cols: 55, rows: 44 }, { cols: 55, rows: 44 })).toBe(false)
    expect(gridNeedsRefit({ cols: 100, rows: 86 }, { cols: 55, rows: 40 })).toBe(true)
    expect(gridNeedsRefit({ cols: 55, rows: 45 }, { cols: 55, rows: 44 })).toBe(true)
    expect(gridNeedsRefit(null, { cols: 55, rows: 44 })).toBe(false)
    expect(gridNeedsRefit({ cols: 55, rows: 44 }, null)).toBe(false)
    expect(gridNeedsRefit({ cols: 0, rows: 44 }, { cols: 55, rows: 44 })).toBe(false)
  })

  it('coalesces keyboard-visible frame-height churn into one refit after close', () => {
    let state: TerminalFrameHeightRefitState = {
      frameHeight: 600,
      keyboardVisible: false,
      pending: false
    }
    let refitCount = 0
    const dispatch = (event: TerminalFrameHeightRefitEvent) => {
      const transition = reduceTerminalFrameHeightRefit(state, event)
      state = transition.state
      refitCount += Number(transition.shouldRefit)
    }

    dispatch({ type: 'keyboard-visibility', visible: true })
    dispatch({ type: 'frame-height', height: 540 })
    dispatch({ type: 'frame-height', height: 520 })
    dispatch({ type: 'frame-height', height: 520 })
    expect(refitCount).toBe(0)
    expect(state.pending).toBe(true)

    dispatch({ type: 'keyboard-visibility', visible: false })
    dispatch({ type: 'keyboard-visibility', visible: false })
    dispatch({ type: 'frame-height', height: 520 })
    expect(refitCount).toBe(1)
    expect(state.pending).toBe(false)

    dispatch({ type: 'frame-height', height: 500 })
    expect(refitCount).toBe(2)
  })

  it('refits on keyboard close even when no frame height arrived while it was up', () => {
    // The pane translated instead of resizing, or the frame event was lost in a resize race:
    // without this the grid keeps the keyboard's height for good and the terminal shows only
    // its top rows over an empty band.
    const hidden = reduceTerminalFrameHeightRefit(
      { frameHeight: 600, keyboardVisible: true, pending: false },
      { type: 'keyboard-visibility', visible: false }
    )
    expect(hidden.shouldRefit).toBe(true)
    expect(hidden.state.keyboardVisible).toBe(false)
    expect(hidden.state.pending).toBe(false)
  })

  it('re-defers a height refit if the keyboard reopens before the debounce fires', () => {
    let r = reduceTerminalFrameHeightRefit(
      { frameHeight: 600, keyboardVisible: true, pending: false },
      { type: 'frame-height', height: 520 }
    )
    expect(r.shouldRefit).toBe(false)
    expect(r.state.pending).toBe(true)

    r = reduceTerminalFrameHeightRefit(r.state, { type: 'keyboard-visibility', visible: false })
    expect(r.shouldRefit).toBe(true)

    // Reopen inside debounce; the timer must preserve the pending refit instead of reflowing while typing.
    r = reduceTerminalFrameHeightRefit(r.state, { type: 'keyboard-visibility', visible: true })
    const committed = reduceTerminalFrameHeightRefit(r.state, { type: 'refit-committed' })
    expect(committed.shouldRefit).toBe(false)
    expect(committed.state.pending).toBe(true)

    const rescheduled = reduceTerminalFrameHeightRefit(committed.state, {
      type: 'keyboard-visibility',
      visible: false
    })
    expect(rescheduled.shouldRefit).toBe(true)
    const ran = reduceTerminalFrameHeightRefit(rescheduled.state, { type: 'refit-committed' })
    expect(ran.shouldRefit).toBe(true)
    expect(ran.state.pending).toBe(false)
  })

  it('falls back to legacy resubscribe when an older desktop lacks updateViewport', () => {
    const unsupported = {
      id: 'old-host',
      ok: false,
      error: { code: 'method_not_found', message: 'Unknown method: terminal.updateViewport' },
      _meta: { runtimeId: 'runtime' }
    } satisfies RpcResponse
    expect(terminalViewportUpdate.interpret(unsupported)).toBe(null)
    expect(
      resolveTerminalUpdateViewportCapability({
        ...unsupported,
        error: { code: 'temporary_failure', message: 'retryable' }
      })
    ).toBe('unknown')
    expect(resolveTerminalUpdateViewportCapability(unsupported)).toBe('unsupported')
  })

  it('only treats updateViewport as applied when the runtime updated the subscriber', () => {
    const okUpdated = {
      id: '1',
      ok: true,
      result: { updated: true, applied: true },
      _meta: { runtimeId: 'runtime' }
    } satisfies RpcResponse
    const okRecordedButNotApplied = {
      id: '1b',
      ok: true,
      result: { updated: true, applied: false },
      _meta: { runtimeId: 'runtime' }
    } satisfies RpcResponse
    const okNotUpdated = {
      id: '2',
      ok: true,
      result: { updated: false, applied: false },
      _meta: { runtimeId: 'runtime' }
    } satisfies RpcResponse
    const failed = {
      id: '3',
      ok: false,
      error: { code: 'missing', message: 'missing subscriber' },
      _meta: { runtimeId: 'runtime' }
    } satisfies RpcResponse

    expect(terminalViewportUpdate.interpret(okUpdated)).toEqual({ updated: true, applied: true })
    expect(terminalViewportUpdate.interpret(okRecordedButNotApplied)).toEqual({
      updated: true,
      applied: false
    })
    expect(terminalViewportUpdate.interpret(okNotUpdated)).toEqual({
      updated: false,
      applied: false
    })
    expect(terminalViewportUpdate.interpret(failed)).toBe(null)
  })

  it('rejects stale async refits when the active terminal, ref, or run changes', () => {
    const expectedRef = { resetZoom: () => {} }
    const current = {
      activeHandle: 'term-1',
      expectedHandle: 'term-1',
      currentRef: expectedRef,
      expectedRef,
      nativeChatCovered: false,
      disposed: false,
      runSeq: 2,
      currentRunSeq: 2
    }

    expect(isTerminalViewportRefitTargetCurrent(current)).toBe(true)
    expect(isTerminalViewportRefitTargetCurrent({ ...current, activeHandle: 'term-2' })).toBe(false)
    expect(
      isTerminalViewportRefitTargetCurrent({ ...current, currentRef: { resetZoom: () => {} } })
    ).toBe(false)
    expect(isTerminalViewportRefitTargetCurrent({ ...current, currentRunSeq: 3 })).toBe(false)
    expect(isTerminalViewportRefitTargetCurrent({ ...current, disposed: true })).toBe(false)
    expect(isTerminalViewportRefitTargetCurrent({ ...current, nativeChatCovered: true })).toBe(
      false
    )
  })
})
