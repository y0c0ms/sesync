const { withAndroidManifest, AndroidConfig } = require('expo/config-plugins')

// The window must not resize for the keyboard. With adjustResize the OS shrinks the window when
// the keyboard opens; on some devices it never restores it, which leaves the terminal laid out in
// the top part of the screen with an empty band exactly a keyboard high beneath it. With
// adjustNothing the window keeps its height: the app lifts the dock and the terminal pane itself
// (Keyboard events give the exact height), and when the keyboard closes there is nothing to
// restore.
const WINDOW_SOFT_INPUT_MODE = 'adjustNothing'

module.exports = function withAndroidSoftInput(config) {
  return withAndroidManifest(config, (cfg) => {
    const activity = AndroidConfig.Manifest.getMainActivityOrThrow(cfg.modResults)
    activity.$['android:windowSoftInputMode'] = WINDOW_SOFT_INPUT_MODE
    return cfg
  })
}
