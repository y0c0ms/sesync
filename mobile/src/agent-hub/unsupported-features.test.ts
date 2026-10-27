import { describe, expect, it } from 'vitest'
import {
  AGENT_HUB_FEATURE_IDS,
  AGENT_HUB_HIDE_UNSUPPORTED,
  AGENT_HUB_IMPLEMENTED_FEATURES,
  agentHubFeatureShown,
  type AgentHubFeatureId
} from './unsupported-features'

describe('agentHubFeatureShown', () => {
  it('hides every unsupported feature by default in this fork', () => {
    expect(AGENT_HUB_HIDE_UNSUPPORTED).toBe(true)
    expect(Object.keys(AGENT_HUB_IMPLEMENTED_FEATURES)).toHaveLength(0)
    for (const id of AGENT_HUB_FEATURE_IDS) {
      expect(agentHubFeatureShown(id)).toBe(false)
    }
  })

  it('shows every feature when the hide flag is off (upstream entry points)', () => {
    for (const id of AGENT_HUB_FEATURE_IDS) {
      expect(agentHubFeatureShown(id, { hide: false })).toBe(true)
    }
  })

  it('keeps a feature visible once the bridge serves it, and only that feature', () => {
    const implemented: Partial<Record<AgentHubFeatureId, true>> = { 'host.accounts': true }
    expect(agentHubFeatureShown('host.accounts', { implemented })).toBe(true)
    expect(agentHubFeatureShown('host.tasks', { implemented })).toBe(false)
  })

  it('does not treat a feature marked false as implemented', () => {
    const implemented = { 'tab.rename': false } as unknown as Partial<Record<AgentHubFeatureId, true>>
    expect(agentHubFeatureShown('tab.rename', { implemented })).toBe(false)
  })

  it('lists each feature id once', () => {
    expect(new Set(AGENT_HUB_FEATURE_IDS).size).toBe(AGENT_HUB_FEATURE_IDS.length)
  })
})
