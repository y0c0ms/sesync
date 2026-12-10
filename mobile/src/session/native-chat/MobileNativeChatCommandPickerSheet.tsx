import { useEffect, useMemo, useState } from 'react'
import { StyleSheet, Text } from 'react-native'
import { ActionSheetModal } from '../../components/ActionSheetModal'
import { colors, spacing, typography } from '../../theme/mobile-theme'
import { MobileNativeChatCommandPickerFilters } from './MobileNativeChatCommandPickerFilters'
import type { MobileNativeChatCommandPickerController } from './use-mobile-native-chat-command-picker'
import {
  commandPickerProviders,
  commandPickerSheet,
  filterCommandPickerItems,
  toggleCommandPickerProvider
} from './mobile-native-chat-command-picker'

// A picker with more choices than this gets the search field.
const SEARCH_MIN_ITEMS = 10

/**
 * The native picker for a bare command (`/model`): its choices in a bottom sheet; a choice sends its command.
 * A ready picker with several providers gets a search field and provider chips above its choices.
 */
export function MobileNativeChatCommandPickerSheet({
  picker
}: {
  picker: MobileNativeChatCommandPickerController
}): React.JSX.Element {
  const [query, setQuery] = useState('')
  const [selectedProviders, setSelectedProviders] = useState<string[]>([])
  const pickerStatus = picker.picker?.status
  // Every open starts from loading, so the search and chips start empty for each open.
  useEffect(() => {
    if (pickerStatus === 'loading') {
      setQuery('')
      setSelectedProviders([])
    }
  }, [pickerStatus])

  const readyItems = picker.picker?.status === 'ready' ? picker.picker.choices.items : null
  const providers = useMemo(() => commandPickerProviders(readyItems ?? []), [readyItems])
  const filter = { query, providers: selectedProviders }
  const sheet = commandPickerSheet(picker.picker, picker.choose, filter)
  const showSearch = readyItems !== null && readyItems.length > SEARCH_MIN_ITEMS
  const noMatch =
    readyItems !== null &&
    readyItems.length > 0 &&
    filterCommandPickerItems(readyItems, filter).length === 0

  return (
    <ActionSheetModal
      visible={picker.picker !== null}
      title={sheet.title}
      message={sheet.message}
      actions={sheet.actions}
      onClose={picker.close}
    >
      {readyItems !== null ? (
        <>
          <MobileNativeChatCommandPickerFilters
            query={query}
            onQueryChange={setQuery}
            showSearch={showSearch}
            providers={providers}
            selected={selectedProviders}
            onToggleProvider={(provider) =>
              setSelectedProviders((current) => toggleCommandPickerProvider(current, provider))
            }
          />
          {noMatch ? <Text style={styles.noMatch}>No model matches.</Text> : null}
        </>
      ) : null}
    </ActionSheetModal>
  )
}

const styles = StyleSheet.create({
  noMatch: {
    fontSize: typography.metaSize,
    color: colors.textMuted,
    paddingHorizontal: spacing.xs,
    paddingBottom: spacing.sm
  }
})
