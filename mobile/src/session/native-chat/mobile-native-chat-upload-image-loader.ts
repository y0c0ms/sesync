import { buildImageDataUri } from '../../../../src/shared/image-data-uri'
import {
  fileTabImageRead,
  type MobileFileTabDocRpcSender
} from '../../files/mobile-file-tab-doc-operations'

/** A host image as a data URI: an absolute path anywhere on the host (a staged upload, a picture an agent made), or a
 *  path relative to the worktree. Null when the host sends no image; refusals throw. */
export async function readHostImageDataUri(
  client: MobileFileTabDocRpcSender,
  worktreeId: string,
  path: string
): Promise<string | null> {
  const reply = await fileTabImageRead.request(client, {
    worktree: `id:${worktreeId}`,
    relativePath: path
  })
  const result = fileTabImageRead.interpret(reply)
  return result.isImage ? buildImageDataUri(result.mimeType, result.content) : null
}

export type UploadImageLoader = {
  request: (paths: readonly string[]) => void
  dispose: () => void
}

// One read at a time keeps a long history from flooding the connection. Each path is attempted once per loader; a failed
// path keeps its placeholder chip rather than retrying on every render.
export function createUploadImageLoader({
  read,
  onLoaded
}: {
  read: (path: string) => Promise<string | null>
  onLoaded: (path: string, dataUri: string) => void
}): UploadImageLoader {
  const attempted = new Set<string>()
  const queued: string[] = []
  let draining = false
  let disposed = false
  const drain = async (): Promise<void> => {
    if (draining) {
      return
    }
    draining = true
    while (queued.length > 0 && !disposed) {
      const path = queued.shift()!
      try {
        const dataUri = await read(path)
        if (dataUri !== null && !disposed) {
          onLoaded(path, dataUri)
        }
      } catch {
        // A refused or unreadable upload keeps its placeholder chip; the path is not retried.
      }
    }
    draining = false
  }
  return {
    request(paths) {
      for (const path of paths) {
        if (!attempted.has(path)) {
          attempted.add(path)
          queued.push(path)
        }
      }
      void drain()
    },
    dispose() {
      disposed = true
      queued.length = 0
    }
  }
}
