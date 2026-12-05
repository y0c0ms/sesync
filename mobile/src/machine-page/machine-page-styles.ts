import { StyleSheet } from 'react-native'
import { colors } from '../theme/mobile-theme'

// Flat rows and hairlines only: no cards, no colour fills. Colour is reserved for errors.
export const machinePageStyles = StyleSheet.create({
  container: { flex: 1, backgroundColor: colors.bgBase },
  header: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 10,
    paddingHorizontal: 16,
    paddingVertical: 10,
    borderBottomWidth: StyleSheet.hairlineWidth,
    borderBottomColor: colors.borderSubtle
  },
  headerText: { flex: 1, minWidth: 0 },
  machineName: { color: colors.textPrimary, fontSize: 17, fontWeight: '600' },
  statusLine: {
    color: colors.textMuted,
    fontSize: 12,
    flexDirection: 'row',
    alignItems: 'center',
    gap: 5
  },
  iconButton: { padding: 6 },
  sectionHeading: {
    flexDirection: 'row',
    justifyContent: 'space-between',
    alignItems: 'baseline',
    paddingHorizontal: 16,
    paddingTop: 18,
    paddingBottom: 8
  },
  sectionTitle: {
    color: colors.textSecondary,
    fontSize: 11,
    letterSpacing: 0.8,
    textTransform: 'uppercase'
  },
  sectionMeta: { color: colors.textMuted, fontSize: 11 },
  row: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 10,
    paddingHorizontal: 16,
    paddingVertical: 11,
    borderBottomWidth: StyleSheet.hairlineWidth,
    borderBottomColor: colors.borderSubtle
  },
  rowText: { flex: 1, minWidth: 0 },
  rowTitle: { color: colors.textPrimary, fontSize: 15 },
  rowDetail: { color: colors.textMuted, fontSize: 12 },
  avatar: {
    width: 32,
    height: 36,
    alignItems: 'center',
    justifyContent: 'center'
  },
  stateText: { color: colors.textSecondary, fontSize: 12 },
  stateRow: { flexDirection: 'row', alignItems: 'center', gap: 6 },
  stateDot: { width: 6, height: 6, borderRadius: 3 },
  stateDotWorking: { backgroundColor: colors.textPrimary },
  stateDotWaiting: {
    width: 5,
    height: 5,
    borderRadius: 3,
    borderWidth: 1.5,
    borderColor: colors.textPrimary
  },
  stateDotIdle: { backgroundColor: colors.textMuted },
  chips: { gap: 6, paddingHorizontal: 12, paddingVertical: 4 },
  chip: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 6,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: colors.borderSubtle,
    borderRadius: 999,
    paddingHorizontal: 10,
    paddingVertical: 5
  },
  chipSelected: { borderColor: colors.textPrimary },
  chipText: { color: colors.textMuted, fontSize: 12 },
  chipTextSelected: { color: colors.textPrimary, fontWeight: '500' },
  chipCount: { color: colors.textMuted, fontSize: 12, opacity: 0.6 },
  search: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 8,
    marginHorizontal: 12,
    marginVertical: 6,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: colors.borderSubtle,
    borderRadius: 10,
    paddingHorizontal: 10,
    paddingVertical: 7
  },
  searchInput: { flex: 1, color: colors.textPrimary, fontSize: 14, padding: 0 },
  dayHeader: {
    color: colors.textMuted,
    fontSize: 12,
    paddingHorizontal: 16,
    paddingTop: 10,
    paddingBottom: 4
  },
  sessionRow: {
    paddingHorizontal: 16,
    paddingVertical: 9,
    borderBottomWidth: StyleSheet.hairlineWidth,
    borderBottomColor: colors.borderSubtle
  },
  sessionTitle: { color: colors.textPrimary, fontSize: 14 },
  sessionMeta: { color: colors.textMuted, fontSize: 12 },
  notice: { color: colors.textMuted, fontSize: 13, paddingHorizontal: 16, paddingVertical: 12 },
  errorText: { color: colors.statusRed, fontSize: 13, paddingHorizontal: 16, paddingVertical: 8 },
  backdrop: { flex: 1, backgroundColor: 'rgba(0, 0, 0, 0.5)' },
  sheet: {
    backgroundColor: colors.bgPanel,
    borderTopWidth: StyleSheet.hairlineWidth,
    borderTopColor: colors.borderSubtle,
    borderTopLeftRadius: 18,
    borderTopRightRadius: 18,
    paddingHorizontal: 16,
    paddingTop: 14,
    paddingBottom: 28,
    gap: 8
  },
  grab: {
    alignSelf: 'center',
    width: 40,
    height: 4,
    borderRadius: 2,
    backgroundColor: colors.borderSubtle,
    marginBottom: 6
  },
  sheetTitle: { color: colors.textPrimary, fontSize: 15, fontWeight: '600' },
  sheetSubtitle: { color: colors.textMuted, fontSize: 12, marginBottom: 6 },
  fieldLabel: {
    color: colors.textSecondary,
    fontSize: 11,
    letterSpacing: 0.6,
    textTransform: 'uppercase',
    marginTop: 6
  },
  folderList: {
    maxHeight: 180,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: colors.borderSubtle,
    borderRadius: 10
  },
  folderRow: {
    paddingHorizontal: 12,
    paddingVertical: 8,
    borderBottomWidth: StyleSheet.hairlineWidth,
    borderBottomColor: colors.borderSubtle
  },
  folderRowSelected: { backgroundColor: colors.bgRaised },
  primaryButton: {
    backgroundColor: colors.surfaceBright,
    borderRadius: 10,
    paddingVertical: 11,
    alignItems: 'center',
    marginTop: 8
  },
  primaryButtonText: { color: colors.bgBase, fontSize: 15, fontWeight: '600' },
  secondaryButton: {
    backgroundColor: colors.bgRaised,
    borderRadius: 10,
    paddingVertical: 11,
    alignItems: 'center'
  },
  secondaryButtonText: { color: colors.textPrimary, fontSize: 15, fontWeight: '500' },
  disabled: { opacity: 0.4 }
})
