import { Image } from 'react-native'

// Agent Hub's mark (the diving-helmet octopus) in place of Orca's; the name stays so the
// upstream call sites replay unchanged. Source: ~/projects/icon-gen/final/build.py.
const MARK = require('../../assets/brand-mark.png')
const MARK_ASPECT = 247 / 256

// Callers size for Orca's wide wordmark (1.57:1). The octopus is nearly square, so it is drawn
// taller to cover about the same area: (1.57 / MARK_ASPECT)^0.5 ≈ 1.28.
const SQUARE_MARK_SCALE = Math.sqrt(318.6 / 202.67 / MARK_ASPECT)

type Props = {
  size?: number
}

export function OrcaLogo({ size = 24 }: Props) {
  const height = Math.round(size * SQUARE_MARK_SCALE)
  return (
    <Image
      source={MARK}
      style={{ width: height * MARK_ASPECT, height }}
      resizeMode="contain"
      accessibilityIgnoresInvertColors
    />
  )
}
