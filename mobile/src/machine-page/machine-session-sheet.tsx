import { Pressable, Text } from 'react-native'
import { harnessLabel } from './machine-harness-label'
import type { HistorySession } from './machine-history'
import { machinePageStyles as styles } from './machine-page-styles'
import { MachineSheet } from './machine-sheet-frame'

export function MachineSessionSheet({
  session,
  busy,
  actionError,
  onResume,
  onRead,
  onClose
}: {
  session: HistorySession | null
  busy: boolean
  actionError: string | null
  onResume: (session: HistorySession) => void
  onRead: (session: HistorySession) => void
  onClose: () => void
}) {
  const resumeLabel = busy ? 'Resuming…' : 'Resume in a new herdr pane'
  return (
    <MachineSheet visible={session !== null} onClose={onClose}>
      {session ? (
        <>
          <Text style={styles.sheetTitle}>{session.title}</Text>
          <Text style={styles.sheetSubtitle}>
            {`${harnessLabel(session.harness)} · ${session.folderPath}`}
          </Text>
          {actionError ? <Text style={styles.errorText}>{actionError}</Text> : null}
          <Pressable
            accessibilityRole="button"
            accessibilityLabel={resumeLabel}
            disabled={busy}
            onPress={() => onResume(session)}
            style={[styles.primaryButton, busy && styles.disabled]}
          >
            <Text style={styles.primaryButtonText}>{resumeLabel}</Text>
          </Pressable>
          <Pressable
            accessibilityRole="button"
            accessibilityLabel="Read it (no resume)"
            onPress={() => onRead(session)}
            style={styles.secondaryButton}
          >
            <Text style={styles.secondaryButtonText}>Read it (no resume)</Text>
          </Pressable>
          <Pressable
            accessibilityRole="button"
            accessibilityLabel="Cancel"
            onPress={onClose}
            style={styles.secondaryButton}
          >
            <Text style={styles.secondaryButtonText}>Cancel</Text>
          </Pressable>
        </>
      ) : null}
    </MachineSheet>
  )
}
