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
  it('starts a project in its repo path, so a start opens a fresh session', () => {
    const choices = folderChoices(repos, [
      row('repo-gamma', '/home/u/src/gamma', 900),
      row('repo-alpha', '/home/u/elsewhere', 100)
    ])
    expect(choices.map((choice) => [choice.label, choice.worktreeId, choice.startsFresh])).toEqual([
      ['gamma', 'repo-gamma::c', false],
      ['alpha', 'repo-alpha::/home/u/projects/alpha', true],
      ['beta', 'repo-beta::/home/u/projects/beta', true]
    ])
  })

  it('starts a project in its repo path even when a conversation runs in its directory', () => {
    const choices = folderChoices(repos, [
      { ...row('repo-beta', '/home/u/projects/beta', 300), worktreeId: 'repo-beta::conv-old' },
      { ...row('repo-beta', '/home/u/projects/beta', 500), worktreeId: 'repo-beta::conv-new' }
    ])
    const beta = choices.find((choice) => choice.repoId === 'repo-beta')
    expect(beta).toMatchObject({
      worktreeId: 'repo-beta::/home/u/projects/beta',
      startsFresh: true,
      lastActivityAt: 500
    })
  })

  it('names a conversation-only folder by its newest conversation, which a start resumes', () => {
    const choices = folderChoices(repos, [
      { ...row('repo-gamma', '/home/u/src/gamma', 300), worktreeId: 'repo-gamma::conv-old' },
      { ...row('repo-gamma', '/home/u/src/gamma', 500), worktreeId: 'repo-gamma::conv-new' }
    ])
    expect(choices.find((choice) => choice.repoId === 'repo-gamma')).toMatchObject({
      worktreeId: 'repo-gamma::conv-new',
      path: '/home/u/src/gamma',
      startsFresh: false,
      lastActivityAt: 500
    })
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
