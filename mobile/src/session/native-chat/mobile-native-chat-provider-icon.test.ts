import { describe, expect, it } from 'vitest'
import { providerIconKind } from './mobile-native-chat-provider-icon'

describe('providerIconKind', () => {
  it('maps each known provider to its brand icon', () => {
    expect(providerIconKind('anthropic')).toBe('claude')
    expect(providerIconKind('opencode-go')).toBe('opencode')
    expect(providerIconKind('opencode')).toBe('opencode')
    expect(providerIconKind('openai')).toBe('openai')
    expect(providerIconKind('openai-codex')).toBe('openai')
    expect(providerIconKind('google-antigravity')).toBe('antigravity')
    expect(providerIconKind('google')).toBe('gemini')
    expect(providerIconKind('google-gemini-cli')).toBe('gemini')
    expect(providerIconKind('google-vertex')).toBe('gemini')
  })

  it('gives any other provider the neutral letter fallback', () => {
    expect(providerIconKind('llama-swap')).toBe('letter')
    expect(providerIconKind('constructor')).toBe('letter')
    expect(providerIconKind('')).toBe('letter')
  })
})
