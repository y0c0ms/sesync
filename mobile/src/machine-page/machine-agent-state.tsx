import { useEffect, useState } from 'react'
import { Animated, Text, View } from 'react-native'
import type { LivePaneState } from './machine-live-panes'
import { machinePageStyles as styles } from './machine-page-styles'

// Working pulses as a filled dot, waiting is a ring, idle a grey dot; the word follows in dim text.
export function AgentStateMark({ state }: { state: LivePaneState }) {
  const [opacity] = useState(() => new Animated.Value(1))
  useEffect(() => {
    if (state !== 'working') {
      return
    }
    const pulse = Animated.loop(
      Animated.sequence([
        Animated.timing(opacity, { toValue: 0.25, duration: 800, useNativeDriver: true }),
        Animated.timing(opacity, { toValue: 1, duration: 800, useNativeDriver: true })
      ])
    )
    pulse.start()
    return () => pulse.stop()
  }, [opacity, state])

  return (
    <View style={styles.stateRow}>
      {state === 'working' ? (
        <Animated.View
          accessibilityLabel="working"
          style={[styles.stateDot, styles.stateDotWorking, { opacity }]}
        />
      ) : state === 'waiting' ? (
        <View accessibilityLabel="waiting" style={styles.stateDotWaiting} />
      ) : (
        <View accessibilityLabel="idle" style={[styles.stateDot, styles.stateDotIdle]} />
      )}
      <Text style={styles.stateText}>{state}</Text>
    </View>
  )
}
