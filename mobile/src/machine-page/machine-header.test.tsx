import { act } from 'react-test-renderer'
import { afterEach, describe, expect, it, vi } from 'vitest'

vi.mock('react-native', () => ({
  Pressable: 'Pressable',
  StyleSheet: { create: (styles: unknown) => styles, hairlineWidth: 1 },
  Text: 'Text',
  View: 'View'
}))

import { MachineHeader } from './machine-header'
import { findByLabel, textOf, trackRenderers } from './machine-page-test-tree'

const tree = trackRenderers()
afterEach(() => tree.unmount())

describe('MachineHeader', () => {
  it('shows the machine name and its one status line', () => {
    const renderer = tree.mount(MachineHeader, {
      machineName: 'yocomsMain',
      statusLine: 'online · herdr 6 agents · sesync synced 1m ago',
      onBack: () => {},
      onNewAgent: () => {}
    })
    expect(textOf(renderer)).toBe('yocomsMain online · herdr 6 agents · sesync synced 1m ago')
  })

  it('goes back and opens the new-agent sheet from its buttons', () => {
    const onBack = vi.fn()
    const onNewAgent = vi.fn()
    const renderer = tree.mount(MachineHeader, {
      machineName: 'yocomsMain',
      statusLine: 'offline',
      onBack,
      onNewAgent
    })
    act(() => findByLabel(renderer, 'Back to hosts').props.onPress())
    act(() => findByLabel(renderer, 'New agent').props.onPress())
    expect(onBack).toHaveBeenCalledOnce()
    expect(onNewAgent).toHaveBeenCalledOnce()
  })
})
