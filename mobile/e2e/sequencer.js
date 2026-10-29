// The bridge and its pane are shared for the whole run, so spec order matters:
// - FIRST: specs that read the seeded pane output must run before any spec types into that pane (chat-send and
//   others scroll the seed off), so they go first, in this order.
// - LAST: specs that revoke the paired device end the pairing every later spec needs, so they go last.
//   conversation-resume closes the seeded conversation's tab, so it runs after every spec that opens it.
//   omp-ask-cancel aborts the seeded conversation's turn, so it runs after conversation-resume and before revoked.
// Everything else keeps a stable path order in between.
const FIRST = ['pair.e2e.js', 'host-list.e2e.js', 'session-terminal.e2e.js']
const LAST = [/conversation-resume\.e2e\.js$/, /omp-ask-cancel\.e2e\.js$/, /revoked\.e2e\.js$/]

function rank(testPath) {
  const name = testPath.split('/').pop()
  const first = FIRST.indexOf(name)
  if (first !== -1) {
    return [0, first]
  }
  if (LAST.some((pattern) => pattern.test(testPath))) {
    return [2, 0]
  }
  return [1, 0]
}

class OrderedSequencer {
  sort(tests) {
    return [...tests].sort((a, b) => {
      const [groupA, indexA] = rank(a.path)
      const [groupB, indexB] = rank(b.path)
      return groupA - groupB || indexA - indexB || a.path.localeCompare(b.path)
    })
  }

  // Jest calls this after each run; order is fixed, so there is no duration cache to keep.
  cacheResults() {}
}

module.exports = OrderedSequencer
