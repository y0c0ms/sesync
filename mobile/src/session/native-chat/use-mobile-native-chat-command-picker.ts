import { useCallback, useRef, useState, type MutableRefObject } from 'react'
import type { RpcClient } from '../../transport/rpc-client'
import {
  isBareCommandWord,
  nativeChatCommandChoicesRead,
  type MobileNativeChatCommandChoices,
  type MobileNativeChatCommandPickerState
} from './mobile-native-chat-command-picker'
import type { MobileNativeChatSendOutcome } from './mobile-native-chat-send'

// The note when the bridge gives no reason for a hidden command: the same words the engine says.
const HIDDEN_COMMAND_NOTE = 'not available from the phone: use the machine page'

export type MobileNativeChatCommandPickerController = {
  picker: MobileNativeChatCommandPickerState | null
  /** Sends a choice's apply text as the next message; the sheet closes. */
  choose: (apply: string) => void
  close: () => void
}

/** What a bare command does: sent as text, shown as a sheet, or refused with a one-line note. */
export type MobileNativeChatCommandOpen =
  | { kind: 'text' }
  | { kind: 'sheet' }
  | { kind: 'note'; message: string }

/**
 * The picker sheet for a bare command the composer would send. `open` asks the bridge for the command's choices and
 * says what to do with the command: a command that opens no picker is sent as text; a picker command opens the sheet
 * (or shows why it cannot, when the answer failed); a hidden command is refused with a note.
 */
function useMobileNativeChatCommandPicker(args: {
  client: RpcClient | null
  handleRef: MutableRefObject<string | null>
}): Pick<MobileNativeChatCommandPickerController, 'picker' | 'close'> & {
  open: (command: string) => Promise<MobileNativeChatCommandOpen>
} {
  const { client, handleRef } = args
  const [picker, setPicker] = useState<MobileNativeChatCommandPickerState | null>(null)
  // The newest request wins: a slower answer for an earlier command does not reopen its sheet.
  const latestRequest = useRef(0)

  const open = useCallback(
    async (command: string): Promise<MobileNativeChatCommandOpen> => {
      const terminal = handleRef.current
      if (!client || !terminal) {
        return { kind: 'text' }
      }
      const request = latestRequest.current + 1
      latestRequest.current = request
      setPicker({ command, status: 'loading' })
      try {
        const response = await nativeChatCommandChoicesRead.request(client, { terminal, command })
        if (request !== latestRequest.current) {
          return { kind: 'sheet' }
        }
        if (!response.ok) {
          setPicker({ command, status: 'failed', message: response.error.message })
          return { kind: 'sheet' }
        }
        // oxlint-disable-next-line typescript/consistent-type-assertions -- SAFETY: the reader's schema is commandChoicesSchema, the only shape this operation returns.
        const choices = nativeChatCommandChoicesRead.interpret(
          response
        ) as MobileNativeChatCommandChoices
        if (!choices.picker) {
          setPicker(null)
          return { kind: 'text' }
        }
        if (choices.kind === 'hidden') {
          setPicker(null)
          return { kind: 'note', message: choices.reason ?? HIDDEN_COMMAND_NOTE }
        }
        setPicker({ command, status: 'ready', choices })
        return { kind: 'sheet' }
      } catch (error) {
        if (request === latestRequest.current) {
          const message = error instanceof Error ? error.message : 'The choices could not be read.'
          setPicker({ command, status: 'failed', message })
        }
        return { kind: 'sheet' }
      }
    },
    [client, handleRef]
  )

  const close = useCallback(() => setPicker(null), [])

  return { picker, close, open }
}

type MobileNativeChatSendFn = (
  text: string,
  images?: string[],
  deadline?: number,
  attachments?: readonly unknown[],
  sentAt?: number
) => Promise<MobileNativeChatSendOutcome>

/**
 * The composer's send with the picker in front of it. A bare command word (`/model`) asks the bridge first: a command
 * that opens no picker is sent; a picker command opens the sheet and nothing is sent (the draft stays in the composer);
 * a hidden command is refused and `onNote` shows why. A choice sends its apply text.
 */
export function useMobileNativeChatCommandPickerSend(args: {
  client: RpcClient | null
  handleRef: MutableRefObject<string | null>
  sendWithOutcome: MobileNativeChatSendFn
  onNote: (message: string) => void
}): {
  sendWithOutcome: MobileNativeChatSendFn
  commandPicker: MobileNativeChatCommandPickerController
} {
  const { client, handleRef, sendWithOutcome: sendText, onNote } = args
  const picker = useMobileNativeChatCommandPicker({ client, handleRef })
  const sendWithOutcome = useCallback(
    async (
      text: string,
      images?: string[],
      deadline?: number,
      attachments?: readonly unknown[],
      sentAt?: number
    ): Promise<MobileNativeChatSendOutcome> => {
      if (!images?.length && isBareCommandWord(text)) {
        const opened = await picker.open(text.trim())
        if (opened.kind === 'note') {
          onNote(opened.message)
        }
        if (opened.kind !== 'text') {
          return 'rejected'
        }
      }
      return sendText(text, images, deadline, attachments, sentAt)
    },
    [onNote, picker.open, sendText]
  )
  const choose = useCallback(
    (apply: string) => {
      picker.close()
      void sendWithOutcome(apply)
    },
    [picker.close, sendWithOutcome]
  )
  return {
    sendWithOutcome,
    commandPicker: { picker: picker.picker, close: picker.close, choose }
  }
}
