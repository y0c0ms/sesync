import { useCallback, useState } from 'react'
import { FlatList, Pressable, Text, View } from 'react-native'
import { useRouter } from 'expo-router'
import { SafeAreaView } from 'react-native-safe-area-context'
import { useRouteHandoff } from '../navigation/route-handoff'
import { leaveHostRoute } from '../host-route-exit'
import { useForceReconnect, useHostClient } from '../transport/host-client-hooks'
import { useOpenMobileHostEdit } from '../transport/use-open-mobile-host-edit'
import { AuthFailedBanner } from '../components/AuthFailedBanner'
import { useHostDescriptor } from '../transport/host-descriptor-store'
import { useNow } from '../hooks/use-now'
import { MachineHeader } from './machine-header'
import { MachineHistoryFilters, MachineHistoryListItem } from './machine-history-section'
import { MachineLiveSection, type LivePaneTarget } from './machine-live-section'
import { machineStatusLine } from './machine-status-line'
import type { HistorySession } from './machine-history'
import { machinePageStyles as styles } from './machine-page-styles'
import type { StartAgentInput } from './machine-start-plan'
import { MachineSessionSheet } from './machine-session-sheet'
import { MachineStartSheet } from './machine-start-sheet'
import { useHerdrPanes } from './use-herdr-panes'
import { useOpenMachineRoute } from './use-open-machine-route'
import { useOpenPaneSession } from './use-open-pane-session'
import { useResumeSession } from './use-resume-session'
import { useSesyncHistory, type SesyncHistoryState } from './use-sesync-history'
import { useStartAgent } from './use-start-agent'
import { useStartFolderChoices } from './use-start-folder-choices'

// The machine page: what runs on this machine now, then its sessions that are not running.
export function MachinePageScreen({ hostId }: { hostId: string }) {
  const router = useRouteHandoff()
  const now = useNow(60_000)
  const { state: connState } = useHostClient(hostId)
  const machineName = useHostDescriptor(hostId)?.machineName ?? hostId
  const openMachineRoute = useOpenMachineRoute()
  const openPaneSession = useOpenPaneSession(hostId)
  const openHostEdit = useOpenMobileHostEdit()
  const forceReconnect = useForceReconnect()
  const expoRouter = useRouter()
  const live = useHerdrPanes(hostId)
  const [harness, setHarness] = useState<string | null>(null)
  const [query, setQuery] = useState('')
  const history = useSesyncHistory(hostId, harness, query)
  const start = useStartAgent(hostId)
  const resume = useResumeSession(hostId)
  const [startOpen, setStartOpen] = useState(false)
  const folders = useStartFolderChoices(hostId, startOpen)
  const [startError, setStartError] = useState<string | null>(null)
  const [sessionSheet, setSessionSheet] = useState<HistorySession | null>(null)
  const [sessionError, setSessionError] = useState<string | null>(null)
  const [paneError, setPaneError] = useState<string | null>(null)

  const statusLine = machineStatusLine({
    connState,
    agentCount: live.panes ? live.panes.agents.length : null,
    syncedAt: live.syncedAt,
    now
  })

  const openPane = useCallback(
    (target: LivePaneTarget) => {
      setPaneError(null)
      void openPaneSession(target.worktreeId, target.handle).then((result) => {
        if (!result.ok) {
          setPaneError(result.error)
        }
      })
    },
    [openPaneSession]
  )

  const refreshAll = useCallback(() => {
    live.refresh()
    history.refresh()
  }, [history, live])

  const startAgent = useCallback(
    async (input: StartAgentInput) => {
      setStartError(null)
      const result = await start.start(input)
      if (result.ok) {
        setStartOpen(false)
        refreshAll()
        const opened = await openPaneSession(input.folder.worktreeId, result.handle)
        if (!opened.ok) {
          setPaneError(opened.error)
        }
      } else {
        setStartError(result.error)
      }
    },
    [openPaneSession, refreshAll, start]
  )

  const resumeSession = useCallback(
    async (session: HistorySession) => {
      setSessionError(null)
      const result = await resume.resume(session)
      if (result.ok) {
        setSessionSheet(null)
        refreshAll()
        const opened = await openPaneSession(session.worktreeId, result.handle)
        if (!opened.ok) {
          setPaneError(opened.error)
        }
      } else {
        setSessionError(result.error)
      }
    },
    [openPaneSession, refreshAll, resume]
  )

  const readSession = useCallback(
    (session: HistorySession) => {
      setSessionSheet(null)
      openMachineRoute({
        name: '[hostId]/agent-history/[worktreeId]',
        params: { hostId, worktreeId: session.worktreeId }
      })
    },
    [hostId, openMachineRoute]
  )

  return (
    <View testID="e2e-host-list" style={styles.container}>
      <SafeAreaView edges={['top']}>
        <MachineHeader
          machineName={machineName}
          statusLine={statusLine}
          onBack={() => leaveHostRoute(router)}
          onNewAgent={() => {
            setStartError(null)
            setStartOpen(true)
          }}
        />
      </SafeAreaView>
      {connState === 'auth-failed' ? (
        <AuthFailedBanner
          canRetry={forceReconnect !== null}
          onRetry={() => {
            if (forceReconnect !== null) {
              void forceReconnect(hostId)
            }
          }}
          onRepair={() => expoRouter.push('/pair-scan')}
          onRemove={() => openHostEdit(hostId)}
        />
      ) : null}
      <FlatList
        data={history.items}
        keyExtractor={(item) => item.key}
        renderItem={({ item }) => <MachineHistoryListItem item={item} onOpen={setSessionSheet} />}
        ListHeaderComponent={
          <View>
            <MachineLiveSection
              status={live.status}
              panes={live.panes}
              errorMessage={live.errorMessage}
              paneError={paneError}
              onOpenPane={openPane}
              onRetry={live.refresh}
            />
            <MachineHistoryFilters
              chips={history.chips}
              selectedHarness={history.selectedHarness}
              onSelectHarness={setHarness}
              query={query}
              onQueryChange={setQuery}
            />
          </View>
        }
        ListEmptyComponent={<HistoryNotice history={history} onRetry={history.refresh} />}
      />
      {startOpen ? (
        <MachineStartSheet
          folders={folders}
          busy={start.busy}
          actionError={startError}
          onStart={startAgent}
          onClose={() => setStartOpen(false)}
        />
      ) : null}
      <MachineSessionSheet
        session={sessionSheet}
        busy={resume.busy}
        actionError={sessionError}
        onResume={resumeSession}
        onRead={readSession}
        onClose={() => setSessionSheet(null)}
      />
    </View>
  )
}

function HistoryNotice({ history, onRetry }: { history: SesyncHistoryState; onRetry: () => void }) {
  if (history.status === 'error') {
    return (
      <View>
        <Text style={styles.errorText}>
          {history.errorMessage ?? 'Could not read the history.'}
        </Text>
        <Pressable accessibilityRole="button" onPress={onRetry} style={styles.row}>
          <Text style={styles.rowTitle}>Try again</Text>
        </Pressable>
      </View>
    )
  }
  if (history.status === 'loading') {
    return <Text style={styles.notice}>Loading the history…</Text>
  }
  if (history.status === 'offline') {
    return <Text style={styles.notice}>Offline. History appears when the machine reconnects.</Text>
  }
  if (history.chips.length === 0) {
    return <Text style={styles.notice}>No sessions on this machine yet.</Text>
  }
  return (
    <Text style={styles.notice}>{history.sessions.length === 0 ? 'Nothing matches.' : ''}</Text>
  )
}
