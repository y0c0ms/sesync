import type { PhrasingContent, Table } from 'mdast'
import { useState } from 'react'
import {
  Modal,
  Pressable,
  ScrollView,
  Text as NativeText,
  View,
  useWindowDimensions
} from 'react-native'
import { useWindowSafeAreaInsets } from '../layout/side-safe-area'
import { spacing } from '../theme/mobile-theme'
import { renderInline, type MarkdownInlineContext } from './mobile-markdown-inline'
import {
  mobileMarkdownTableLayout,
  mobileMarkdownTableNaturalWidths,
  type MarkdownTableLayout
} from './mobile-markdown-table-layout'
import { scaledMarkdownText, styles } from './mobile-markdown-styles'
import { MarkdownText } from './mobile-markdown-text'
import { MarkdownTextContext, type MarkdownTextSetup } from './mobile-markdown-text-setup'

export type MarkdownTableCell = { text: string; children: readonly PhrasingContent[] }

type MarkdownTableProps = {
  /** Header row first. `text` is the drawn text the layout measures; `children` render the cell. */
  rows: readonly (readonly MarkdownTableCell[])[]
  align: Table['align']
  /** The reader's zoom, which scales the cell text. */
  textScale: number
  inline: MarkdownInlineContext
}

// The full-screen viewer exists to select text, so its spans opt out of the transcript's Android override.
const SELECTABLE_TEXT: MarkdownTextSetup = { TextComponent: NativeText, androidTranscript: false }
// The table's left border sits outside its cells, and Yoga rounds column edges to whole pixels: together they
// reserve 2dp, so no cell edge reaches the clip and a fully visible cell stays fully visible.
const TABLE_CHROME = 2

/** A table that fits the width, stacks into cards, or scrolls; long press opens it full screen. Cells are not
 *  selectable inline: a selectable span takes the touch that a horizontal pan needs. */
export function MarkdownTable(props: MarkdownTableProps): React.JSX.Element {
  const { rows, align, textScale, inline } = props
  const { fontScale } = useWindowDimensions()
  const [availableWidth, setAvailableWidth] = useState(0)
  const [viewerOpen, setViewerOpen] = useState(false)
  // The system font scale grows the drawn text as the zoom does, so the layout measures with both.
  const drawnScale = textScale * fontScale
  const texts = rows.map((cells) => cells.map((cell) => cell.text))
  const naturalWidths = mobileMarkdownTableNaturalWidths(texts, drawnScale)
  // Until the container is measured, the natural widths scroll rather than clip.
  const layout: MarkdownTableLayout =
    availableWidth > 0
      ? mobileMarkdownTableLayout({
          rows: texts,
          availableWidth: availableWidth - TABLE_CHROME,
          textScale: drawnScale
        })
      : { mode: 'scroll', widths: naturalWidths }
  return (
    <View onLayout={(event) => setAvailableWidth(event.nativeEvent.layout.width)}>
      <Pressable
        onLongPress={() => setViewerOpen(true)}
        accessibilityHint="Long press to open the table full screen"
      >
        <TableBody
          layout={layout}
          rows={rows}
          align={align}
          textScale={textScale}
          inline={inline}
        />
      </Pressable>
      {viewerOpen ? (
        <MarkdownTableViewer
          rows={rows}
          align={align}
          widths={naturalWidths}
          textScale={textScale}
          inline={inline}
          onClose={() => setViewerOpen(false)}
        />
      ) : null}
    </View>
  )
}

function TableBody({
  layout,
  rows,
  align,
  textScale,
  inline
}: MarkdownTableProps & { layout: MarkdownTableLayout }): React.JSX.Element {
  if (layout.mode === 'stacked') {
    return <StackedRows rows={rows} textScale={textScale} inline={inline} />
  }
  const grid = (
    <TableGrid
      rows={rows}
      align={align}
      widths={layout.widths}
      textScale={textScale}
      inline={inline}
      selectable={false}
    />
  )
  return layout.mode === 'scroll' ? (
    <ScrollView horizontal showsHorizontalScrollIndicator>
      {grid}
    </ScrollView>
  ) : (
    grid
  )
}

type TableGridProps = MarkdownTableProps & { widths: number[]; selectable: boolean }

function TableGrid({
  rows,
  align,
  widths,
  textScale,
  inline,
  selectable
}: TableGridProps): React.JSX.Element {
  return (
    <View style={styles.table}>
      {rows.map((cells, rowIndex) => (
        <View key={rowIndex} style={styles.tableRow}>
          {widths.map((width, column) => (
            <MarkdownText
              key={column}
              selectable={selectable}
              style={[
                styles.tableCell,
                rowIndex === 0 ? styles.tableHeader : null,
                scaledMarkdownText(styles.tableCell, textScale),
                { width, textAlign: align?.[column] ?? 'left' }
              ]}
            >
              {renderInline(cells[column]?.children ?? [], inline)}
            </MarkdownText>
          ))}
        </View>
      ))}
    </View>
  )
}

/** Each data row as its own card, one `Header: value` line per column. */
function StackedRows({
  rows,
  textScale,
  inline
}: Pick<MarkdownTableProps, 'rows' | 'textScale' | 'inline'>): React.JSX.Element {
  const [header = [], ...body] = rows
  return (
    <View style={styles.tableStack}>
      {body.map((cells, rowIndex) => (
        <View key={rowIndex} style={styles.tableCard}>
          {header.map((label, column) => (
            <MarkdownText
              key={column}
              selectable={false}
              style={[
                styles.tableCardField,
                column > 0 ? styles.tableCardDivider : null,
                scaledMarkdownText(styles.tableCardField, textScale)
              ]}
            >
              {label.text ? (
                <NativeText style={styles.tableCardLabel}>{`${label.text}: `}</NativeText>
              ) : null}
              {renderInline(cells[column]?.children ?? [], inline)}
            </MarkdownText>
          ))}
        </View>
      ))}
    </View>
  )
}

/** The whole table at natural widths, scrolling both ways, with selectable text. Rendered by a Modal, so it
 *  sits outside the long-press target. */
function MarkdownTableViewer({
  rows,
  align,
  widths,
  textScale,
  inline,
  onClose
}: Pick<MarkdownTableProps, 'rows' | 'align' | 'textScale' | 'inline'> & {
  widths: number[]
  onClose: () => void
}): React.JSX.Element {
  const insets = useWindowSafeAreaInsets()
  return (
    <Modal visible animationType="fade" onRequestClose={onClose}>
      <MarkdownTextContext.Provider value={SELECTABLE_TEXT}>
        <View style={styles.tableViewer}>
          <View style={[styles.tableViewerBar, { paddingTop: insets.top + spacing.sm }]}>
            <Pressable
              style={styles.tableViewerClose}
              onPress={onClose}
              hitSlop={12}
              accessibilityRole="button"
              accessibilityLabel="Close table"
            >
              <NativeText style={styles.tableViewerCloseLabel}>Close</NativeText>
            </Pressable>
          </View>
          <ScrollView contentContainerStyle={styles.tableViewerContent}>
            <ScrollView horizontal showsHorizontalScrollIndicator>
              <TableGrid
                rows={rows}
                align={align}
                widths={widths}
                textScale={textScale}
                inline={inline}
                selectable
              />
            </ScrollView>
          </ScrollView>
        </View>
      </MarkdownTextContext.Provider>
    </Modal>
  )
}
