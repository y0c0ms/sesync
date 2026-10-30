// Mirrors the bridge's machine-name rule (sesync machines/store.rs): 1 to 32 of letters, digits, '-', '_' and '.'.
// Code points, not UTF-16 units, so a non-ASCII character becomes one '-' as it does in the bridge.
const MAX_MACHINE_NAME_LENGTH = 32
const FALLBACK_MACHINE_NAME = 'machine'

export function machineNameFor(machineName: string): string {
  const plain = [...machineName].map((char) => (/^[A-Za-z0-9._-]$/.test(char) ? char : '-'))
  const cut = plain.join('').slice(0, MAX_MACHINE_NAME_LENGTH)
  return cut.replace(/^-+|-+$/g, '') || FALLBACK_MACHINE_NAME
}
