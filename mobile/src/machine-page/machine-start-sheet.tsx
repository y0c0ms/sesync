import { useState } from 'react'
import { Pressable, ScrollView, Text, TextInput, View } from 'react-native'
import { colors } from '../theme/mobile-theme'
import { filterFolderChoices, type FolderChoice } from './machine-folder-choices'
import { harnessLabel } from './machine-harness-label'
import { HarnessIcon } from './machine-page-icons'
import { machinePageStyles as styles } from './machine-page-styles'
import { START_HARNESSES, type StartAgentInput, type StartHarness } from './machine-start-plan'
import { MachineSheet } from './machine-sheet-frame'
import type { StartFolderChoicesState } from './use-start-folder-choices'

// Mounted per open, so the harness, folder and prompt start fresh each time.
export function MachineStartSheet({
  folders,
  busy,
  actionError,
  onStart,
  onClose
}: {
  folders: StartFolderChoicesState
  busy: boolean
  actionError: string | null
  onStart: (input: StartAgentInput) => void
  onClose: () => void
}) {
  const [harness, setHarness] = useState<StartHarness>('spidair')
  const [typed, setTyped] = useState('')
  const [prompt, setPrompt] = useState('')
  const [selected, setSelected] = useState<FolderChoice | null>(null)
  const matches = filterFolderChoices(folders.choices, typed)
  const canStart = selected !== null && !busy
  const startLabel = busy
    ? 'Starting…'
    : selected
      ? `Start ${harnessLabel(harness)} in ${selected.label}`
      : `Start ${harnessLabel(harness)}`

  return (
    <MachineSheet visible onClose={onClose}>
      <Text style={styles.sheetTitle}>New agent on this machine</Text>
      <Text style={styles.sheetSubtitle}>
        Opens a new herdr tab in the folder and starts the agent
      </Text>
      <Text style={styles.fieldLabel}>Harness</Text>
      <ScrollView horizontal showsHorizontalScrollIndicator={false}>
        <View style={[styles.chips, { flexDirection: 'row' }]}>
          {START_HARNESSES.map((option) => {
            const isSelected = option === harness
            return (
              <Pressable
                key={option}
                accessibilityRole="button"
                accessibilityLabel={harnessLabel(option)}
                accessibilityState={{ selected: isSelected }}
                onPress={() => setHarness(option)}
                style={[styles.chip, isSelected && styles.chipSelected]}
              >
                <HarnessIcon
                  harness={option}
                  size={16}
                  color={isSelected ? colors.textPrimary : colors.textMuted}
                />
                <Text style={[styles.chipText, isSelected && styles.chipTextSelected]}>
                  {harnessLabel(option)}
                </Text>
              </Pressable>
            )
          })}
        </View>
      </ScrollView>
      <Text style={styles.fieldLabel}>Folder</Text>
      <TextInput
        accessibilityLabel="Filter folders"
        placeholder="Filter folders"
        placeholderTextColor={colors.textMuted}
        value={typed}
        onChangeText={setTyped}
        autoCapitalize="none"
        autoCorrect={false}
        style={styles.searchInput}
      />
      <FolderList folders={folders} matches={matches} selected={selected} onSelect={setSelected} />
      {harness === 'shell' ? null : (
        <TextInput
          accessibilityLabel="First prompt"
          placeholder="First prompt (optional)"
          placeholderTextColor={colors.textMuted}
          value={prompt}
          onChangeText={setPrompt}
          style={styles.searchInput}
        />
      )}
      {actionError ? <Text style={styles.errorText}>{actionError}</Text> : null}
      <Pressable
        accessibilityRole="button"
        accessibilityLabel={startLabel}
        disabled={!canStart}
        onPress={() => {
          if (selected) {
            onStart({
              harness,
              folder: { worktreeId: selected.worktreeId, path: selected.path },
              prompt
            })
          }
        }}
        style={[styles.primaryButton, !canStart && styles.disabled]}
      >
        <Text style={styles.primaryButtonText}>{startLabel}</Text>
      </Pressable>
      <Pressable accessibilityRole="button" onPress={onClose} style={styles.secondaryButton}>
        <Text style={styles.secondaryButtonText}>Cancel</Text>
      </Pressable>
    </MachineSheet>
  )
}

function FolderList({
  folders,
  matches,
  selected,
  onSelect
}: {
  folders: StartFolderChoicesState
  matches: FolderChoice[]
  selected: FolderChoice | null
  onSelect: (choice: FolderChoice) => void
}) {
  if (folders.status === 'loading') {
    return <Text style={styles.notice}>Loading folders…</Text>
  }
  if (folders.status === 'offline') {
    return <Text style={styles.notice}>Offline. Folders need the machine to be connected.</Text>
  }
  if (folders.status === 'error') {
    return (
      <Text style={styles.errorText}>{folders.errorMessage ?? 'Could not read the folders.'}</Text>
    )
  }
  if (folders.choices.length === 0) {
    return <Text style={styles.notice}>No projects on this machine yet.</Text>
  }
  if (matches.length === 0) {
    return <Text style={styles.notice}>No folder matches.</Text>
  }
  return (
    <ScrollView style={styles.folderList}>
      {matches.map((choice) => {
        const isSelected = selected?.repoId === choice.repoId
        return (
          <Pressable
            key={choice.repoId}
            accessibilityRole="button"
            accessibilityLabel={choice.label}
            accessibilityState={{ selected: isSelected }}
            onPress={() => onSelect(choice)}
            style={[styles.folderRow, isSelected && styles.folderRowSelected]}
          >
            <View style={styles.stateRow}>
              <Text style={styles.rowTitle}>{choice.label}</Text>
              {choice.startsFresh ? null : <Text style={styles.stateText}>resume</Text>}
            </View>
            <Text style={styles.rowDetail} numberOfLines={1}>
              {choice.path}
            </Text>
          </Pressable>
        )
      })}
    </ScrollView>
  )
}
