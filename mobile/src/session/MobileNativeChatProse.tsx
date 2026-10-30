import { useCallback, useContext, useEffect, useState } from 'react'
import { ActivityIndicator, Image, Pressable, Text, View } from 'react-native'
import { INLINE_TEXT_SELECTION } from '../components/inline-text-selection'
import { MobileMarkdown } from '../components/MobileMarkdown'
import { isImageRefBlock, isTextBlock } from '../../../src/shared/native-chat-types'
import type {
  NativeChatBlock,
  NativeChatImageRefBlock
} from '../../../src/shared/native-chat-types'
import {
  AGENT_SESSION_HOST_STATUS_COPY,
  isAgentSessionHostStatusPresentation
} from '../../../src/shared/agent-session-host-status-rows'
import { withoutPendingNativeChatVisualDirectiveTail } from '../../../src/shared/native-chat-visual-directive'
import { MobileNativeChatRowOverlaysContext } from './mobile-native-chat-row-overlays'
import { isRenderableImageUri } from './mobile-native-chat-image-preview'
import {
  loadChatMarkdownImage,
  MobileNativeChatImageSourceContext
} from './native-chat/mobile-native-chat-markdown-image'
import {
  CHAT_PROSE_SCALE,
  scaledType,
  styles,
  TEXT_SIZE
} from './mobile-native-chat-message-styles'
import type { MobileNativeChatVisualRender } from './mobile-native-chat-visual-context'

export function Prose({
  block,
  text,
  invert,
  fontScale,
  onOpenFile,
  onLongPress,
  renderVisual,
  growing = false,
  revealing = false
}: {
  block: NativeChatBlock
  text: string
  invert?: boolean
  fontScale: number
  /** Assistant prose of a structured chat only. */
  renderVisual?: MobileNativeChatVisualRender
  /** The reply may still be growing: a directive still being typed at its tail is held back. */
  growing?: boolean
  revealing?: boolean
  onOpenFile?: (relativePath: string) => void
  /** Android only: routes a long press on a link span to the row's actions sheet. */
  onLongPress?: () => void
}): React.JSX.Element | null {
  // Stable, so the memoised markdown does not redraw on every row render.
  const renderImage = useCallback(
    (href: string, alt: string) => (
      <MarkdownImage href={href} alt={alt} fontScale={fontScale} onLongPress={onLongPress} />
    ),
    [fontScale, onLongPress]
  )
  if (isTextBlock(block)) {
    if (isAgentSessionHostStatusPresentation(block.presentation)) {
      return (
        <Text
          selectable={INLINE_TEXT_SELECTION}
          style={[styles.hostNotice, scaledType(TEXT_SIZE, fontScale)]}
        >
          {AGENT_SESSION_HOST_STATUS_COPY[block.presentation]}
        </Text>
      )
    }
    if (invert) {
      return (
        <MobileMarkdown
          content={text}
          tone="onBright"
          rangeSelectable
          textScale={CHAT_PROSE_SCALE * fontScale}
          onOpenFile={onOpenFile}
          onLongPress={onLongPress}
        />
      )
    }
    return (
      <MobileMarkdown
        content={
          renderVisual && (growing || revealing)
            ? withoutPendingNativeChatVisualDirectiveTail(text)
            : text
        }
        growing={revealing}
        renderVisual={renderVisual}
        renderImage={renderImage}
        rangeSelectable
        textScale={CHAT_PROSE_SCALE * fontScale}
        onOpenFile={onOpenFile}
        onLongPress={onLongPress}
      />
    )
  }
  if (isImageRefBlock(block)) {
    return <ImageAttachment block={block} fontScale={fontScale} onLongPress={onLongPress} />
  }
  return null
}

// Host paths cannot load on the phone; show a placeholder unless a preview or real URL exists.
function ImageAttachment({
  block,
  fontScale,
  onLongPress
}: {
  block: NativeChatImageRefBlock
  fontScale: number
  onLongPress?: () => void
}): React.JSX.Element {
  const { openImage } = useContext(MobileNativeChatRowOverlaysContext)
  const uri = block.url ?? block.path
  const label = block.alt ?? 'Attached image'
  if (!isRenderableImageUri(uri)) {
    return (
      <Text style={[styles.imageRef, { fontSize: TEXT_SIZE * fontScale }]}>
        🖼 {block.alt ?? block.path ?? block.url ?? 'image'}
      </Text>
    )
  }
  return (
    <Pressable
      onPress={() => openImage({ uri, label })}
      onLongPress={onLongPress}
      accessibilityRole="imagebutton"
      accessibilityLabel={label}
      accessibilityHint="Opens the image full size"
    >
      <Image source={{ uri }} style={styles.imageThumb} resizeMode="contain" />
    </Pressable>
  )
}

// An image the reply draws (`![alt](/host/path.png)`): read from the host and shown like an attachment.
function MarkdownImage({
  href,
  alt,
  fontScale,
  onLongPress
}: {
  href: string
  alt: string
  fontScale: number
  onLongPress?: () => void
}): React.JSX.Element {
  const source = useContext(MobileNativeChatImageSourceContext)
  const { openImage } = useContext(MobileNativeChatRowOverlaysContext)
  const [load, setLoad] = useState<{ href: string; uri?: string; failed?: true }>({ href })
  useEffect(() => {
    let cancelled = false
    loadChatMarkdownImage(source, href).then(
      (uri) => !cancelled && setLoad({ href, uri }),
      () => !cancelled && setLoad({ href, failed: true })
    )
    return () => {
      cancelled = true
    }
  }, [source, href])
  const label = alt || 'Image'
  const current = load.href === href ? load : { href }
  if (current.failed) {
    return (
      <Text style={[styles.imageRef, { fontSize: TEXT_SIZE * fontScale }]}>🖼 {alt || href}</Text>
    )
  }
  if (!current.uri) {
    return (
      <View style={[styles.imageThumb, styles.imageLoading]}>
        <ActivityIndicator />
      </View>
    )
  }
  const uri = current.uri
  return (
    <Pressable
      onPress={() => openImage({ uri, label })}
      onLongPress={onLongPress}
      accessibilityRole="imagebutton"
      accessibilityLabel={label}
      accessibilityHint="Opens the image full size"
    >
      <Image source={{ uri }} style={styles.imageThumb} resizeMode="contain" />
    </Pressable>
  )
}
