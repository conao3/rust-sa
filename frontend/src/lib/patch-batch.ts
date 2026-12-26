// The first files of a batch are the topmost ones, so they keep their own
// request and do not wait for the whole diff.
const SINGLE_REQUESTS = 20

interface PatchRequest {
  path: string
  oldPath: string
  resolve: (patch: string) => void
  reject: (err: unknown) => void
}

/** Split a unified diff into its per-file patches, keyed by header line. */
export function splitPatch(diff: string): Map<string, string> {
  const sections = new Map<string, string>()
  let start = diff.startsWith('diff --') ? 0 : diff.indexOf('\ndiff --') + 1
  if (start === 0 && !diff.startsWith('diff --')) return sections
  while (start < diff.length) {
    const next = diff.indexOf('\ndiff --', start) + 1
    const end = next === 0 ? diff.length : next
    const section = diff.slice(start, end)
    const header = section.slice(0, section.search(/\r?\n|$/))
    sections.set(header, (sections.get(header) ?? '') + section)
    start = end
  }
  return sections
}

/**
 * Load the patches of single files. Files requested in the same tick beyond
 * the first few share one request for the whole diff. A file that cannot be
 * found there, such as one with a quoted path, gets its own request.
 */
export function createPatchBatch(
  fetchPatch: (path?: string) => Promise<string>,
): (path: string, oldPath?: string | null) => Promise<string> {
  let queue: PatchRequest[] = []

  const flush = () => {
    const requests = queue
    queue = []
    const single = ({ path, resolve, reject }: PatchRequest) => {
      fetchPatch(path).then(resolve, reject)
    }
    requests.slice(0, SINGLE_REQUESTS).forEach(single)
    const rest = requests.slice(SINGLE_REQUESTS)
    if (rest.length === 0) return
    fetchPatch().then(
      (diff) => {
        const sections = splitPatch(diff)
        for (const request of rest) {
          const patch = sections.get(`diff --git a/${request.oldPath} b/${request.path}`)
          if (patch === undefined) single(request)
          else request.resolve(patch)
        }
      },
      () => rest.forEach(single),
    )
  }

  return (path, oldPath) =>
    new Promise((resolve, reject) => {
      if (queue.length === 0) queueMicrotask(flush)
      queue.push({ path, oldPath: oldPath ?? path, resolve, reject })
    })
}
