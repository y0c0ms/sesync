import { createContext } from 'react'
import { routeNativeChatHref } from '../../../../src/shared/native-chat-href-routing'
import type { RpcClient } from '../../transport/rpc-client'
import { classifyMobileArtifact } from '../mobile-artifact-kind'
import { readHostImageDataUri } from './mobile-native-chat-upload-image-loader'

/** Where a chat row reads the host images its markdown names. Null: only web images can load. */
export type MobileNativeChatImageSource = { client: RpcClient; worktreeId: string }

export const MobileNativeChatImageSourceContext = createContext<MobileNativeChatImageSource | null>(
  null
)

// Rows unmount as the list scrolls; keep recent images so scrolling back does not read them again.
const MAX_CACHED = 24
const cache = new Map<string, Promise<string>>()
const clientKeys = new WeakMap<RpcClient, number>()
let nextClientKey = 0

/**
 * The URI an `![alt](href)` in an agent's reply draws from: a web URL as is, or a host image (absolute anywhere on
 * the host, or relative to the worktree) read through the bridge as a data URI. Rejects what is not an image.
 */
export function loadChatMarkdownImage(
  source: MobileNativeChatImageSource | null,
  href: string
): Promise<string> {
  const route = routeNativeChatHref(href)
  if (route.kind === 'web') {
    return Promise.resolve(route.url)
  }
  if (route.kind !== 'file' || classifyMobileArtifact(route.pathText) !== 'image') {
    return Promise.reject(new Error('Not an image'))
  }
  if (!source) {
    return Promise.reject(new Error('Not connected to the desktop'))
  }
  let clientKey = clientKeys.get(source.client)
  if (clientKey === undefined) {
    clientKey = nextClientKey++
    clientKeys.set(source.client, clientKey)
  }
  const key = `${clientKey}\0${source.worktreeId}\0${route.pathText}`
  const cached = cache.get(key)
  if (cached) {
    cache.delete(key)
    cache.set(key, cached)
    return cached
  }
  const read = readHostImageDataUri(source.client, source.worktreeId, route.pathText).then(
    (uri) => {
      if (!uri) {
        throw new Error('Not an image')
      }
      return uri
    }
  )
  // A failed read is not kept, so the row can try again when it mounts next.
  read.catch(() => cache.delete(key))
  cache.set(key, read)
  if (cache.size > MAX_CACHED) {
    cache.delete(cache.keys().next().value!)
  }
  return read
}
