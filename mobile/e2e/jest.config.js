const path = require('path')

/** @type {import('@jest/types').Config.InitialOptions} */
module.exports = {
  rootDir: '..',
  testMatch: ['<rootDir>/e2e/**/*.e2e.js'],
  // The app runs the pairing, sync and terminal stream against one live fixture backend: one spec at a time.
  testTimeout: 120000,
  maxWorkers: 1,
  testSequencer: path.join(__dirname, 'sequencer.js'),
  globalSetup: 'detox/runners/jest/globalSetup',
  globalTeardown: 'detox/runners/jest/globalTeardown',
  reporters: ['detox/runners/jest/reporter'],
  testEnvironment: 'detox/runners/jest/testEnvironment',
  verbose: true
}
