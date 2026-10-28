import {
  isImageRefBlock,
  isTextBlock,
  type NativeChatBlock,
  type NativeChatMessage
} from '../../../../src/shared/native-chat-types'

// The bridge stages a phone image as <bridge dir>/uploads/<conversation>/<32 hex>.<ext> and types `@<path> ` before the
// prompt, so the journal records the mention at the start of the user's text.
const BRIDGE_UPLOAD_IMAGE_PATH =
  /^(?:[A-Za-z]:)?[\\/].*[\\/]bridge[\\/]uploads[\\/][A-Za-z0-9_-][A-Za-z0-9._-]*[\\/][0-9a-f]{32}\.(?:png|jpe?g|gif|webp)$/i
const LEADING_MENTION = /^@(?:"([^"]*)"|'([^']*)'|(\S+))(?:\s+|$)/
const UPLOAD_IMAGE_ALT = 'Attached image'

export function isBridgeUploadImagePath(path: string | undefined): path is string {
  return path !== undefined && BRIDGE_UPLOAD_IMAGE_PATH.test(path)
}

/** The staged-upload paths mentioned at the start of `text`, and the text after them. */
export function splitLeadingUploadMentions(text: string): { paths: string[]; rest: string } {
  const paths: string[] = []
  let rest = text
  for (;;) {
    const match = LEADING_MENTION.exec(rest)
    const path = match?.[1] ?? match?.[2] ?? match?.[3]
    if (!match || !isBridgeUploadImagePath(path)) {
      return { paths, rest }
    }
    paths.push(path)
    rest = rest.slice(match[0].length)
  }
}

/** A user turn that opens with staged-upload mentions shows them as image blocks, then the text they came with. */
export function withUploadMentionImages(message: NativeChatMessage): NativeChatMessage {
  if (message.role !== 'user') {
    return message
  }
  const [first, ...others] = message.blocks
  if (!first || !isTextBlock(first)) {
    return message
  }
  const { paths, rest } = splitLeadingUploadMentions(first.text)
  if (paths.length === 0) {
    return message
  }
  const blocks: NativeChatBlock[] = paths.map((path) => ({
    type: 'image-ref',
    path,
    alt: UPLOAD_IMAGE_ALT
  }))
  if (rest.length > 0) {
    blocks.push({ ...first, text: rest })
  }
  return { ...message, blocks: [...blocks, ...others] }
}

export function hasUploadImageRef(message: NativeChatMessage): boolean {
  return message.blocks.some(
    (block) => isImageRefBlock(block) && isBridgeUploadImagePath(block.path)
  )
}

/** omp also records an attached file as a system row that holds only its mention; the user row already shows the image. */
export function isUploadMentionEchoRow(message: NativeChatMessage): boolean {
  if (message.role !== 'system' || message.blocks.length === 0) {
    return false
  }
  return message.blocks.every((block) => {
    if (!isTextBlock(block)) {
      return false
    }
    const { paths, rest } = splitLeadingUploadMentions(block.text)
    return paths.length > 0 && rest.trim() === ''
  })
}

/** Upload paths whose images are not loaded yet, in first-seen order. */
export function uploadImagePathsToLoad(messages: readonly NativeChatMessage[]): string[] {
  const paths = new Set<string>()
  for (const message of messages) {
    if (message.role !== 'user') {
      continue
    }
    for (const block of message.blocks) {
      if (isImageRefBlock(block) && !block.url && isBridgeUploadImagePath(block.path)) {
        paths.add(block.path)
      }
    }
  }
  return [...paths]
}

/** Fills the URL of each upload image block the loader has fetched; other messages keep their identity. */
export function withLoadedUploadImages(
  message: NativeChatMessage,
  urlsByPath: Readonly<Record<string, string>>
): NativeChatMessage {
  if (message.role !== 'user') {
    return message
  }
  let changed = false
  const blocks = message.blocks.map((block) => {
    if (!isImageRefBlock(block) || block.url || !isBridgeUploadImagePath(block.path)) {
      return block
    }
    const url = urlsByPath[block.path]
    if (url === undefined) {
      return block
    }
    changed = true
    return { ...block, url }
  })
  return changed ? { ...message, blocks } : message
}
