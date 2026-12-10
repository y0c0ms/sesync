/** Which icon a model provider's filter chip shows. `letter` is the neutral fallback: the provider's first letter. */
export type ProviderIconKind =
  | 'claude'
  | 'openai'
  | 'opencode'
  | 'antigravity'
  | 'gemini'
  | 'letter'

const PROVIDER_ICON_KINDS = new Map<string, ProviderIconKind>([
  ['anthropic', 'claude'],
  ['opencode-go', 'opencode'],
  ['opencode', 'opencode'],
  ['openai', 'openai'],
  ['openai-codex', 'openai'],
  ['google-antigravity', 'antigravity'],
  ['google', 'gemini'],
  ['google-gemini-cli', 'gemini'],
  ['google-vertex', 'gemini']
])

export function providerIconKind(provider: string): ProviderIconKind {
  return PROVIDER_ICON_KINDS.get(provider) ?? 'letter'
}
