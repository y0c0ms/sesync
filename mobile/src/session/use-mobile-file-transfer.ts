import { useCallback, useRef, useState } from 'react'
import type { RpcClient } from '../transport/rpc-client'
import type { ConnectionState } from '../transport/types'
import { attachMobileFileToTerminal } from './mobile-file-attachment'
import { MobileFileTooLargeForTransferError } from './mobile-file-transfer'
import { pickMobileTransferFile } from './mobile-transfer-file-picker'

type CurrentRef<T> = {
  readonly current: T
}

type ShowToast = (message: string, durationMs?: number) => void

type Args = {
  readonly client: RpcClient | null
  readonly activeHandle: string | null
  readonly canSend: boolean
  readonly connState: ConnectionState
  readonly deviceTokenRef: CurrentRef<string | null>
  readonly showToast: ShowToast
  readonly onSuccess: () => void
  readonly onError: () => void
  readonly beforeTerminalSend?: (terminal: string) => Promise<boolean>
}

export type MobileFileTransferState = {
  /** Pick a file, send it to the machine's inbox, and type its path into the prompt. */
  readonly sendFile: () => Promise<void>
  /** Stop the upload in flight; the host's partial file is removed. */
  readonly cancel: () => void
  /** The file being sent, or null when idle. `percent` is 0 to 100. */
  readonly sending: { readonly name: string; readonly percent: number } | null
}

function describe(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}

export function useMobileFileTransfer({
  client,
  activeHandle,
  canSend,
  connState,
  deviceTokenRef,
  showToast,
  onSuccess,
  onError,
  beforeTerminalSend
}: Args): MobileFileTransferState {
  const [sending, setSending] = useState<MobileFileTransferState['sending']>(null)
  const cancelledRef = useRef(false)
  const busyRef = useRef(false)

  const sendFile = useCallback(async (): Promise<void> => {
    // One transfer at a time: the picker and the upload both belong to the same composer.
    if (!client || !activeHandle || !canSend || busyRef.current) {
      return
    }
    busyRef.current = true
    cancelledRef.current = false
    try {
      const done = await attachMobileFileToTerminal({
        client,
        terminal: activeHandle,
        deviceToken: deviceTokenRef.current,
        pickFile: () => pickMobileTransferFile(),
        onUploadStart: (file) => setSending({ name: file.name, percent: 0 }),
        onProgress: (sent, total) =>
          setSending((current) =>
            current ? { name: current.name, percent: total === 0 ? 100 : Math.floor((sent / total) * 100) } : current
          ),
        isCancelled: () => cancelledRef.current,
        beforeTerminalSend
      })
      if (!done) {
        return
      }
      if (done.pasted) {
        onSuccess()
        showToast(`Sent ${done.stored.name}`, 1500)
      } else {
        // The file arrived; only its path did not reach the prompt. Say where it is so it is not lost.
        onError()
        showToast(`Sent to ${done.stored.path}, but could not add it to the prompt`, 4000)
      }
    } catch (error) {
      onError()
      if (cancelledRef.current) {
        showToast('Send cancelled', 1500)
      } else if (connState !== 'connected') {
        showToast('Send failed (disconnected)', 2000)
      } else if (error instanceof MobileFileTooLargeForTransferError) {
        showToast(error.message, 3000)
      } else {
        // The host's own words (full inbox, unwritable folder, too many uploads) are the useful part.
        showToast(`Send failed: ${describe(error)}`, 4000)
      }
    } finally {
      busyRef.current = false
      setSending(null)
    }
  }, [activeHandle, beforeTerminalSend, canSend, client, connState, deviceTokenRef, onError, onSuccess, showToast])

  const cancel = useCallback(() => {
    cancelledRef.current = true
  }, [])

  return { sendFile, cancel, sending }
}
