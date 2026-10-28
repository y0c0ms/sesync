import { useEffect, useMemo, useRef, useState } from 'react'
import type { RpcClient } from '../transport/rpc-client'
import {
  createUploadImageLoader,
  readUploadImageDataUri,
  type UploadImageLoader
} from './native-chat/mobile-native-chat-upload-image-loader'
import {
  uploadImagePathsToLoad,
  withLoadedUploadImages,
  withUploadMentionImages
} from './native-chat/mobile-native-chat-upload-mention'
import type { MobileNativeChatSession } from './use-mobile-native-chat-session'

const NO_LOADED_IMAGES: Record<string, string> = {}

// The journal names a phone upload by its host path; the phone shows the host's image there and loads each one once.
export function useMobileNativeChatUploadImages({
  client,
  worktreeId,
  enabled,
  session
}: {
  client: RpcClient | null
  worktreeId: string
  enabled: boolean
  session: MobileNativeChatSession
}): MobileNativeChatSession {
  const [loaded, setLoaded] = useState<Record<string, string>>(NO_LOADED_IMAGES)
  const loaderRef = useRef<UploadImageLoader | null>(null)
  useEffect(() => {
    if (!client) {
      return
    }
    const loader = createUploadImageLoader({
      read: (path) => readUploadImageDataUri(client, worktreeId, path),
      onLoaded: (path, dataUri) => setLoaded((previous) => ({ ...previous, [path]: dataUri }))
    })
    loaderRef.current = loader
    return () => {
      loader.dispose()
      loaderRef.current = null
    }
  }, [client, worktreeId])

  const mentioned = useMemo(() => session.messages.map(withUploadMentionImages), [session.messages])
  const pathsToLoad = useMemo(() => uploadImagePathsToLoad(mentioned), [mentioned])
  useEffect(() => {
    if (enabled) {
      loaderRef.current?.request(pathsToLoad)
    }
  }, [client, enabled, pathsToLoad])

  const messages = useMemo(
    () => mentioned.map((message) => withLoadedUploadImages(message, loaded)),
    [loaded, mentioned]
  )
  return useMemo(() => ({ ...session, messages }), [session, messages])
}
