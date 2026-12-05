import { createElement, type ReactNode } from 'react'
import {
  act,
  create as createRenderer,
  type ReactTestInstance,
  type ReactTestRenderer
} from 'react-test-renderer'

// Text content of every host Text node, in document order, joined with spaces.
export function textOf(renderer: ReactTestRenderer): string {
  return collectStrings(renderer.toJSON()).join(' ')
}

function collectStrings(node: ReturnType<ReactTestRenderer['toJSON']>): string[] {
  if (node === null) {
    return []
  }
  if (typeof node === 'string') {
    return [node]
  }
  if (Array.isArray(node)) {
    return node.flatMap(collectStrings)
  }
  return (node.children ?? []).flatMap((child) =>
    typeof child === 'string' ? [child] : collectStrings(child)
  )
}

// The one host element with this accessibility label; throws when it is missing or ambiguous.
export function findByLabel(renderer: ReactTestRenderer, label: string): ReactTestInstance {
  const matches = renderer.root.findAll(
    (node) => typeof node.type === 'string' && node.props.accessibilityLabel === label
  )
  if (matches.length !== 1) {
    throw new Error(`expected one element labelled "${label}", found ${matches.length}`)
  }
  const [match] = matches
  if (match === undefined) {
    throw new Error(`no element labelled "${label}"`)
  }
  return match
}

export function unmountAll(renderers: ReactTestRenderer[]): void {
  act(() => {
    for (const renderer of renderers.splice(0)) {
      renderer.unmount()
    }
  })
}

// Renders components and unmounts every one of them after each test through `unmount`.
export function trackRenderers(): {
  mount: <Props extends object>(
    component: (props: Props) => ReactNode,
    props: Props
  ) => ReactTestRenderer
  unmount: () => void
} {
  const renderers: ReactTestRenderer[] = []
  return {
    mount(component, props) {
      let renderer!: ReactTestRenderer
      act(() => {
        renderer = createRenderer(createElement(component, props))
      })
      renderers.push(renderer)
      return renderer
    },
    unmount() {
      unmountAll(renderers)
    }
  }
}
