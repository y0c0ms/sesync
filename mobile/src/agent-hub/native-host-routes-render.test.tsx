import { createElement, type ComponentType } from 'react'
import { act, create } from 'react-test-renderer'
import { describe, expect, it, vi } from 'vitest'

const router = vi.hoisted(() => ({ params: {} as Record<string, string> }))

vi.mock('expo-router', () => ({
  Redirect: (props: Record<string, unknown>) => createElement('Redirect', props),
  useLocalSearchParams: () => router.params
}))
vi.mock('../navigation/workspace-route', () => ({
  withWorkspaceRoute: <T,>(component: T) => component
}))
vi.mock('../navigation/workspace-execution-host', () => ({
  useWorkspaceExecutionHost: () => null,
  workspaceRouteParams: () => ({})
}))
vi.mock('../mobile-web-shell/MobileWebShellScreen', () => ({
  MobileWebShellScreen: () => createElement('WebShell')
}))
vi.mock('../mobile-web-shell/PageRouteUnavailableScreen', () => ({
  PageRouteUnavailableScreen: () => createElement('Unavailable')
}))
vi.mock('../accounts/MobileAccountsScreen', () => ({
  MobileAccountsScreen: (props: Record<string, unknown>) =>
    createElement('NativeAccounts', props)
}))
vi.mock('../files/MobileFileExplorerPanel', () => ({
  MobileFileExplorerPanel: (props: Record<string, unknown>) =>
    createElement('NativeFileExplorer', props)
}))
vi.mock('../files/MobileFilePreviewScreen', () => ({
  MobileFilePreviewScreen: (props: Record<string, unknown>) =>
    createElement('NativeFilePreview', props)
}))
vi.mock('../source-control/MobileSourceControlPanel', () => ({
  MobileSourceControlPanel: (props: Record<string, unknown>) =>
    createElement('NativeSourceControl', props)
}))

import MobileAccountsRoute from '../../app/h/[hostId]/accounts'
import MobileFileExplorerScreen from '../../app/h/[hostId]/files/[worktreeId]'
import MobileFilePreviewRoute from '../../app/h/[hostId]/files/preview/[worktreeId]'
import MobileSourceControlScreen from '../../app/h/[hostId]/source-control/[worktreeId]'
import HistoryRedirect from '../../app/h/[hostId]/history/[worktreeId]'
import PrRedirect from '../../app/h/[hostId]/pr/[worktreeId]'

// Render one route with the given expo-router params and return its root element (type and props).
function renderRoute(route: unknown, params: Record<string, string>) {
  router.params = params
  const Route = route as ComponentType
  let renderer: ReturnType<typeof create> | undefined
  act(() => {
    renderer = create(createElement(Route))
  })
  const json = renderer?.toJSON()
  renderer?.unmount()
  return json as { type: string; props: Record<string, unknown> } | null
}

describe('native host routes', () => {
  it('accounts renders the usage-only native screen', () => {
    const root = renderRoute(MobileAccountsRoute, { hostId: 'host-1' })
    expect(root?.type).toBe('NativeAccounts')
    expect(root?.props.readOnly).toBe(true)
  })

  it('files renders the native explorer, not the web shell', () => {
    const root = renderRoute(MobileFileExplorerScreen, {
      hostId: 'host-1',
      worktreeId: 'wt-1',
      name: 'Repo'
    })
    expect(root?.type).toBe('NativeFileExplorer')
    expect(root?.props).toMatchObject({ hostId: 'host-1', worktreeId: 'wt-1', name: 'Repo' })
  })

  it('file preview renders the native read-only preview for a project file', () => {
    const root = renderRoute(MobileFilePreviewRoute, {
      hostId: 'host-1',
      worktreeId: 'wt-1',
      relativePath: 'src/app.ts',
      source: 'worktree'
    })
    expect(root?.type).toBe('NativeFilePreview')
  })

  it('file preview refuses terminal artifacts (grant-backed previews are not served)', () => {
    const root = renderRoute(MobileFilePreviewRoute, {
      hostId: 'host-1',
      worktreeId: 'wt-1',
      source: 'terminalArtifact',
      absolutePath: '/tmp/out.json',
      grantId: 'grant-1'
    })
    expect(root?.type).toBe('Unavailable')
  })

  it('source control renders the native read-only panel on the requested tab', () => {
    const root = renderRoute(MobileSourceControlScreen, {
      hostId: 'host-1',
      worktreeId: 'wt-1',
      tab: 'history'
    })
    expect(root?.type).toBe('NativeSourceControl')
    expect(root?.props).toMatchObject({ readOnly: true, initialTab: 'history' })
  })

  it('legacy history and pr redirects land on native source control', () => {
    const history = renderRoute(HistoryRedirect, { hostId: 'host-1', worktreeId: 'wt-1' })
    const pr = renderRoute(PrRedirect, { hostId: 'host-1', worktreeId: 'wt-1' })
    expect(history?.type).toBe('Redirect')
    expect(pr?.type).toBe('Redirect')
    expect(JSON.stringify(history?.props)).toContain('"tab":"history"')
    expect(JSON.stringify(pr?.props)).toContain('"tab":"pr"')
  })
})
