import { ActionSheetModal } from '../../components/ActionSheetModal'
import type { MobileNativeChatCommandPickerController } from './use-mobile-native-chat-command-picker'
import { commandPickerSheet } from './mobile-native-chat-command-picker'

/** The native picker for a bare command (`/model`): its choices in a bottom sheet; a choice sends its command. */
export function MobileNativeChatCommandPickerSheet({
  picker
}: {
  picker: MobileNativeChatCommandPickerController
}): React.JSX.Element {
  const sheet = commandPickerSheet(picker.picker, picker.choose)
  return (
    <ActionSheetModal
      visible={picker.picker !== null}
      title={sheet.title}
      message={sheet.message}
      actions={sheet.actions}
      onClose={picker.close}
    />
  )
}
