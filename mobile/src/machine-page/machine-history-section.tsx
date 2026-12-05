import { Pressable, ScrollView, Text, TextInput, View } from 'react-native'
import { colors } from '../theme/mobile-theme'
import { harnessLabel } from './machine-harness-label'
import { HarnessIcon, MachineLineIcon } from './machine-page-icons'
import { machinePageStyles as styles } from './machine-page-styles'
import type { HarnessChip, HistoryListItem, HistorySession } from './machine-history'

export function MachineHistoryFilters({
  chips,
  selectedHarness,
  onSelectHarness,
  query,
  onQueryChange
}: {
  chips: HarnessChip[]
  selectedHarness: string | null
  onSelectHarness: (harness: string) => void
  query: string
  onQueryChange: (query: string) => void
}) {
  return (
    <View>
      <View style={styles.sectionHeading}>
        <Text style={styles.sectionTitle}>Not running</Text>
        <Text style={styles.sectionMeta}>sesync history</Text>
      </View>
      <ScrollView horizontal showsHorizontalScrollIndicator={false}>
        <View style={[styles.chips, { flexDirection: 'row' }]}>
          {chips.map((chip) => {
            const selected = chip.harness === selectedHarness
            return (
              <Pressable
                key={chip.harness}
                accessibilityRole="button"
                accessibilityState={{ selected }}
                accessibilityLabel={`${harnessLabel(chip.harness)}, ${chip.count} ${chip.count === 1 ? 'session' : 'sessions'}`}
                onPress={() => onSelectHarness(chip.harness)}
                style={[styles.chip, selected && styles.chipSelected]}
              >
                <HarnessIcon
                  harness={chip.harness}
                  size={16}
                  color={selected ? colors.textPrimary : colors.textMuted}
                />
                <Text style={[styles.chipText, selected && styles.chipTextSelected]}>
                  {harnessLabel(chip.harness)}
                </Text>
                <Text style={styles.chipCount}>{chip.count}</Text>
              </Pressable>
            )
          })}
        </View>
      </ScrollView>
      <View style={styles.search}>
        <MachineLineIcon name="search" size={16} color={colors.textMuted} />
        <TextInput
          accessibilityLabel="Search titles and folders"
          placeholder="Search titles and folders"
          placeholderTextColor={colors.textMuted}
          value={query}
          onChangeText={onQueryChange}
          autoCapitalize="none"
          autoCorrect={false}
          style={styles.searchInput}
        />
      </View>
    </View>
  )
}

export function MachineHistoryListItem({
  item,
  resumingWorktreeId,
  onOpen
}: {
  item: HistoryListItem
  resumingWorktreeId: string | null
  onOpen: (session: HistorySession) => void
}) {
  if (item.kind === 'day') {
    return <Text style={styles.dayHeader}>{item.label}</Text>
  }
  const { session } = item
  const resuming = resumingWorktreeId === session.worktreeId
  return (
    <Pressable
      accessibilityRole="button"
      accessibilityLabel={`${session.title}, ${session.folder}`}
      accessibilityState={{ busy: resuming }}
      disabled={resumingWorktreeId !== null}
      onPress={() => onOpen(session)}
      style={[styles.sessionRow, resumingWorktreeId !== null && !resuming && styles.disabled]}
    >
      <Text style={styles.sessionTitle} numberOfLines={1}>
        {session.title}
      </Text>
      <Text style={styles.sessionMeta} numberOfLines={1}>
        {resuming ? 'Resuming…' : `${session.folder} · ${clockLabel(session.updatedAt)}`}
      </Text>
    </Pressable>
  )
}

function clockLabel(updatedAt: number): string {
  if (updatedAt === 0) {
    return ''
  }
  return new Intl.DateTimeFormat('en-US', {
    hour: '2-digit',
    minute: '2-digit',
    hour12: false
  }).format(new Date(updatedAt))
}
