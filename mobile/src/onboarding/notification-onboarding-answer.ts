import { savePushNotificationsEnabled } from '../storage/preferences'
import { setRemotePushEnabled } from '../notifications/push-registration'

// Records the notifications step's answer. Where remote push is shown, its setup also saves the answer. Where it is
// hidden (Agent Hub), the answer is saved alone: an unsaved "Not now" leaves the step unanswered, so it is offered again
// on every launch.
export async function recordNotificationOnboardingAnswer(args: {
  enabled: boolean
  remotePushShown: boolean
}): Promise<void> {
  if (args.remotePushShown) {
    await setRemotePushEnabled(args.enabled)
    return
  }
  await savePushNotificationsEnabled(args.enabled)
}
