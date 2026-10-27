import { beforeEach, describe, expect, it, vi } from 'vitest'

const storage = vi.hoisted(() => new Map<string, string>())
const remotePush = vi.hoisted(() => ({ setRemotePushEnabled: vi.fn(async (_enabled: boolean) => {}) }))

vi.mock('@react-native-async-storage/async-storage', () => ({
  default: {
    getItem: async (key: string) => storage.get(key) ?? null,
    setItem: async (key: string, value: string) => {
      storage.set(key, value)
    }
  }
}))
vi.mock('../notifications/push-registration', () => ({
  setRemotePushEnabled: remotePush.setRemotePushEnabled
}))

import { readPushNotificationsPreference } from '../storage/preferences'
import { shouldPresentNotificationOptIn } from '../notifications/notification-opt-in-gate'
import { recordNotificationOnboardingAnswer } from './notification-onboarding-answer'

describe('recordNotificationOnboardingAnswer', () => {
  beforeEach(() => {
    storage.clear()
    remotePush.setRemotePushEnabled.mockClear()
  })

  it('saves "Not now" when remote push is hidden, so the step is not offered again', async () => {
    await recordNotificationOnboardingAnswer({ enabled: false, remotePushShown: false })

    expect(await readPushNotificationsPreference()).toEqual({ value: false, loaded: true })
    expect(await shouldPresentNotificationOptIn()).toBe(false)
    expect(remotePush.setRemotePushEnabled).not.toHaveBeenCalled()
  })

  it('saves an enable answer when remote push is hidden', async () => {
    await recordNotificationOnboardingAnswer({ enabled: true, remotePushShown: false })

    expect(await readPushNotificationsPreference()).toEqual({ value: true, loaded: true })
    expect(remotePush.setRemotePushEnabled).not.toHaveBeenCalled()
  })

  it('hands the answer to remote push setup when remote push is shown', async () => {
    await recordNotificationOnboardingAnswer({ enabled: false, remotePushShown: true })

    expect(remotePush.setRemotePushEnabled).toHaveBeenCalledWith(false)
    expect(remotePush.setRemotePushEnabled).toHaveBeenCalledOnce()
  })
})
