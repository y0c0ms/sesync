import * as DocumentPicker from 'expo-document-picker'
import { File as FsFile } from 'expo-file-system'
import type { PickedTransferFile } from './mobile-file-attachment'

type DocumentPick = typeof DocumentPicker.getDocumentAsync
type FileFactory = (uri: string) => { readonly size: number; open(): MobileFileHandle }
type MobileFileHandle = {
  readonly size: number | null
  readBytes(length: number): Uint8Array
  close(): void
}

type Deps = {
  readonly launch?: DocumentPick
  readonly createFile?: FileFactory
}

const UNNAMED_FILE = 'file'

/**
 * Let the user choose one file of any type, to send as it is. Nothing is read here: the returned file opens a
 * handle that the uploader reads a chunk at a time, so a large file is never held in memory whole.
 * Returns null when the picker is cancelled.
 */
export async function pickMobileTransferFile(deps?: Deps): Promise<PickedTransferFile | null> {
  const launch = deps?.launch ?? DocumentPicker.getDocumentAsync
  const createFile: FileFactory = deps?.createFile ?? ((uri) => new FsFile(uri))
  // copyToCacheDirectory: some providers hand back a content URI that cannot be read as a file; the copy can.
  const result = await launch({ type: '*/*', multiple: false, copyToCacheDirectory: true })
  if (result.canceled) {
    return null
  }
  const asset = result.assets[0]
  if (!asset?.uri) {
    return null
  }
  const file = createFile(asset.uri)
  const name = asset.name.trim() || UNNAMED_FILE
  return {
    name,
    size: typeof asset.size === 'number' && Number.isFinite(asset.size) ? asset.size : null,
    open() {
      const handle = file.open()
      return {
        // The handle's own size is what the uploader checks the bytes against.
        size: handle.size ?? file.size,
        readBytes: (length: number) => handle.readBytes(length),
        close: () => handle.close()
      }
    }
  }
}
