import {
  ActivityIndicator,
  Pressable,
  ScrollView,
  StyleSheet,
  Switch,
  Text,
  View
} from 'react-native'
import { useSafeAreaInsets } from 'react-native-safe-area-context'
import { ChevronLeft } from 'lucide-react-native'
import { colors, radii, spacing, typography } from '../theme/mobile-theme'
import type { HostProfile } from '../transport/types'
import {
  useMachinesSettings,
  type MachineLinkRow,
  type MachinesHostView,
  type MachinesPeer
} from '../machines/use-machines-settings'

export default function MachinesSettingsScreen({
  hosts,
  peers,
  focused,
  onBack
}: {
  hosts: readonly HostProfile[]
  peers: readonly MachinesPeer[]
  focused: boolean
  onBack: () => void
}): React.JSX.Element {
  const insets = useSafeAreaInsets()
  const { views, linkRow, toggle } = useMachinesSettings({ hosts, peers, focused })
  return (
    <View
      testID="machines-screen"
      style={[styles.container, { paddingTop: insets.top + spacing.sm }]}
    >
      <View style={styles.topRow}>
        <Pressable
          accessibilityRole="button"
          accessibilityLabel="Back"
          style={styles.backButton}
          onPress={onBack}
        >
          <ChevronLeft size={22} color={colors.textSecondary} />
        </Pressable>
        <Text style={styles.heading}>Machines</Text>
      </View>
      <ScrollView
        contentContainerStyle={{ paddingBottom: insets.bottom + spacing.xl }}
        showsVerticalScrollIndicator={false}
      >
        {views.length === 0 ? (
          <View style={styles.section}>
            <Text style={styles.emptyText}>Pair a machine to manage what it can see.</Text>
          </View>
        ) : null}
        {views.map((from) => (
          <VisibilitySection
            key={from.host.id}
            from={from}
            others={views.filter((view) => view.host.id !== from.host.id)}
            linkRow={linkRow}
            onToggle={(to, on) => void toggle(from, to, on)}
          />
        ))}
      </ScrollView>
    </View>
  )
}

function VisibilitySection({
  from,
  others,
  linkRow,
  onToggle
}: {
  from: MachinesHostView
  others: readonly MachinesHostView[]
  linkRow: (from: MachinesHostView, to: MachinesHostView) => MachineLinkRow
  onToggle: (to: MachinesHostView, on: boolean) => void
}): React.JSX.Element {
  return (
    <View>
      <Text style={[styles.groupHeading, styles.sectionGap]}>{`${from.host.name} can see`}</Text>
      <View style={[styles.section, !from.online && styles.disabled]}>
        <VisibilityBody from={from} others={others} linkRow={linkRow} onToggle={onToggle} />
      </View>
    </View>
  )
}

function VisibilityBody({
  from,
  others,
  linkRow,
  onToggle
}: {
  from: MachinesHostView
  others: readonly MachinesHostView[]
  linkRow: (from: MachinesHostView, to: MachinesHostView) => MachineLinkRow
  onToggle: (to: MachinesHostView, on: boolean) => void
}): React.JSX.Element {
  if (others.length === 0) {
    return (
      <Text style={styles.emptyText}>Pair another machine to choose what this one can see.</Text>
    )
  }
  if (!from.online) {
    return <Text style={styles.emptyText}>{`${from.host.name} is offline.`}</Text>
  }
  if (from.listing.kind === 'loading') {
    return (
      <View style={styles.loading}>
        <ActivityIndicator color={colors.textSecondary} />
      </View>
    )
  }
  if (from.listing.kind === 'unavailable') {
    return <Text style={styles.errorText}>{`Update sesync on ${from.host.name}.`}</Text>
  }
  if (from.listing.kind === 'failed') {
    return <Text style={styles.errorText}>{from.listing.message}</Text>
  }
  return (
    <>
      {others.map((to, index) => {
        const row = linkRow(from, to)
        const sublabel =
          row.note ?? (!to.online ? 'Offline' : to.name === null ? 'Name not known yet' : null)
        return (
          <View key={to.host.id}>
            {index > 0 ? <View style={styles.separator} /> : null}
            <View style={styles.row}>
              <View style={styles.rowContent}>
                <Text style={styles.rowLabel}>{to.host.name}</Text>
                {sublabel ? <Text style={styles.rowSublabel}>{sublabel}</Text> : null}
              </View>
              {row.pendingOn !== null ? <ActivityIndicator color={colors.textSecondary} /> : null}
              <Switch
                testID={`machine-link-${from.host.id}-${to.host.id}`}
                accessibilityLabel={`${from.host.name} can see ${to.host.name}`}
                value={row.pendingOn ?? row.state === 'on'}
                disabled={row.disabled}
                onValueChange={(on) => onToggle(to, on)}
                trackColor={{ false: colors.bgRaised, true: colors.textSecondary }}
                thumbColor={colors.textPrimary}
              />
            </View>
          </View>
        )
      })}
    </>
  )
}

const styles = StyleSheet.create({
  container: { flex: 1, backgroundColor: colors.bgBase, paddingHorizontal: spacing.lg },
  topRow: { flexDirection: 'row', alignItems: 'center', marginBottom: spacing.lg },
  backButton: {
    width: 36,
    height: 36,
    borderRadius: 18,
    alignItems: 'center',
    justifyContent: 'center',
    marginRight: spacing.sm
  },
  heading: { fontSize: 20, fontWeight: '700', color: colors.textPrimary },
  groupHeading: {
    fontSize: 11,
    fontWeight: '600',
    color: colors.textMuted,
    letterSpacing: 0.5,
    marginBottom: spacing.xs,
    paddingHorizontal: spacing.xs
  },
  sectionGap: { marginTop: spacing.lg },
  section: { backgroundColor: colors.bgPanel, borderRadius: radii.card, overflow: 'hidden' },
  disabled: { opacity: 0.5 },
  loading: { paddingVertical: spacing.lg, alignItems: 'center' },
  emptyText: {
    fontSize: typography.bodySize,
    color: colors.textSecondary,
    padding: spacing.md
  },
  errorText: {
    fontSize: typography.bodySize,
    color: colors.statusRed,
    padding: spacing.md
  },
  row: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: spacing.sm + 2,
    paddingVertical: spacing.md,
    paddingHorizontal: spacing.md + 2
  },
  rowContent: { flex: 1 },
  rowLabel: { fontSize: typography.bodySize, fontWeight: '500', color: colors.textPrimary },
  rowSublabel: {
    fontSize: typography.bodySize - 2,
    color: colors.textSecondary,
    marginTop: 2
  },
  separator: {
    height: StyleSheet.hairlineWidth,
    backgroundColor: colors.borderSubtle,
    marginHorizontal: spacing.md
  }
})
