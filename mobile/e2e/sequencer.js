// Specs that revoke the paired device end the pairing that every later spec needs (the bridge is shared for the whole
// run), so they run after the rest. Everything else keeps a stable path order.
const REVOKES_PAIRING = /revoked\.e2e\.js$/

class RevokesLastSequencer {
  sort(tests) {
    return [...tests].sort(
      (a, b) =>
        Number(REVOKES_PAIRING.test(a.path)) - Number(REVOKES_PAIRING.test(b.path)) ||
        a.path.localeCompare(b.path)
    )
  }

  // Jest calls this after each run; order is fixed by path, so there is no duration cache to keep.
  cacheResults() {}
}

module.exports = RevokesLastSequencer
