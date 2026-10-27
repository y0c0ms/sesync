import { z } from 'zod'
import { AGENT_STATUS_STATES } from '../../../src/shared/agent-status-types'

// Mirror MobileNotificationDispatchEvent (src/main/runtime/runtime-mobile-notification-controller.ts). Known fields are typed; unknown additive fields pass through untouched.
export const desktopNotificationFrameSchema = z.looseObject({
  type: z.literal('notification'),
  source: z.string(),
  title: z.string(),
  body: z.string(),
  worktreeId: z.string().optional(),
  paneKey: z.string().optional(),
  executionHost: z.string().optional(),
  notificationId: z.string().optional(),
  notificationSeq: z.number().int().nonnegative().optional(),
  notificationEpoch: z.string().optional(),
  agentState: z.enum(AGENT_STATUS_STATES).optional(),
  emittedAt: z.number().optional()
})

// Mirror MobileNotificationDismissEvent. dismissedDelivery names the delivery being dismissed when present.
export const desktopDismissFrameSchema = z.looseObject({
  type: z.literal('dismiss'),
  notificationId: z.string(),
  notificationSeq: z.number().int().nonnegative().optional(),
  notificationEpoch: z.string().optional(),
  dismissedDelivery: z
    .looseObject({
      notificationId: z.string(),
      notificationEpoch: z.string(),
      notificationSeq: z.number().int().nonnegative()
    })
    .optional()
})

export type DesktopNotificationFrame = z.infer<typeof desktopNotificationFrameSchema>
export type DesktopDismissFrame = z.infer<typeof desktopDismissFrameSchema>

// Fail closed: a frame that does not match the contract is dropped rather than shown with guessed fields.
export function parseDesktopNotificationFrame(raw: unknown): DesktopNotificationFrame | null {
  const parsed = desktopNotificationFrameSchema.safeParse(raw)
  return parsed.success ? parsed.data : null
}

export function parseDesktopDismissFrame(raw: unknown): DesktopDismissFrame | null {
  const parsed = desktopDismissFrameSchema.safeParse(raw)
  return parsed.success ? parsed.data : null
}
