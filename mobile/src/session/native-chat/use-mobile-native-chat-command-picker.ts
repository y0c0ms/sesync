import { useCallback, useRef, useState, type MutableRefObject } from 'react'
import type { RpcClient } from '../../transport/rpc-client'
import {
  isBareCommandWord,
  nativeChatCommandChoicesRead,
  type MobileNativeChatCommandChoices,
  type MobileNativeChatCommandPickerState
} from './mobile-native-chat-command-picker'
import type { MobileNativeChatSendOutcome } from './mobile-native-chat-send'

type MobileNativeChatSendFn = (
  text: string,
  images?: string[],
  deadline?: number,
  attachments?: readonly unknown[],
  sentAt?: number
) => Promise<MobileNativeChatSendOutcome>

export type MobileNativeChatCommandPickerController = {
  picker: MobileNativeChatCommandPickerState | null
  /** Sends a choice's apply text as the next message; the sheet closes. */
  choose: (apply: string) => void
  close: () => void
}

/**
 * The picker sheet for a bare command the composer would send. `open` asks the bridge for the command's choices and
 * resolves true when the sheet took the command (a picker command, or a failed answer), false when the command opens
 * no picker and should be sent as text.
 */
function useMobileNativeChatCommandPicker(args: {
  client: RpcClient | null
  handleRef: MutableRefObject<string | null>
}): Pick<MobileNativeChatCommandPickerController, 'picker' | 'close'> & {
  open: (command: string) => Promise<boolean>
} {
  const { client, handleRef } = args
  const [picker, setPicker] = useState<MobileNativeChatCommandPickerState | null>(null)
  // The newest request wins: a slower answer for an earlier command does not reopen its sheet.
  const latestRequest = useRef(0)

  const open = useCallback(
    async (command: string): Promise<boolean> => {
      const terminal = handleRef.current
      if (!client || !terminal) {
        return false
      }
      const request = latestRequest.current + 1
      latestRequest.current = request
      setPicker({ command, status: 'loading' })
      try {
        const response = await nativeChatCommandChoicesRead.request(client, { terminal, command })
        if (request !== latestRequest.current) {
          return true
        }
        if (!response.ok) {
          setPicker({ command, status: 'failed', message: response.error.message })
          return true
        }
        // oxlint-disable-next-line typescript/consistent-type-assertions -- SAFETY: the reader's schema is commandChoicesSchema, the only shape this operation returns.
        const choices = nativeChatCommandChoicesRead.interpret(
          response
        ) as MobileNativeChatCommandChoices
        if (!choices.picker) {
          setPicker(null)
          return false
        }
        setPicker({ command, status: 'ready', choices })
        return true
      } catch (error) {
        if (request === latestRequest.current) {
          const message = error instanceof Error ? error.message : 'The choices could not be read.'
          setPicker({ command, status: 'failed', message })
        }
        return true
      }
    },
    [client, handleRef]
  )

  const close = useCallback(() => setPicker(null), [])

  return { picker, close, open }
}

/**
 * The composer's send with the picker in front of it. A bare command word (`/model`) asks the bridge for its choices
 * first: when the sheet takes it, nothing is sent and the draft stays in the composer. A choice sends its apply text.
 */
export function useMobileNativeChatCommandPickerSend(args: {
  client: RpcClient | null
  handleRef: MutableRefObject<string | null>
  sendWithOutcome: (
    text: string,
    images?: string[],
    deadline?: number,
    attachments?: readonly unknown[],
    sentAt?: number
  ) => Promise<MobileNativeChatSendOutcome>
}): {
  sendWithOutcome: MobileNativeChatSendFn
  commandPicker: MobileNativeChatCommandPickerController
} {
  const { client, handleRef, sendWithOutcome: sendText } = args
  const picker = useMobileNativeChatCommandPicker({ client, handleRef })
  const sendWithOutcome = useCallback(
    async (
      text: string,
      images?: string[],
      deadline?: number,
      attachments?: readonly unknown[],
      sentAt?: number
    ): Promise<MobileNativeChatSendOutcome> => {
      if (!images?.length && isBareCommandWord(text) && (await picker.open(text.trim()))) {
        return 'rejected'
      }
      return sendText(text, images, deadline, attachments, sentAt)
    },
    [picker.open, sendText]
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
