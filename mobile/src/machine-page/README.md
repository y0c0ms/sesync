# Machine page

The host route (`/h/[hostId]`) shows one machine: what runs on it now, and the sessions that can be brought back. The design is `docs/design/machine-page-v3.html` (fake data; the behaviour and look are the spec).

## Sections

1. **Header**: back, the machine name, one status line (`online · herdr N agents · sesync synced Xm ago`), and `+`.
2. **Live on herdr** (`useHerdrPanes`): every pane that runs a conversation on the host, from `terminal.list` with each pane's state from `worktree.ps` agent rows. Agents sort working, waiting, idle; panes without an agent identity fold into one `N shells` row. Tapping a pane opens its session screen.
3. **Not running** (`useSesyncHistory`): conversations with no live pane (`worktree.ps`, `liveTerminalCount === 0`), newest first, grouped by local day, filtered by harness chip (counts over all not-running sessions) and a title or folder search. Tapping a session resumes it in a new herdr pane and opens that pane; the row shows `Resuming…` while the host creates it, and a failure (for example a harness that cannot be resumed) shows an error above the list.
4. **`+` sheet** (`useStartAgent`, `useStartFolderChoices`): harness, folder, optional first prompt. Folders are the host's projects (`repo.list`) and the folders of its conversations; the field filters that list. A project starts a fresh session in its repo path; a conversation-only folder is labelled `resume`, and starting in it resumes its newest conversation. A folder path cannot be typed in: the host only starts sessions in a project it lists.

## Host calls

| Action             | Call                                                                                                                                                                                                      |
| ------------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Live panes         | `terminal.list`, `worktree.ps` (agent states)                                                                                                                                                             |
| History            | `worktree.ps` (`conversationAgent` is the harness)                                                                                                                                                        |
| Folders            | `repo.list`, `worktree.ps`                                                                                                                                                                                |
| Start (agent kind) | `session.tabs.createTerminal` with the project's repo-path worktree id (`repoId::path`, a fresh session) and the harness; a conversation-only folder sends its newest conversation's id, which resumes it |
| Start (spidair)    | `session.tabs.createTerminal` with the same folder id and no agent, then `terminal.send` of `spidair`; a failed send opens the pane with the error as its warning                                         |
| First prompt       | `terminal.send` of the prompt after the start                                                                                                                                                             |
| Resume             | `session.tabs.createTerminal` with the conversation's worktree id and harness                                                                                                                             |
| Open pane          | `session.tabs.list` for the pane's tab, then the session route with its `paneKey` `tabId:leafId`; the native session selects that tab                                                                     |

## Known gaps

- Spidair resume needs the host to accept agent `spidair` (the app's agent list already does).
- History needs the host to send `conversationAgent` (or `harness`) on `worktree.ps` rows.
- A folder start's new pane may not match a conversation row until the agent writes its session, so it can stay out of the live list.
- The sesync bridge refuses `session.tabs.activate` and opens a new tab unfocused, so the phone selects the pane by its `paneKey` and never asks the host to activate it.
- Wide layouts no longer collapse the host sidebar: the page has no hide control.

## Code map

- `machine-page-operations.ts`, `machine-page-reply-schema.ts`: host reads, with per-row salvage.
- `machine-live-panes.ts`, `machine-history.ts`, `machine-folder-choices.ts`, `machine-start-plan.ts`, `machine-status-line.ts`: pure logic, unit tested.
- `use-machine-poll.ts`: connect, refresh and a 10 s poll; reports loading, ready, offline and error.
- `MachinePageScreen.tsx`: composes the sections and the start sheet; `MachinePageScreen.test.tsx` drives it against a fake host.
