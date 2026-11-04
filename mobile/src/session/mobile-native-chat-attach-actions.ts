import { AtSign, Image, Package, Paperclip, Terminal } from 'lucide-react-native'
import type { ActionSheetAction } from '../components/ActionSheetModal'

// Dismiss the sheet before opening pickers because iOS cannot present them over its Modal.
export function mobileNativeChatAttachActions(args: {
  onPhotos: (() => void) | undefined
  onFiles: (() => void) | undefined
  onWorkspaceFile: (() => void) | undefined
  onSkills: () => void
  onCommands: () => void
  skillCount: number
}): ActionSheetAction[] {
  const actions: ActionSheetAction[] = []
  if (args.onPhotos) {
    actions.push({ label: 'Photos', icon: Image, closeBeforePress: true, onPress: args.onPhotos })
  }
  if (args.onFiles) {
    actions.push({
      label: 'Files',
      hint: 'PDF, text, code…',
      icon: Paperclip,
      closeBeforePress: true,
      onPress: args.onFiles
    })
  }
  if (args.onWorkspaceFile) {
    actions.push({
      label: 'Workspace file',
      icon: AtSign,
      closeBeforePress: true,
      onPress: args.onWorkspaceFile
    })
  }
  actions.push(
    {
      label: 'Skills',
      ...(args.skillCount > 0 ? { hint: `${args.skillCount} available` } : {}),
      icon: Package,
      closeBeforePress: true,
      onPress: args.onSkills
    },
    { label: 'Commands', icon: Terminal, closeBeforePress: true, onPress: args.onCommands }
  )
  return actions
}

// A terminal-backed chat: photos go to the image pipeline, and a file goes to the machine's inbox with its path typed
// into the prompt. Photos come first because they are the action this + opened straight to before the file action.
export function mobileNativeChatTerminalAttachActions(args: {
  onPhotos: (() => void) | undefined
  onSendFile: (() => void) | undefined
}): ActionSheetAction[] {
  const actions: ActionSheetAction[] = []
  if (args.onPhotos) {
    actions.push({ label: 'Photos', icon: Image, closeBeforePress: true, onPress: args.onPhotos })
  }
  if (args.onSendFile) {
    actions.push({
      label: 'Send file',
      hint: 'Any file or zip, to this machine',
      icon: Paperclip,
      closeBeforePress: true,
      onPress: args.onSendFile
    })
  }
  return actions
}
