import type { ReactNode } from 'react'
import Svg, { Circle, Ellipse, Path } from 'react-native-svg'

// Line icons from the v3 machine page mock: 24-unit viewBox, 1.5 stroke, drawn in currentColor.
export type MachineLineIconName =
  | 'spidair'
  | 'omp'
  | 'pi'
  | 'claude'
  | 'shell'
  | 'search'
  | 'back'
  | 'plus'
  | 'chevron'

const HARNESS_LINE_ICONS = ['spidair', 'omp', 'pi', 'claude', 'shell'] as const
type HarnessLineIconName = (typeof HARNESS_LINE_ICONS)[number]

function isHarnessLineIcon(harness: string): harness is HarnessLineIconName {
  return HARNESS_LINE_ICONS.some((icon) => icon === harness)
}

export function MachineLineIcon({
  name,
  size,
  color
}: {
  name: MachineLineIconName
  size: number
  color: string
}) {
  return (
    <Svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke={color}
      strokeWidth={1.5}
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      {LINE_ICON_PARTS[name]}
    </Svg>
  )
}

const LINE_ICON_PARTS: Record<MachineLineIconName, ReactNode> = {
  spidair: (
    <>
      <Ellipse cx={12} cy={13.5} rx={3} ry={4} />
      <Circle cx={12} cy={8} r={2} />
      <Path d="M9.2 11.5 5 8.5 3.5 4.5M14.8 11.5 19 8.5l1.5-4M9 13.5H4.5L2.5 11M15 13.5h4.5l2-2.5M9.3 15.5 5.5 18.5 4.5 21.5M14.7 15.5l3.8 3 1 3" />
    </>
  ),
  omp: (
    <>
      <Circle cx={12} cy={12} r={9} />
      <Path d="M7.5 9h9M10 9v7M14 9v5.5c0 1 .6 1.5 1.5 1.5" />
    </>
  ),
  pi: <Path d="M5 8h14M9 8v10M15 8v8c0 1.3.8 2 2 2" />,
  claude: <Path d="M12 3v18M3 12h18M5.6 5.6l12.8 12.8M18.4 5.6 5.6 18.4" />,
  shell: <Path d="m5 8 4 4-4 4M11 16h8" />,
  search: (
    <>
      <Circle cx={10.5} cy={10.5} r={6} />
      <Path d="m15 15 5 5" />
    </>
  ),
  back: <Path d="m14.5 5-7 7 7 7" />,
  plus: <Path d="M12 5v14M5 12h14" />,
  chevron: <Path d="m9.5 6 6 6-6 6" />
}

// OpenCode's official mark from opencode.ai/brand, dark variant, unmodified: no recolour, stroke or outline.
// Sizes are whole pixels at the brand's 4:5 ratio; the 16x20 minimum is their smallest allowed size.
export function OpenCodeLogo({ size }: { size: 16 | 32 }) {
  return (
    <Svg width={size} height={size * 1.25} viewBox="0 0 240 300" fill="none">
      <Path d="M180 240H60V120H180V240Z" fill="#EEEEEE" fillOpacity={0.28} />
      <Path d="M180 60H60V240H180V60ZM240 300H0V0H240V300Z" fill="#EEEEEE" />
    </Svg>
  )
}

// Sizes are the pixel sizes the page draws icons at; the logo keeps its 4:5 ratio at each.
export function HarnessIcon({
  harness,
  size,
  color
}: {
  harness: string
  size: 16 | 32
  color: string
}) {
  if (harness === 'opencode') {
    return <OpenCodeLogo size={size} />
  }
  if (isHarnessLineIcon(harness)) {
    return <MachineLineIcon name={harness} size={size} color={color} />
  }
  return <FallbackHarnessMark size={size} color={color} />
}

function FallbackHarnessMark({ size, color }: { size: number; color: string }) {
  return (
    <Svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke={color}
      strokeWidth={1.5}
    >
      <Path d="M9 9h6v6H9z" />
    </Svg>
  )
}
