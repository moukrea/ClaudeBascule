import { expect, test } from 'claude-code/testing'

const OLD = 'https://claude.ai/code/artifact/11111111-1111-4111-8111-111111111111'
const NEW = 'https://claude.ai/code/artifact/22222222-2222-4222-8222-222222222222'
const there = (url: string, version = 'v2') => ({ result: { url, version }, text: `Published at ${url}` })
const read = (ver: string) => ({ result: { read: { code: 200 }, artifactRead: { ver } }, text: '<html>' })

/** What Claude Code would tell the person before it changes the page, by who can see it. */
const before = (seen: string) =>
  `Claude wants to publish "p.html", uploading it to claude.ai (Anthropic's servers) to host as the page "Plan", replacing the page "Old". ${seen}\n\nreplacing: ${OLD}`
const ALONE = 'It stays private to you until you share it.'

/**
 * Run the module on these jobs: the calls of the Artifact tool, given `answers` in turn, and the files written.
 * `seen`: who can see a page it would change. `stop`: how many pages are done with when the run is stopped.
 */
async function run($: any, on: any, jobs: any[] | null, answers: any[], { tools = ['Read', 'Artifact'], seen = ALONE, stop = Infinity } = {}) {
  const calls: any[] = []
  const files: Record<string, any> = {}
  const folder: Record<string, any> = jobs ? { 'jobs.json': jobs.map((_, i) => `${i}`) } : {}
  for (const [i, job] of (jobs ?? []).entries()) folder[`in/${i}.json`] = job
  on('session.start', () => ({ cwd: '/stage' }))
  on('tool.list', () => ({ value: tools.map((name) => ({ name, description: '', mcp: false })) }))
  on('fs.read', ($: any, e: any) => {
    const name = String(e.path).replace(/^.*?(jobs\.json|in\/\d+\.json|stop)$/, '$1')
    if (name === 'stop' && Object.keys(files).length > stop) return { value: '' }
    if (!(name in folder)) throw new Error(`ENOENT ${e.path}`)
    return { value: JSON.stringify(folder[name]) }
  })
  on('fs.write', ($: any, e: any) => {
    files[String(e.path).split('/').pop() as string] = JSON.parse(e.text)
    return { value: undefined }
  })
  on('tool.call', ($: any, e: any) => {
    const { tool, tool_use_id, agentId, ...input } = e
    calls.push(input)
    const next = answers.shift()
    if (next instanceof Error) throw next
    return next
  })
  // The module's own calls run; what it asks about one (no call of that id) is what a person would read.
  on('tool.check', ($: any, e: any) =>
    e.tool_use_id === undefined && seen ? { decision: 'ask', reason: before(seen) } : { decision: 'allow' })
  await $.session.start({ surface: null, isInteractive: false, cwd: '/stage' })
  return { calls, files }
}

test('each page goes with what it was given, and its answer is written', async ($, on) => {
  const input = { file_path: '/stage/pages/0/plan.html', icon: 'map', files: { 'a.css': '/stage/pages/0/files/0.css' } }
  const { calls, files } = await run($, on, [{ input, update: null, version: null }, { input: { file_path: '/stage/pages/1/b.html' } }],
    [there(NEW), { result: 'Error: deploy 413', text: 'deploy 413: too big', isError: true }])
  expect(calls).toEqual([input, { file_path: '/stage/pages/1/b.html' }])
  expect(files).toEqual({
    'started.json': {},
    '0.json': { url: NEW, version: 'v2' },
    '1.json': { error: 'deploy 413: too big' },
    'done.json': {},
  })
})

test("the account's own page is read, then updated at its link", async ($, on) => {
  const input = { file_path: '/p.html', files: { 'a.css': '/a.css' } }
  const { calls, files } = await run($, on, [{ input, update: OLD, version: 'v1' }],
    [read('v1'), { result: { files: [] }, text: '' }, there(OLD)])
  expect(calls).toEqual([
    { action: 'read', url: OLD },
    { action: 'list_files', url: OLD },
    { ...input, url: OLD },
  ])
  expect(files['0.json']).toEqual({ url: OLD, version: 'v2' })
})

test('a page changed there since, or deleted there, is left alone', async ($, on) => {
  const gone = { result: { read: { code: 404 } }, text: 'artifact not found' }
  const job = { input: { file_path: '/p.html' }, update: OLD, version: 'v1' }
  const { calls, files } = await run($, on, [job, job], [read('v3'), gone])
  expect(calls.length).toBe(2)
  expect(files['0.json']).toEqual({ changed: true, version: 'v3' })
  expect(files['1.json']).toEqual({ gone: true, error: 'artifact not found' })
})

test("a page others may see is the person's to change", async ($, on) => {
  const job = { input: { file_path: '/p.html' }, update: OLD, version: 'v1' }
  const { calls, files } = await run($, on, [job], [read('v1'), there(OLD)],
    { seen: "It's shared with your organization, and viewers see updates immediately." })
  expect(calls).toEqual([{ action: 'read', url: OLD }])
  expect(files['0.json']).toEqual({ shared: true })
})

for (const [name, seen] of [['cannot tell', "Its share status couldn't be confirmed."], ['says nothing', '']])
  test(`nor is one that Claude Code ${name} of`, async ($, on) => {
    const job = { input: { file_path: '/p.html' }, update: OLD, version: 'v1' }
    const { calls, files } = await run($, on, [job], [read('v1'), there(OLD)], { seen })
    expect(calls.length).toBe(1)
    expect(files['0.json']).toEqual({ shared: true })
  })

test('a run that is stopped ends after the page under way', async ($, on) => {
  const jobs = ['a', 'b', 'c'].map((n) => ({ input: { file_path: `/${n}.html` } }))
  const { calls, files } = await run($, on, jobs, [there(NEW), there(NEW), there(NEW)], { stop: 1 })
  expect(calls.length).toBe(1)
  expect(Object.keys(files)).toEqual(['started.json', '0.json', 'done.json'])
})

test('a refusal or a failure of one page does not stop the next', async ($, on) => {
  const jobs = ['a', 'b', 'c'].map((n) => ({ input: { file_path: `/${n}.html` } }))
  const { files } = await run($, on, jobs, [{ deny: 'not now' }, new Error('worker gone'), there(NEW)])
  expect(files['0.json']).toEqual({ error: 'not now' })
  expect(typeof files['1.json'].error).toBe('string')
  expect(files['2.json'].url).toBe(NEW)
})

test('a Claude Code without the tool says so', async ($, on) => {
  const { calls, files } = await run($, on, [{ input: { file_path: '/p.html' } }], [], { tools: ['Read'] })
  expect(calls.length).toBe(0)
  expect(files['done.json']).toEqual({ no_tool: true })
})

test('nothing happens in a session that is not one of these runs', async ($, on) => {
  const { calls, files } = await run($, on, null, [there(NEW)])
  expect([calls.length, Object.keys(files).length]).toEqual([0, 0])
})
