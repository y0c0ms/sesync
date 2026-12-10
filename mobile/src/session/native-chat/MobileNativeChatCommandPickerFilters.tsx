import {
  Image,
  Pressable,
  ScrollView,
  StyleSheet,
  Text,
  TextInput,
  View,
  type ImageSourcePropType
} from 'react-native'
import { AgentLetterIcon } from '../../components/MobileAgentIcon'
import { ClaudeIcon, OpenAIIcon, OpenCodeIcon } from '../../components/AgentIcons'
import { MOBILE_AGENT_ICON_ASSETS } from '../../components/mobile-agent-icon-assets'
import { colors, spacing, typography } from '../../theme/mobile-theme'
import { providerIconKind } from './mobile-native-chat-provider-icon'

const CHIP_ICON_SIZE = 14

function ProviderIcon({ provider }: { provider: string }): React.JSX.Element {
  switch (providerIconKind(provider)) {
    case 'claude':
      return <ClaudeIcon size={CHIP_ICON_SIZE} />
    case 'openai':
      return <OpenAIIcon size={CHIP_ICON_SIZE} />
    case 'opencode':
      return <OpenCodeIcon size={CHIP_ICON_SIZE} />
    case 'antigravity':
      return <BundledProviderIcon source={MOBILE_AGENT_ICON_ASSETS.antigravity} />
    case 'gemini':
      return <BundledProviderIcon source={MOBILE_AGENT_ICON_ASSETS.gemini} />
    case 'letter':
      return <AgentLetterIcon letter={provider.charAt(0).toUpperCase()} size={CHIP_ICON_SIZE} />
  }
}

function BundledProviderIcon({
  source
}: {
  source: ImageSourcePropType | undefined
}): React.JSX.Element | null {
  if (!source) {
    return null
  }
  return (
    <Image
      source={source}
      style={{ width: CHIP_ICON_SIZE, height: CHIP_ICON_SIZE, borderRadius: 2 }}
    />
  )
}

/**
 * The search field and the provider chips above a picker's choices. A chip tap toggles that provider in `selected`;
 * the sheet filters the choices with the same query and selection.
 */
export function MobileNativeChatCommandPickerFilters({
  query,
  onQueryChange,
  showSearch,
  providers,
  selected,
  onToggleProvider
}: {
  query: string
  onQueryChange: (query: string) => void
  showSearch: boolean
  providers: readonly string[]
  selected: readonly string[]
  onToggleProvider: (provider: string) => void
}): React.JSX.Element | null {
  if (!showSearch && providers.length < 2) {
    return null
  }
  return (
    <View style={styles.container}>
      {showSearch ? (
        <TextInput
          style={styles.search}
          value={query}
          onChangeText={onQueryChange}
          placeholder="Search models"
          placeholderTextColor={colors.textMuted}
          autoCapitalize="none"
          autoCorrect={false}
          clearButtonMode="while-editing"
          accessibilityLabel="Search models"
        />
      ) : null}
      {providers.length >= 2 ? (
        <ScrollView
          horizontal
          showsHorizontalScrollIndicator={false}
          contentContainerStyle={styles.chips}
        >
          {providers.map((provider) => {
            const isSelected = selected.includes(provider)
            return (
              <Pressable
                key={provider}
                accessibilityRole="button"
                accessibilityState={{ selected: isSelected }}
                onPress={() => onToggleProvider(provider)}
                style={[styles.chip, isSelected && styles.chipSelected]}
              >
                <ProviderIcon provider={provider} />
                <Text style={[styles.chipText, isSelected && styles.chipTextSelected]}>
                  {provider}
                </Text>
              </Pressable>
            )
          })}
        </ScrollView>
      ) : null}
    </View>
  )
}

const styles = StyleSheet.create({
  container: {
    gap: spacing.sm,
    paddingBottom: spacing.sm
  },
  search: {
    backgroundColor: colors.bgRaised,
    borderRadius: 10,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: colors.borderSubtle,
    paddingHorizontal: spacing.md,
    paddingVertical: spacing.sm,
    fontSize: typography.bodySize,
    color: colors.textPrimary
  },
  chips: {
    gap: spacing.sm,
    paddingHorizontal: spacing.xs
  },
  chip: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: spacing.xs,
    borderRadius: 999,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: colors.borderSubtle,
    backgroundColor: colors.bgRaised,
    paddingHorizontal: spacing.md,
    paddingVertical: spacing.xs
  },
  chipSelected: {
    borderColor: colors.accentBlue,
    backgroundColor: colors.skillTokenSurface
  },
  chipText: {
    fontSize: typography.metaSize,
    color: colors.textSecondary
  },
  chipTextSelected: {
    color: colors.textPrimary
  }
})
