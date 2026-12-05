import { describe, expect, it, vi } from 'vitest'
import { act, create as createRenderer, type ReactTestRenderer } from 'react-test-renderer'
import { createElement } from 'react'

vi.mock('react-native', () => ({
  StyleSheet: { create: (styles: unknown) => styles, hairlineWidth: 1 },
  View: 'View'
}))

import { HarnessIcon, MachineLineIcon, OpenCodeLogo } from './machine-page-icons'

// Each icon renders one Svg at its root, so the root JSON carries the props under test.
function svgProps(element: ReturnType<typeof createElement>) {
  let renderer!: ReactTestRenderer
  act(() => {
    renderer = createRenderer(element)
  })
  const root = renderer.toJSON()
  renderer.unmount()
  if (root === null || Array.isArray(root) || typeof root === 'string' || root.type !== 'Svg') {
    throw new Error('expected an Svg root')
  }
  return root.props
}

describe('OpenCodeLogo', () => {
  it('draws the official mark at its whole-pixel 4:5 sizes, unmodified', () => {
    expect(svgProps(createElement(OpenCodeLogo, { size: 16 }))).toMatchObject({
      width: 16,
      height: 20,
      viewBox: '0 0 240 300'
    })
    expect(svgProps(createElement(OpenCodeLogo, { size: 32 }))).toMatchObject({
      width: 32,
      height: 40
    })
    const props = svgProps(createElement(OpenCodeLogo, { size: 16 }))
    expect(props).not.toHaveProperty('stroke')
    expect(props).not.toHaveProperty('color')
  })
})

describe('MachineLineIcon and HarnessIcon', () => {
  it('draws line icons at 1.5 stroke in the given colour', () => {
    expect(
      svgProps(createElement(MachineLineIcon, { name: 'plus', size: 22, color: '#e0e0e0' }))
    ).toMatchObject({ stroke: '#e0e0e0', strokeWidth: 1.5, width: 22 })
  })

  it('uses the OpenCode mark for opencode and a neutral mark for an unknown harness', () => {
    expect(
      svgProps(createElement(HarnessIcon, { harness: 'opencode', size: 16, color: '#fff' }))
    ).toHaveProperty('viewBox', '0 0 240 300')
    expect(
      svgProps(createElement(HarnessIcon, { harness: 'unknown-x', size: 16, color: '#fff' }))
    ).toMatchObject({
      viewBox: '0 0 24 24',
      stroke: '#fff'
    })
  })
})
