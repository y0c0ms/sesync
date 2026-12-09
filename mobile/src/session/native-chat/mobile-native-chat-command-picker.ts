import { z } from 'zod'
import { bindDeferredRpcOperation, defineRpcOperation } from '../../transport/rpc-operation'
import { rpcResultVariant } from '../../transport/rpc-operation-result-reader'
import type { ActionSheetAction } from '../../components/ActionSheetModal'

// The bridge's answer for a bare command: the picker's choices, or `picker: false` for a command that opens no picker.
// `kind` is the engine's inventory kind: `hidden` commands have no choices and a note instead (`/resume`, `/import`).
export const commandChoicesSchema = z.object({
  command: z.string(),
  picker: z.boolean(),
  kind: z.enum(['native', 'reason', 'hidden']).optional(),
  title: z.string(),
  items: z.array(
    z.object({
      label: z.string(),
      detail: z.string().nullable(),
      apply: z.string(),
      current: z.boolean()
    })
  ),
  reason: z.string().nullable()
})

export type MobileNativeChatCommandChoices = z.infer<typeof commandChoicesSchema>

export const nativeChatCommandChoicesRead = bindDeferredRpcOperation(
  defineRpcOperation({
    name: 'session.command-choices',
    method: 'session.commandChoices',
    acceptance: 'require-result-or-throw-message',
    barrier: 'after-caller-barrier',
    read: rpcResultVariant('command-choices', commandChoicesSchema)
  })
)

/** One bare command word (`/model`): the bridge decides whether it opens a picker. Anything with arguments is a prompt. */
export function isBareCommandWord(text: string): boolean {
  const trimmed = text.trim()
  return trimmed.length > 1 && trimmed.startsWith('/') && !/\s/.test(trimmed)
}

/** What the picker sheet shows: the command's choices, or why it is loading, failed or has none. */
export type MobileNativeChatCommandPickerState =
  | { command: string; status: 'loading' }
  | { command: string; status: 'ready'; choices: MobileNativeChatCommandChoices }
  | { command: string; status: 'failed'; message: string }

export type MobileNativeChatCommandPickerSheet = {
  title: string
  message: string | undefined
  actions: ActionSheetAction[]
}

/** The sheet for a picker state. A choice sends its `apply` text through `choose`; the sheet never sends a bare command. */
export function commandPickerSheet(
  state: MobileNativeChatCommandPickerState | null,
  choose: (apply: string) => void
): MobileNativeChatCommandPickerSheet {
  if (state === null) {
    return { title: '', message: undefined, actions: [] }
  }
  if (state.status === 'loading') {
    return { title: state.command, message: 'Loading the choices…', actions: [] }
  }
  if (state.status === 'failed') {
    return { title: state.command, message: state.message, actions: [] }
  }
  const { choices } = state
  return {
    title: choices.title || state.command,
    message:
      choices.items.length === 0
        ? (choices.reason ?? 'No choices.')
        : (choices.reason ?? undefined),
    actions: choices.items.map((item) => ({
      label: item.current ? `${item.label} (current)` : item.label,
      hint: item.detail ?? undefined,
      onPress: () => choose(item.apply)
    }))
  }
}
