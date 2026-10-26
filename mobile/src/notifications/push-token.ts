import type {
  MobilePushApnsEnvironment,
  MobilePushPlatform
} from '../../../src/shared/mobile-push-contract'

// Remote push is disabled in Agent Hub: no APNs/FCM token is requested and nothing is registered with a push gateway.
// Local notifications are unaffected. The functions keep their shape and always report "no token".

export type MobilePushToken = {
  readonly platform: MobilePushPlatform
  readonly token: string
  readonly apnsEnvironment?: MobilePushApnsEnvironment
}

export async function getDevicePushToken(): Promise<MobilePushToken | null> {
  return null
}

export function addPushTokenListener(_listener: (token: MobilePushToken) => void): () => void {
  return () => {}
}
