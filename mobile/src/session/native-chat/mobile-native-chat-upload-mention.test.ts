import { describe, expect, it } from 'vitest'
import type { NativeChatMessage } from '../../../../../src/shared/native-chat-types'
import {
  hasUploadImageRef,
  isUploadMentionEchoRow,
  splitLeadingUploadMentions,
  uploadImagePathsToLoad,
  withLoadedUploadImages,
  withUploadMentionImages
} from './mobile-native-chat-upload-mention'

const HASH = '0123456789abcdef0123456789abcdef'
const UPLOAD = `/home/yocoms/.config/sesync/bridge/uploads/_unscoped/${HASH}.jpg`

function userText(text: string): NativeChatMessage {
  return {
    id: 'row',
    role: 'user',
    blocks: [{ type: 'text', text }],
    timestamp: null,
    source: 'transcript'
  }
}

describe('staged upload mentions', () => {
  it('reads only leading mentions of a staged upload and keeps the text after them', () => {
    expect(splitLeadingUploadMentions(`@${UPLOAD} @"${UPLOAD}" look`)).toEqual({
      paths: [UPLOAD, UPLOAD],
      rest: 'look'
    })
    expect(splitLeadingUploadMentions(`look @${UPLOAD}`)).toEqual({
      paths: [],
      rest: `look @${UPLOAD}`
    })
    expect(splitLeadingUploadMentions('@/tmp/a.png look')).toEqual({
      paths: [],
      rest: '@/tmp/a.png look'
    })
    expect(splitLeadingUploadMentions(`@relative/bridge/uploads/_unscoped/${HASH}.jpg`)).toEqual({
      paths: [],
      rest: `@relative/bridge/uploads/_unscoped/${HASH}.jpg`
    })
  })

  it('accepts a Windows bridge upload path', () => {
    const windows = `C:\\Users\\me\\AppData\\Roaming\\sesync\\bridge\\uploads\\_unscoped\\${HASH}.png`
    expect(splitLeadingUploadMentions(`@${windows} look`)).toEqual({
      paths: [windows],
      rest: 'look'
    })
  })

  it('shows a leading upload mention as an image block before the typed text', () => {
    expect(withUploadMentionImages(userText(`@${UPLOAD} look at this`)).blocks).toEqual([
      { type: 'image-ref', path: UPLOAD, alt: 'Attached image' },
      { type: 'text', text: 'look at this' }
    ])
  })

  it('turns an attachment-only send into one image block', () => {
    expect(withUploadMentionImages(userText(`@${UPLOAD}`)).blocks).toEqual([
      { type: 'image-ref', path: UPLOAD, alt: 'Attached image' }
    ])
  })

  it('leaves messages without a leading upload mention unchanged', () => {
    const plain = userText(`look at @${UPLOAD}`)
    expect(withUploadMentionImages(plain)).toBe(plain)
    const assistant: NativeChatMessage = { ...userText(`@${UPLOAD}`), role: 'assistant' }
    expect(withUploadMentionImages(assistant)).toBe(assistant)
  })

  it('loads each upload once and fills its URL in place', () => {
    const converted = withUploadMentionImages(userText(`@${UPLOAD} look`))
    expect(hasUploadImageRef(converted)).toBe(true)
    expect(uploadImagePathsToLoad([converted, converted])).toEqual([UPLOAD])

    const loaded = withLoadedUploadImages(converted, { [UPLOAD]: 'data:image/jpeg;base64,AAAA' })
    expect(loaded.blocks[0]).toEqual({
      type: 'image-ref',
      path: UPLOAD,
      alt: 'Attached image',
      url: 'data:image/jpeg;base64,AAAA'
    })
    expect(uploadImagePathsToLoad([loaded])).toEqual([])
    expect(withLoadedUploadImages(converted, {})).toBe(converted)
  })

  it('recognises the system row omp writes for an attached file, and nothing else', () => {
    const echo: NativeChatMessage = { ...userText(`@${UPLOAD}`), role: 'system' }
    expect(isUploadMentionEchoRow(echo)).toBe(true)
    expect(isUploadMentionEchoRow(userText(`@${UPLOAD}`))).toBe(false)
    expect(
      isUploadMentionEchoRow({ ...echo, blocks: [{ type: 'text', text: `@${UPLOAD} look` }] })
    ).toBe(false)
  })
})
