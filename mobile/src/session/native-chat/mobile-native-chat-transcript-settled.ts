// A never-read transcript cannot prove that a dismissed prompt cleared.
export function isTranscriptSettled(session: {
  readonly status: string
  readonly messages: readonly unknown[]
}): boolean {
  return session.status === 'ready' || (session.status === 'error' && session.messages.length > 0)
}
