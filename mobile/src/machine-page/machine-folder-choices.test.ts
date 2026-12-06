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
  it('starts every folder in its repo path, so a start opens a fresh session', () => {
    const choices = folderChoices(repos, [
      row('repo-gamma', '/home/u/src/gamma', 900),
      row('repo-alpha', '/home/u/elsewhere', 100)
    ])
    expect(choices.map((choice) => [choice.label, choice.worktreeId])).toEqual([
      ['gamma', 'repo-gamma::/home/u/src/gamma'],
      ['alpha', 'repo-alpha::/home/u/projects/alpha'],
      ['beta', 'repo-beta::/home/u/projects/beta']
    ])
  })

  it('does not start in the newest conversation in a project directory', () => {
    const choices = folderChoices(repos, [
      { ...row('repo-beta', '/home/u/projects/beta', 300), worktreeId: 'repo-beta::conv-old' },
      { ...row('repo-beta', '/home/u/projects/beta', 500), worktreeId: 'repo-beta::conv-new' }
    ])
    expect(choices.find((choice) => choice.repoId === 'repo-beta')?.worktreeId).toBe(
      'repo-beta::/home/u/projects/beta'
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
