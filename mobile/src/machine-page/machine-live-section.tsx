import { useState } from 'react'
import { Pressable, Text, View } from 'react-native'
import { colors } from '../theme/mobile-theme'
import { AgentStateMark } from './machine-agent-state'
import { harnessLabel } from './machine-harness-label'
import { HarnessIcon, MachineLineIcon } from './machine-page-icons'
import { machinePageStyles as styles } from './machine-page-styles'
import type { LiveAgentPane, LivePanes, LiveShellPane } from './machine-live-panes'
import type { MachinePollState } from './use-machine-poll'

export type LivePaneTarget = { worktreeId: string; handle: string }

type LiveSectionStatus = MachinePollState<unknown>['status']

export function MachineLiveSection({
  status,
  panes,
  errorMessage,
  paneError,
  onOpenPane,
  onRetry
}: {
  status: LiveSectionStatus
  panes: LivePanes | null
  errorMessage: string | null
  paneError: string | null
  onOpenPane: (target: LivePaneTarget) => void
  onRetry: () => void
}) {
  const [shellsOpen, setShellsOpen] = useState(false)
  const agentCount = panes?.agents.length ?? 0
  const shellCount = panes?.shells.length ?? 0
  return (
    <View>
      <View style={styles.sectionHeading}>
        <Text style={styles.sectionTitle}>Live on herdr</Text>
        {panes ? (
          <Text style={styles.sectionMeta}>
            {shellCount > 0
              ? `${agentCount} agents · ${shellCount} shells`
              : `${agentCount} agents`}
          </Text>
        ) : null}
      </View>
      {status === 'error' ? (
        <View>
          <Text style={styles.errorText}>{errorMessage ?? 'Could not read this machine.'}</Text>
          <Pressable
            accessibilityRole="button"
            accessibilityLabel="Try again"
            onPress={onRetry}
            style={styles.row}
          >
            <Text style={styles.rowTitle}>Try again</Text>
          </Pressable>
        </View>
      ) : null}
      {panes === null && status === 'loading' ? (
        <Text style={styles.notice}>Loading the machine’s panes…</Text>
      ) : null}
      {panes === null && status === 'offline' ? (
        <Text style={styles.notice}>Offline. Live panes appear when the machine reconnects.</Text>
      ) : null}
      {paneError ? <Text style={styles.errorText}>{paneError}</Text> : null}
      {panes?.agents.map((pane) => (
        <AgentRow key={pane.handle} pane={pane} onOpen={onOpenPane} />
      ))}
      {panes && status === 'ready' && panes.agents.length === 0 ? (
        <Text style={styles.notice}>No agents are running on this machine.</Text>
      ) : null}
      {panes && shellCount > 0 ? (
        <ShellsRow
          shells={panes.shells}
          expanded={shellsOpen}
          onToggle={() => setShellsOpen((open) => !open)}
          onOpen={onOpenPane}
        />
      ) : null}
    </View>
  )
}

function AgentRow({
  pane,
  onOpen
}: {
  pane: LiveAgentPane
  onOpen: (target: LivePaneTarget) => void
}) {
  return (
    <Pressable
      accessibilityRole="button"
      accessibilityLabel={`Open ${pane.title}`}
      onPress={() => onOpen({ worktreeId: pane.worktreeId, handle: pane.handle })}
      style={styles.row}
    >
      <View style={styles.avatar}>
        <HarnessIcon harness={pane.harness} size={16} color={colors.textPrimary} />
      </View>
      <View style={styles.rowText}>
        <Text style={styles.rowTitle} numberOfLines={1}>
          {pane.title}
        </Text>
        <Text style={styles.rowDetail} numberOfLines={1}>
          {`${harnessLabel(pane.harness)} · ${pane.folder}`}
        </Text>
      </View>
      <AgentStateMark state={pane.state} />
    </Pressable>
  )
}

function ShellsRow({
  shells,
  expanded,
  onToggle,
  onOpen
}: {
  shells: LiveShellPane[]
  expanded: boolean
  onToggle: () => void
  onOpen: (target: LivePaneTarget) => void
}) {
  return (
    <View>
      <Pressable
        accessibilityRole="button"
        accessibilityLabel={`${shells.length} ${shells.length === 1 ? 'shell' : 'shells'}`}
        accessibilityState={{ expanded }}
        onPress={onToggle}
        style={styles.row}
      >
        <View style={styles.avatar}>
          <MachineLineIcon name="shell" size={16} color={colors.textMuted} />
        </View>
        <Text style={[styles.rowText, styles.rowDetail]}>
          {`${shells.length} ${shells.length === 1 ? 'shell' : 'shells'}`}
        </Text>
        <View style={expanded ? { transform: [{ rotate: '90deg' }] } : null}>
          <MachineLineIcon name="chevron" size={16} color={colors.textMuted} />
        </View>
      </Pressable>
      {expanded
        ? shells.map((shell) => (
            <Pressable
              key={shell.handle}
              accessibilityRole="button"
              accessibilityLabel={`Open shell in ${shell.folder}`}
              onPress={() => onOpen({ worktreeId: shell.worktreeId, handle: shell.handle })}
              style={styles.row}
            >
              <View style={styles.avatar} />
              <View style={styles.rowText}>
                <Text style={styles.rowTitle} numberOfLines={1}>
                  {shell.folder}
                </Text>
                <Text style={styles.rowDetail} numberOfLines={1}>
                  {shell.title}
                </Text>
              </View>
            </Pressable>
          ))
        : null}
    </View>
  )
}
