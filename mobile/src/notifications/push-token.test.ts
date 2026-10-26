import { describe, expect, it } from 'vitest'
import { addPushTokenListener, getDevicePushToken } from './push-token'

describe('remote push token (disabled in Agent Hub)', () => {
  it('never mints an APNs or FCM token', async () => {
    await expect(getDevicePushToken()).resolves.toBeNull()
  })

  it('subscribes to nothing and returns a safe teardown', () => {
    const seen: unknown[] = []
    const teardown = addPushTokenListener((token) => seen.push(token))
    expect(() => teardown()).not.toThrow()
    expect(seen).toEqual([])
  })
})
