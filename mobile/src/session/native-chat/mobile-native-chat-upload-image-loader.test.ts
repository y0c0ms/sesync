import { describe, expect, it } from 'vitest'
import { createUploadImageLoader } from './mobile-native-chat-upload-image-loader'

// Each read stays open until the test resolves it, so the order of reads and loads is observed, not timed.
function gatedReads() {
  const reads: string[] = []
  const gates = new Map<string, PromiseWithResolvers<string | null>>()
  const read = (path: string): Promise<string | null> => {
    reads.push(path)
    const gate = Promise.withResolvers<string | null>()
    gates.set(path, gate)
    return gate.promise
  }
  return { reads, gates, read }
}

describe('upload image loader', () => {
  it('reads each path once, one at a time, and reports the images it got', async () => {
    const { reads, gates, read } = gatedReads()
    const loaded: string[] = []
    const loader = createUploadImageLoader({
      read,
      onLoaded: (path, dataUri) => loaded.push(`${path}=${dataUri}`)
    })

    loader.request(['a', 'b'])
    loader.request(['a', 'c'])
    expect(reads).toEqual(['a'])

    gates.get('a')!.resolve('data:image/png;base64,A')
    await gates.get('a')!.promise
    expect(reads).toEqual(['a', 'b'])
    expect(loaded).toEqual(['a=data:image/png;base64,A'])

    gates.get('b')!.resolve(null)
    await gates.get('b')!.promise
    expect(reads).toEqual(['a', 'b', 'c'])
    expect(loaded).toEqual(['a=data:image/png;base64,A'])
  })

  it('does not retry a path whose read failed', async () => {
    const { reads, gates, read } = gatedReads()
    const loader = createUploadImageLoader({ read, onLoaded: () => {} })

    loader.request(['x'])
    gates.get('x')!.reject(new Error('binary_file'))
    await gates.get('x')!.promise.catch(() => {})
    loader.request(['x', 'y'])
    expect(reads).toEqual(['x', 'y'])
  })

  it('reads nothing and reports nothing once disposed', async () => {
    const { reads, gates, read } = gatedReads()
    const loaded: string[] = []
    const loader = createUploadImageLoader({
      read,
      onLoaded: (path) => loaded.push(path)
    })

    loader.request(['a', 'b'])
    loader.dispose()
    loader.request(['c'])
    gates.get('a')!.resolve('data:image/png;base64,A')
    await gates.get('a')!.promise
    expect(reads).toEqual(['a'])
    expect(loaded).toEqual([])
  })
})
