// Publishes pages again under the account Claude Code is signed in with (docs/internals.md,
// « Artifacts after a switch »).
//
// Claude Bascule's service loads this module, and nothing else, in a `claude -p` run of its own that is
// given no prompt: no model is asked anything, so nothing is spent on the account's usage. The pages are
// published by Claude Code itself, through its Artifact tool. The run's folder holds `jobs.json` (the
// jobs' names, in order), `in/<job>.json` (what to publish) and, as soon as each page is done with,
// `out/<job>.json` (what became of it): a run that is cut short loses none. Once `stop` is there, no other
// page goes: Claude Code moves to another account. No credential and no page content passes through this
// module.

const TOOL = 'Artifact'

export function register(on) {
  on('session.start', async ($, e, next) => {
    const started = await next(e)
    await publishAll($)
    return started
  })
}

async function publishAll($) {
  const read = async (path) => JSON.parse(await $.fs.read(path))
  const jobs = await read('jobs.json').catch(() => null)
  if (!jobs) return
  const write = (name, value) => $.fs.write(`out/${name}.json`, JSON.stringify(value))
  await write('started', {})
  const tools = await $.tool.list()
  if (!tools.some((t) => t.name === TOOL)) {
    await write('done', { no_tool: true })
    return
  }
  const stopped = () => $.fs.read('stop').then(() => true, () => false)
  for (const id of jobs) {
    if (await stopped()) break
    await write(id, await publish($, await read(`in/${id}.json`)))
  }
  await write('done', {})
}

/**
 * One page: `{ url, version }` once it is there, `{ gone }` when the artifact to update is no longer
 * there, `{ changed }` when somebody changed it since, `{ shared }` when others may see it, `{ error }`
 * otherwise.
 */
async function publish($, job) {
  const input = { ...job.input }
  if (job.update) {
    // Claude Code publishes over an artifact only once this run has read it.
    const read = await ask($, { action: 'read', url: job.update })
    const live = read.result && read.result.artifactRead && read.result.artifactRead.ver
    if (!live) {
      const code = read.result && read.result.read && read.result.read.code
      return code === 404 || code === 410 ? { gone: true, error: read.text } : { error: read.text }
    }
    if (job.version && job.version !== live) return { changed: true, version: live }
    // Nor over a file it has not seen listed. A page without files has no list: nothing is lost then.
    if (input.files) await ask($, { action: 'list_files', url: job.update })
    input.url = job.update
    if (!(await onlyTheirs($, input))) return { shared: true }
  }
  const r = await ask($, input)
  const url = r.result && r.result.url
  return url ? { url, version: r.result.version ?? null } : { error: r.text }
}

/**
 * Whether nobody but the account's owner sees the artifact this call changes, by what Claude Code would tell
 * them before it did: « …, replacing the page "Plan". It stays private to you until you share it. » Where it is
 * shared, or Claude Code cannot tell, that is theirs to decide, and nobody is there to ask.
 */
async function onlyTheirs($, input) {
  try {
    const { reason } = await $.tool.check({ tool: TOOL, input })
    // After the titles, which are the pages' own words.
    const said = String(reason)
    return said.slice(said.lastIndexOf('"')).includes('stays private to you')
  } catch {
    return false
  }
}

/** A call of the tool: its typed result when it answered, what it said when it refused. */
async function ask($, input) {
  try {
    const r = await $.tool.call({ tool: TOOL, ...input })
    if (r.deny !== undefined) return { text: r.deny }
    if (r.isError) return { text: r.text ?? String(r.result) }
    return { result: r.result, text: r.text ?? '' }
  } catch (error) {
    return { text: String((error && error.message) || error) }
  }
}
