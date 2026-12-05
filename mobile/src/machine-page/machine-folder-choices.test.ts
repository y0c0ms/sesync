import { describe, expect, it } from 'vitest'
import { filterFolderChoices, folderChoices } from './machine-folder-choices'
import type { MachineCatalogRow, MachineRepoRow } from './machine-page-reply-schema'

const repos: MachineRepoRow[] = [
  { id: 'repo-alpha', displayName: 'alpha', path: '/home/u/projects/alpha' },
  { id: 'repo-beta', displayName: 'beta', path: '/home/u/projects/beta' }
]

function row(repoId: string, path: string, lastActivityAt: number): MachineCatalogRow {
  return {
    worktreeId: `${repoId}::c`,
    repoId,
    path,
    displayName: 'c',
    isArchived: false,
    liveTerminalCount: 0,
    conversationAgent: 'omp',
    agents: [],
    lastActivityAt
  }
}

describe('folderChoices', () => {
  it('lists projects newest folder first and keeps a folder no project names', () => {
    const choices = folderChoices(repos, [
      row('repo-beta', '/home/u/projects/beta', 500),
      row('repo-gamma', '/home/u/src/gamma', 900)
    ])
    expect(choices.map((choice) => [choice.label, choice.lastActivityAt])).toEqual([
      ['gamma', 900],
      ['beta', 500],
      ['alpha', 0]
    ])
  })
})

describe('folderChoices worktree ids', () => {
  it('names a project by its main worktree id when no conversation runs in its directory', () => {
    const choices = folderChoices(repos, [
      row('repo-gamma', '/home/u/src/gamma', 900),
      row('repo-alpha', '/home/u/elsewhere', 100)
    ])
    expect(choices.map((choice) => [choice.label, choice.worktreeId])).toEqual([
      ['gamma', 'repo-gamma::c'],
      ['alpha', 'repo-alpha::/home/u/projects/alpha'],
      ['beta', 'repo-beta::/home/u/projects/beta']
    ])
  })

  it('names a project by the newest conversation in its own directory', () => {
    const choices = folderChoices(repos, [
      { ...row('repo-beta', '/home/u/projects/beta', 300), worktreeId: 'repo-beta::conv-old' },
      { ...row('repo-beta', '/home/u/projects/beta', 500), worktreeId: 'repo-beta::conv-new' }
    ])
    expect(choices.find((choice) => choice.repoId === 'repo-beta')?.worktreeId).toBe(
      'repo-beta::conv-new'
    )
  })
})

describe('filterFolderChoices', () => {
  it('matches the label or the path, case-insensitively', () => {
    const choices = folderChoices(repos, [])
    expect(filterFolderChoices(choices, 'ALPHA').map((choice) => choice.repoId)).toEqual([
      'repo-alpha'
    ])
    expect(filterFolderChoices(choices, 'projects/beta').map((choice) => choice.repoId)).toEqual([
      'repo-beta'
    ])
    expect(filterFolderChoices(choices, '  ')).toHaveLength(2)
  })
})
