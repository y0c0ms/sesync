import { getRepoMainWorktreeId } from '../../../src/shared/worktree/id'
import { folderLabel } from './machine-folder-label'
import type { MachineCatalogRow, MachineRepoRow } from './machine-page-reply-schema'

export type FolderChoice = {
  repoId: string
  /** The worktree id the host starts agents in; a conversation in the folder or its main worktree. */
  worktreeId: string
  path: string
  label: string
  /** Epoch milliseconds of the newest conversation in the folder; 0 for a project with none. */
  lastActivityAt: number
}

// Projects from repo.list, plus any folder a conversation runs in that repo.list did not name; newest folders first.
// A project's worktree id is the newest conversation in its own directory, else its main worktree; both are selectors the host starts agents in.
export function folderChoices(
  repos: readonly MachineRepoRow[],
  rows: readonly MachineCatalogRow[]
): FolderChoice[] {
  const byRepo = new Map<string, FolderChoice>()
  for (const repo of repos) {
    byRepo.set(repo.id, {
      repoId: repo.id,
      worktreeId: getRepoMainWorktreeId(repo),
      path: repo.path,
      label: repo.displayName || folderLabel(repo.path),
      lastActivityAt: 0
    })
  }
  const worktreeActivity = new Map<string, number>()
  for (const row of rows) {
    if (row.path === '') {
      continue
    }
    const existing = byRepo.get(row.repoId)
    const activity = row.lastActivityAt ?? 0
    if (existing) {
      existing.lastActivityAt = Math.max(existing.lastActivityAt, activity)
      if (existing.path === row.path && activity >= (worktreeActivity.get(row.repoId) ?? -1)) {
        existing.worktreeId = row.worktreeId
        worktreeActivity.set(row.repoId, activity)
      }
      continue
    }
    byRepo.set(row.repoId, {
      repoId: row.repoId,
      worktreeId: row.worktreeId,
      path: row.path,
      label: folderLabel(row.path),
      lastActivityAt: activity
    })
    worktreeActivity.set(row.repoId, activity)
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
