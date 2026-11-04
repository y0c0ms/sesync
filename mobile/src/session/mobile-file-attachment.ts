import { formatNativeChatFileReference } from '../../../src/shared/agent-image-paste'
import { IMAGE_PASTE_FOLLOWING_TEXT_SEPARATOR } from '../../../src/shared/image-paste-following-text'
import { nativeChatTerminalWrite } from './mobile-session-write-operations'
import {
  uploadMobileFile,
  type MobileFileSource,
  type MobileFileTransferResult
} from './mobile-file-transfer'
import type { MobileFileTransferRpcSender } from './mobile-file-transfer-operations'

/** A file the user picked, not yet read: its bytes come from `open()` a piece at a time. */
export type PickedTransferFile = {
  readonly name: string
  /** Declared size, when the picker knows it. The source's own size is what is sent. */
  readonly size: number | null
  open(): MobileFileSource & { close(): void }
}

export type AttachMobileFileDeps = {
  readonly client: MobileFileTransferRpcSender
  readonly terminal: string
  readonly deviceToken: string | null
  // Injected so this module stays free of expo/react-native imports (and unit-testable).
  readonly pickFile: () => Promise<PickedTransferFile | null>
  // Start the spinner only after selection; the OS picker may stay open a long time.
  readonly onUploadStart?: (file: PickedTransferFile) => void
  readonly onProgress?: (sentBytes: number, totalBytes: number) => void
  readonly isCancelled?: () => boolean
  readonly beforeTerminalSend?: (terminal: string) => Promise<boolean>
}

/** What a send reports: where the host stored the file, and whether its path reached the prompt. */
export type AttachedMobileFile = {
  readonly stored: MobileFileTransferResult
  readonly pasted: boolean
}

/**
 * Pick a file, send it to the host's inbox, and type its `@path` into the pane so the agent can read it. The path
 * is typed without Enter, followed by a space, so the user decides when to send and typing cannot glue onto it.
 * Returns null when the user cancelled the picker.
 */
export async function attachMobileFileToTerminal({
  client,
  terminal,
  deviceToken,
  pickFile,
  onUploadStart,
  onProgress,
  isCancelled,
  beforeTerminalSend
}: AttachMobileFileDeps): Promise<AttachedMobileFile | null> {
  const picked = await pickFile()
  if (!picked) {
    return null
  }
  onUploadStart?.(picked)
  const handle = picked.open()
  let stored: MobileFileTransferResult
  try {
    stored = await uploadMobileFile(client, {
      name: picked.name,
      source: handle,
      onProgress,
      isCancelled
    })
  } finally {
    handle.close()
  }
  // A file was stored even when the paste below is refused, so say so: the caller shows where it went.
  if (beforeTerminalSend && !(await beforeTerminalSend(terminal))) {
    return { stored, pasted: false }
  }
  const response = await nativeChatTerminalWrite.request(client, {
    terminal,
    text: buildMobileFilePastePayload(stored.path),
    enter: false,
    ...(deviceToken ? { client: { id: deviceToken, type: 'mobile' as const } } : {})
  })
  return { stored, pasted: nativeChatTerminalWrite.interpret(response) === true }
}

/**
 * The text typed into the pane for a stored file: its `@path`, framed as a bracketed paste, then a space.
 * Why: the path comes from the host's filesystem, so it can hold any character. A bracketed paste arrives as data,
 * and an ESC inside it is replaced, so a name cannot close the paste early or run as keystrokes in the shell.
 */
export function buildMobileFilePastePayload(storedPath: string): string {
  const reference = formatNativeChatFileReference(storedPath)
  return `\x1b[200~${reference.split('\x1b').join('\u241b')}\x1b[201~${IMAGE_PASTE_FOLLOWING_TEXT_SEPARATOR}`
}
