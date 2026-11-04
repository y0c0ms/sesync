// The sesync bridge lists this in status.get `capabilities` when it serves the transfer.* methods (docs/BRIDGE.md,
// "File transfer" in the sesync repository). An Orca desktop host and older bridges omit it.
export const MOBILE_FILE_TRANSFER_CAPABILITY = 'sesync.file-transfer.v1'

/**
 * Whether the composer offers Send file. Only a terminal-backed chat: a structured agent session has its own Files
 * action and keeps its own upload path. The host must list the capability, because calling transfer.* on a host
 * without it fails with a method error the user cannot act on.
 */
export function mobileFileTransferOffered(args: {
  readonly hostCapabilities: readonly string[] | undefined
  readonly structuredNativeChat: boolean
}): boolean {
  return (
    !args.structuredNativeChat &&
    args.hostCapabilities?.includes(MOBILE_FILE_TRANSFER_CAPABILITY) === true
  )
}
