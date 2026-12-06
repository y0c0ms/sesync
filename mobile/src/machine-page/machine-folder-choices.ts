import { composeWorktreeId } from '../../../src/shared/worktree/id'
import { folderLabel } from './machine-folder-label'
import type { MachineCatalogRow, MachineRepoRow } from './machine-page-reply-schema'

export type FolderChoice = {
  repoId: string
  /**
   * The worktree id a start opens in. A project starts a fresh session at repoId::path; a folder that only
   * conversations run in has no project worktree, so it names its newest conversation and a start resumes it.
   */
  worktreeId: string
  path: string
  label: string
  /** False when the folder is only a conversation folder: starting in it resumes that conversation. */
  startsFresh: boolean
  /** Epoch milliseconds of the newest conversation in the folder; 0 for a project with none. */
  lastActivityAt: number
}

// Projects from repo.list, plus any folder a conversation runs in that repo.list did not name; newest folders first.
export function folderChoices(
  repos: readonly MachineRepoRow[],
  rows: readonly MachineCatalogRow[]
): FolderChoice[] {
  const byRepo = new Map<string, FolderChoice>()
  for (const repo of repos) {
    byRepo.set(repo.id, {
      repoId: repo.id,
      worktreeId: composeWorktreeId(repo.id, repo.path),
      path: repo.path,
      label: repo.displayName || folderLabel(repo.path),
      startsFresh: true,
      lastActivityAt: 0
    })
  }
  for (const row of rows) {
    if (row.path === '') {
      continue
    }
    const activity = row.lastActivityAt ?? 0
    const existing = byRepo.get(row.repoId)
    if (existing === undefined) {
      byRepo.set(row.repoId, {
        repoId: row.repoId,
        worktreeId: row.worktreeId,
        path: row.path,
        label: folderLabel(row.path),
        startsFresh: false,
        lastActivityAt: activity
      })
      continue
    }
    // A conversation-only folder names its newest conversation; a project always starts at its repo path.
    if (!existing.startsFresh && activity >= existing.lastActivityAt) {
      existing.worktreeId = row.worktreeId
      existing.path = row.path
      existing.label = folderLabel(row.path)
    }
    existing.lastActivityAt = Math.max(existing.lastActivityAt, activity)
  }
  return [...byRepo.values()].sort(
    (a, b) => b.lastActivityAt - a.lastActivityAt || a.label.localeCompare(b.label)
  )
}

// The typed field narrows the project list; it never names a path the host has not listed.
export function filterFolderChoices(
  choices: readonly FolderChoice[],
  typed: string
): FolderChoice[] {
  const needle = typed.trim().toLowerCase()
  if (needle === '') {
    return [...choices]
  }
  return choices.filter(
    (choice) =>
      choice.label.toLowerCase().includes(needle) || choice.path.toLowerCase().includes(needle)
  )
}
