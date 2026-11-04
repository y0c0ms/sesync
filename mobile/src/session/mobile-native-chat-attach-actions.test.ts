import { describe, expect, it, vi } from 'vitest'

vi.mock('lucide-react-native', () => ({
  AtSign: 'AtSign',
  Image: 'Image',
  Package: 'Package',
  Paperclip: 'Paperclip',
  Terminal: 'Terminal'
}))

import { mobileNativeChatTerminalAttachActions } from './mobile-native-chat-attach-actions'

describe('mobileNativeChatTerminalAttachActions', () => {
  it('offers photos then a file, each closing the sheet before its picker opens', () => {
    const onPhotos = vi.fn()
    const onSendFile = vi.fn()
    const actions = mobileNativeChatTerminalAttachActions({ onPhotos, onSendFile })
    expect(actions.map((a) => a.label)).toEqual(['Photos', 'Send file'])
    // iOS cannot present a picker over the sheet's Modal, so every action dismisses it first.
    expect(actions.every((a) => a.closeBeforePress === true)).toBe(true)
    actions[1]!.onPress()
    expect(onSendFile).toHaveBeenCalledTimes(1)
    expect(onPhotos).not.toHaveBeenCalled()
  })

  it('leaves out the file action when the host cannot take a file', () => {
    const actions = mobileNativeChatTerminalAttachActions({ onPhotos: vi.fn(), onSendFile: undefined })
    expect(actions.map((a) => a.label)).toEqual(['Photos'])
  })

  it('leaves out photos when the chat accepts no images but still takes a file', () => {
    const actions = mobileNativeChatTerminalAttachActions({ onPhotos: undefined, onSendFile: vi.fn() })
    expect(actions.map((a) => a.label)).toEqual(['Send file'])
  })

  it('offers nothing when neither can be done', () => {
    expect(mobileNativeChatTerminalAttachActions({ onPhotos: undefined, onSendFile: undefined })).toEqual([])
  })
})
