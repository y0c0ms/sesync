import { describe, expect, it, vi } from 'vitest'
import { getMobileNativeChatCommands } from './mobile-native-chat-send-classification'
import { mobileComposerSlashItems } from './composer/mobile-native-chat-composer-menu'
import {
  commandChoicesSchema,
  commandPickerSheet,
  isBareCommandWord,
  type MobileNativeChatCommandChoices,
  type MobileNativeChatCommandPickerState
} from './mobile-native-chat-command-picker'

const choices: MobileNativeChatCommandChoices = {
  command: '/model',
  picker: true,
  title: 'Model',
  items: [
    {
      label: 'Claude Test 1',
      detail: 'anthropic',
      apply: '/model anthropic/claude-test-1',
      current: false
    },
    { label: 'GPT Test 2', detail: 'openai', apply: '/model openai/gpt-test-2', current: true }
  ],
  reason: null
}

describe('isBareCommandWord', () => {
  it('is one slash word with nothing after it', () => {
    expect(isBareCommandWord('/model')).toBe(true)
    expect(isBareCommandWord('  /thinking \n')).toBe(true)
  })

  it('is not a command with arguments, a prompt, or a lone slash', () => {
    expect(isBareCommandWord('/model anthropic/claude-test-1')).toBe(false)
    expect(isBareCommandWord('explain /model')).toBe(false)
    expect(isBareCommandWord('model')).toBe(false)
    expect(isBareCommandWord('/')).toBe(false)
    expect(isBareCommandWord('')).toBe(false)
  })
})

describe('commandPickerSheet', () => {
  const choose = vi.fn()

  it('is closed with no state', () => {
    expect(commandPickerSheet(null, choose)).toEqual({ title: '', message: undefined, actions: [] })
  })

  it('says it is loading the choices while the bridge answers', () => {
    const state: MobileNativeChatCommandPickerState = { command: '/model', status: 'loading' }
    expect(commandPickerSheet(state, choose)).toEqual({
      title: '/model',
      message: 'Loading the choices…',
      actions: []
    })
  })

  it('shows the failure text and offers no choice', () => {
    const state: MobileNativeChatCommandPickerState = {
      command: '/model',
      status: 'failed',
      message: 'the engine is not installed'
    }
    expect(commandPickerSheet(state, choose)).toEqual({
      title: '/model',
      message: 'the engine is not installed',
      actions: []
    })
  })

  it('lists each choice with its detail, marks the current one, and sends its apply text on a tap', () => {
    const sheet = commandPickerSheet({ command: '/model', status: 'ready', choices }, choose)
    expect(sheet.title).toBe('Model')
    expect(sheet.message).toBeUndefined()
    expect(sheet.actions.map((a) => [a.label, a.hint])).toEqual([
      ['Claude Test 1', 'anthropic'],
      ['GPT Test 2 (current)', 'openai']
    ])
    sheet.actions[0]?.onPress()
    expect(choose).toHaveBeenLastCalledWith('/model anthropic/claude-test-1')
  })

  it('says why there are no choices', () => {
    const none: MobileNativeChatCommandChoices = {
      command: '/tree',
      picker: true,
      title: 'Tree',
      items: [],
      reason: 'chooses a message of this branch to go back to: only on the desktop'
    }
    expect(
      commandPickerSheet({ command: '/tree', status: 'ready', choices: none }, choose)
    ).toEqual({
      title: 'Tree',
      message: 'chooses a message of this branch to go back to: only on the desktop',
      actions: []
    })
  })
})

describe('commandChoicesSchema', () => {
  it('reads the bridge answer, with a null detail and reason', () => {
    expect(
      commandChoicesSchema.parse({
        command: '/swarm',
        picker: true,
        title: 'Swarm mode',
        items: [{ label: 'Simple', detail: null, apply: '/swarm simple', current: false }],
        reason: null
      })
    ).toMatchObject({ picker: true, items: [{ detail: null, apply: '/swarm simple' }] })
  })

  it('reads a command that opens no picker', () => {
    expect(
      commandChoicesSchema.parse({
        command: '/quit',
        picker: false,
        title: '',
        items: [],
        reason: null
      })
    ).toMatchObject({ picker: false })
  })
})

describe('hidden commands are offered nowhere on the phone', () => {
  it('leaves /resume and /import out of the spidair commands the phone reads', () => {
    const names = getMobileNativeChatCommands('spidair').map((command) => command.name)
    expect(names).not.toContain('resume')
    expect(names).not.toContain('import')
    expect(names).toContain('model')
  })

  it('leaves them out of the slash menu for every query that would name them', () => {
    for (const query of ['', 're', 'res', 'im', 'imp']) {
      const tokens = mobileComposerSlashItems({
        agent: 'spidair',
        structured: undefined,
        query
      }).map((item) => item.token)
      expect(tokens.join(' ')).not.toMatch(/resume|import(?!-providers)/)
    }
  })
})
