// Display names; OpenCode is the product's own spelling, every other harness id is already its name.
export function harnessLabel(harness: string): string {
  return harness === 'opencode' ? 'OpenCode' : harness
}
