import { describe, expect, it, vi } from 'vitest'
import { planStartAgent } from './machine-start-plan'

const FOLDER = { worktreeId: 'repo-1::/home/u/projects/alpha', path: '/home/u/projects/alpha' }

describe('planStartAgent', () => {
  it('starts a host agent kind in the folder with no typed lines', () => {
    expect(planStartAgent({ harness: 'opencode', folder: FOLDER, prompt: '' })).toEqual({
      ok: true,
      plan: {
        worktreeId: 'repo-1::/home/u/projects/alpha',
        agent: 'opencode',
        startupLines: [],
        promptLine: null
      }
    })
  })

  it('types spidair into a plain shell first, then holds the prompt for it to be ready', () => {
    expect(planStartAgent({ harness: 'spidair', folder: FOLDER, prompt: 'build it' })).toEqual({
      ok: true,
      plan: {
        worktreeId: 'repo-1::/home/u/projects/alpha',
        startupLines: ['spidair'],
        promptLine: 'build it'
      }
    })
  })

  it('opens a shell with nothing typed for the shell harness', () => {
    expect(planStartAgent({ harness: 'shell', folder: FOLDER, prompt: '' })).toEqual({
      ok: true,
      plan: { worktreeId: 'repo-1::/home/u/projects/alpha', startupLines: [], promptLine: null }
    })
  })

  it('refuses a folder with no repo id', () => {
    expect(
      planStartAgent({ harness: 'omp', folder: { ...FOLDER, worktreeId: '  ' }, prompt: '' })
    ).toEqual({ ok: false, error: 'Choose a folder on this machine.' })
  })

  it('refuses a relative folder path so the host never resolves it itself', () => {
    expect(
      planStartAgent({ harness: 'omp', folder: { ...FOLDER, path: 'projects/alpha' }, prompt: '' })
    ).toEqual({ ok: false, error: 'The folder path must be absolute.' })
  })

  it('accepts a Windows absolute folder path', () => {
    expect(
      planStartAgent({ harness: 'omp', folder: { ...FOLDER, path: 'C:\\work\\alpha' }, prompt: '' })
    ).toMatchObject({ ok: true })
  })

  it('refuses a first prompt for a shell', () => {
    expect(planStartAgent({ harness: 'shell', folder: FOLDER, prompt: 'ls' })).toEqual({
      ok: false,
      error: 'A shell takes no first prompt.'
    })
  })

  it('refuses a prompt with a line break or control character', () => {
    expect(planStartAgent({ harness: 'pi', folder: FOLDER, prompt: 'one\ntwo' })).toEqual({
      ok: false,
      error: 'The first prompt must be one line.'
    })
    expect(planStartAgent({ harness: 'pi', folder: FOLDER, prompt: 'a\u0007b' })).toEqual({
      ok: false,
      error: 'The first prompt must be one line.'
    })
  })

  it('refuses a prompt over the host limit', () => {
    expect(
      planStartAgent({ harness: 'pi', folder: FOLDER, prompt: 'x'.repeat(256 * 1024 + 1) })
    ).toEqual({ ok: false, error: 'The first prompt is too large.' })
  })
})

describe('planStartAgent on the phone runtime', () => {
  it('measures the prompt without a Node Buffer', () => {
    vi.stubGlobal('Buffer', undefined)
    try {
      expect(planStartAgent({ harness: 'pi', folder: FOLDER, prompt: 'héllo' })).toEqual({
        ok: true,
        plan: {
          worktreeId: 'repo-1::/home/u/projects/alpha',
          agent: 'pi',
          startupLines: [],
          promptLine: 'héllo'
        }
      })
    } finally {
      vi.unstubAllGlobals()
    }
  })
})
