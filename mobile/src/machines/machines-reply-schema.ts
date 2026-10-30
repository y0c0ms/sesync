import { z } from 'zod'

// Every field is required by the bridge contract. A reply missing one is unreadable, so it cannot grant or save anything.
export const machineEntrySchema = z.object({
  name: z.string().min(1),
  endpoint: z.string().min(1),
  grantDeviceId: z.string().min(1).nullable()
})

export const machinesListSchema = z.object({ machines: z.array(machineEntrySchema) })

export const machineGrantSchema = z.object({
  deviceId: z.string().min(1),
  deviceToken: z.string().min(1),
  publicKeyB64: z.string().min(1)
})

// The save stands even when the bridge does not answer, so answers is a reading, not a refusal.
export const machineAcceptSchema = z.object({
  name: z.string().min(1),
  answers: z.boolean(),
  error: z.string().nullish()
})

export const machineForgetSchema = z.object({ grantDeviceId: z.string().min(1).nullable() })

export const deviceRevokeSchema = z.object({ revoked: z.literal(true) })

export type MachineEntry = z.output<typeof machineEntrySchema>
export type MachineGrantReply = z.output<typeof machineGrantSchema>
export type MachineAcceptReply = z.output<typeof machineAcceptSchema>
