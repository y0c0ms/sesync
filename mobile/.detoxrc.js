// Detox config for the Agent Hub E2E run. The APKs are built by fork/android/build.sh with AGENTHUB_E2E=1 and
// placed in E2E_APK_DIR by fork/e2e/run.sh; this file does not build anything.
const path = require('path')

const apkDir = process.env.E2E_APK_DIR
if (!apkDir) {
  throw new Error('E2E_APK_DIR is not set; run fork/e2e/run.sh test (see fork/e2e/run.sh)')
}

/** @type {Detox.DetoxConfig} */
module.exports = {
  testRunner: {
    args: {
      $0: 'jest',
      config: 'e2e/jest.config.js'
    },
    jest: {
      setupTimeout: 120000
    }
  },
  apps: {
    'android.release': {
      type: 'android.apk',
      binaryPath: path.join(apkDir, 'agenthub-e2e.apk'),
      testBinaryPath: path.join(apkDir, 'agenthub-e2e-androidTest.apk')
    }
  },
  devices: {
    emulator: {
      type: 'android.emulator',
      device: {
        avdName: 'agenthub-e2e'
      }
    }
  },
  configurations: {
    'android.emu.release': {
      device: 'emulator',
      app: 'android.release'
    }
  }
}
