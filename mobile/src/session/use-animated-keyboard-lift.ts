import { useEffect, useRef } from 'react'
import { Animated, Easing } from 'react-native'

/** In: quick enough to stay with the keyboard. Out: a touch slower, so the reclaimed height glides. */
const SHOW_MS = 170
const HIDE_MS = 220

/**
 * The keyboard lift as an animated value: the dock and the terminal pane translate with the
 * keyboard instead of jumping, and land back at zero (full height) when it closes.
 *
 * Native driver: only transform is animated, so nothing re-renders per frame.
 */
export function useAnimatedKeyboardLift(keyboardLift: number): Animated.Value {
  const value = useRef(new Animated.Value(keyboardLift)).current
  useEffect(() => {
    const animation = Animated.timing(value, {
      toValue: Math.max(0, keyboardLift),
      duration: keyboardLift > 0 ? SHOW_MS : HIDE_MS,
      easing: keyboardLift > 0 ? Easing.out(Easing.quad) : Easing.out(Easing.cubic),
      useNativeDriver: true
    })
    animation.start()
    return () => animation.stop()
  }, [keyboardLift, value])
  return value
}

/** `translateY: -lift`, as an animated style for `useAnimatedKeyboardLift`. */
export function keyboardLiftTransform(lift: Animated.Value) {
  return {
    transform: [{ translateY: lift.interpolate({ inputRange: [0, 1], outputRange: [0, -1] }) }]
  }
}
