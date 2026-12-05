// Last path segment, so a folder reads as its name on a row; accepts POSIX and Windows separators.
export function folderLabel(path: string): string {
  const segments = path.split(/[\\/]/).filter((segment) => segment.length > 0)
  return segments[segments.length - 1] ?? path
}
