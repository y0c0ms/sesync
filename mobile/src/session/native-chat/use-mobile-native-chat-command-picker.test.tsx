import { createElement } from 'react'
import { act, create, type ReactTestRenderer } from 'react-test-renderer'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { useMobileNativeChatCommandPickerSend } from './use-mobile-native-chat-command-picker'

type PickerSend = ReturnType<typeof useMobileNativeChatCommandPickerSend>

const PICKER_ANSWER = {
  ok: true,
  result: {
    command: '/model',
    picker: true,
    title: 'Model',
    items: [
      {
        label: 'Test Model',
        detail: 'test-provider',
        apply: '/model test-provider/test-model',
        current: true
      }
    ],
    reason: null
  }
}

describe('useMobileNativeChatCommandPickerSend', () => {
  let renderer: ReactTestRenderer | null = null
  let api: PickerSend | null = null
  const sendText = vi.fn(() => Promise.resolve('accepted' as const))
  const onNote = vi.fn()
  let sendRequest = vi.fn()

  function mount(answer: unknown): void {
    sendRequest = vi.fn(() => Promise.resolve(answer))
    function Probe(): null {
      api = useMobileNativeChatCommandPickerSend({
        client: { sendRequest } as never,
        handleRef: { current: 'term' },
        sendWithOutcome: sendText,
        onNote
      })
      return null
    }
    act(() => {
      renderer = create(createElement(Probe))
    })
  }

  afterEach(() => {
    act(() => renderer?.unmount())
    renderer = null
    api = null
    sendText.mockClear()
    onNote.mockClear()
  })

  it('keeps a bare picker command out of the pane and opens its choices', async () => {
    mount(PICKER_ANSWER)
    let outcome: unknown
    await act(async () => {
      outcome = await api!.sendWithOutcome('/model')
    })
    expect(outcome).toBe('rejected')
    expect(sendText).not.toHaveBeenCalled()
    expect(sendRequest).toHaveBeenCalledWith('session.commandChoices', {
      terminal: 'term',
      command: '/model'
    })
    expect(api!.commandPicker.picker?.status).toBe('ready')
  })

  it('sends a choice as the next message and closes the sheet', async () => {
    mount(PICKER_ANSWER)
    await act(async () => {
      await api!.sendWithOutcome('/model')
    })
    await act(async () => {
      api!.commandPicker.choose('/model test-provider/test-model')
      await Promise.resolve()
    })
    expect(sendText).toHaveBeenCalledWith(
      '/model test-provider/test-model',
      undefined,
      undefined,
      undefined,
      undefined
    )
    expect(api!.commandPicker.picker).toBeNull()
  })

  it('sends a bare command that opens no picker as text', async () => {
    mount({
      ok: true,
      result: { command: '/quit', picker: false, title: '', items: [], reason: null }
    })
    await act(async () => {
      await api!.sendWithOutcome('/quit')
    })
    expect(sendText).toHaveBeenCalledWith('/quit', undefined, undefined, undefined, undefined)
    expect(api!.commandPicker.picker).toBeNull()
  })

  it('makes no request for a prompt or a command with arguments', async () => {
    mount(PICKER_ANSWER)
    await act(async () => {
      await api!.sendWithOutcome('explain /model')
      await api!.sendWithOutcome('/model test-provider/test-model')
    })
    expect(sendRequest).not.toHaveBeenCalled()
    expect(sendText).toHaveBeenCalledTimes(2)
  })

  it('blocks the send and shows the reason when the choices cannot be read', async () => {
    mount({ ok: false, error: { message: 'the engine is not installed' } })
    let outcome: unknown
    await act(async () => {
      outcome = await api!.sendWithOutcome('/model')
    })
    expect(outcome).toBe('rejected')
    expect(sendText).not.toHaveBeenCalled()
    expect(api!.commandPicker.picker).toEqual({
      command: '/model',
      status: 'failed',
      message: 'the engine is not installed'
    })
  })

  it('refuses a hidden command with a one-line note and opens no sheet', async () => {
    mount({
      ok: true,
      result: {
        command: '/resume',
        picker: true,
        kind: 'hidden',
        title: 'Resume',
        items: [],
        reason: 'not available from the phone: use the machine page'
      }
    })
    let outcome: unknown
    await act(async () => {
      outcome = await api!.sendWithOutcome('/resume')
    })
    expect(outcome).toBe('rejected')
    expect(sendText).not.toHaveBeenCalled()
    expect(onNote).toHaveBeenCalledWith('not available from the phone: use the machine page')
    expect(api!.commandPicker.picker).toBeNull()
  })

  it('shows the same note when a hidden command answer has no reason', async () => {
    mount({
      ok: true,
      result: {
        command: '/import',
        picker: true,
        kind: 'hidden',
        title: '',
        items: [],
        reason: null
      }
    })
    await act(async () => {
      await api!.sendWithOutcome('/import')
    })
    expect(onNote).toHaveBeenCalledWith('not available from the phone: use the machine page')
    expect(api!.commandPicker.picker).toBeNull()
  })
})
