// The session's pages (artifacts) once Claude Code uses another account (docs/internals.md « Artifacts after a
// switch »). An account has its own link for a page, and can neither open nor change the page by the link of another
// account: a model that goes on with that one fails, then publishes the page once more. The service says which link
// each page has on the account in use (`pages`); the model learns it with the person's next prompt, or when a call of
// its own names another one.

/** Claude Code's own artifact tools, and those of the connector that takes their place. */
export const TOOLS = /^(Artifact|mcp__.*[aA]rtifacts.*__)/
/** A call made again this soon after it was stopped goes through: the model has its reasons. */
const INSISTS_MS = 5 * 60000
/** The links told with a prompt: those of the pages the session worked on last. */
const MOST = 10
const BASE58 = '123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz'

/** What the service said last: `{ conversation, pages: [{ title, to, version, file, last, last_ms, others }] }`. */
let known = null
/** When the model learned a link, when it published to it, and when a call was stopped for it; by artifact. */
const learned = new Map()
const published = new Map()
const stopped = new Map()

/** From the service, or null: nothing is known any more. */
export function are(said) {
  const pages = said && Array.isArray(said.pages) ? said.pages : []
  known = said && { conversation: said.conversation, pages: pages.filter((p) => p && p.to && Array.isArray(p.others)) }
}

function pagesOf(conversation) {
  return known && known.conversation === conversation ? known.pages : []
}

/** The artifact a link or an id names: its uuid, which Claude Code also writes in base 58 (22 characters). */
function artifact(link) {
  const last = String(link ?? '').split(/[?#]/)[0].split('/').filter(Boolean).pop() ?? ''
  if (last.length !== 22 || [...last].some((c) => !BASE58.includes(c))) return last.toLowerCase()
  let n = 0n
  for (const c of last) n = n * 58n + BigInt(BASE58.indexOf(c))
  const h = n.toString(16).padStart(32, '0')
  return [h.slice(0, 8), h.slice(8, 12), h.slice(12, 16), h.slice(16, 20), h.slice(20)].join('-')
}

const same = (a, b) => artifact(a) === artifact(b)

/** The link the session used last for a page, by the service or as `seen` here since. */
function latest(page, ...seen) {
  let best = { link: page.last, at: page.last_ms }
  for (const link of [page.to, ...page.others]) {
    for (const when of seen) {
      const at = when.get(artifact(link))
      if (at > best.at) best = { link, at }
    }
  }
  return best.link
}

const there = (p) => p.to + (p.version ? ` (version ${p.version})` : '')

/** What the model of this conversation has to learn, with a prompt: `{ pages, text }`, or null. */
export function news(conversation) {
  const before = (p) => latest(p, learned, published)
  const pages = pagesOf(conversation).filter((p) => !same(before(p), p.to)).slice(0, MOST)
  if (!pages.length) return null
  const text = [
    "Claude Code now works with another of the user's accounts, where the artifacts of this session have links of their own. It can neither open nor change them at the links of the account before.",
    ...pages.map((p) => `- ${p.title ?? 'Untitled'}: ${there(p)}, before: ${before(p)}`),
    'To change one, read it at its link on this account, then update it there instead of publishing a new artifact. Do not mention this unless it matters.',
  ].join('\n')
  return { pages, text }
}

/** The model was given `news`. */
export function given(news, at) {
  for (const p of news.pages) learned.set(artifact(p.to), at)
}

/** The link a call names, when it names one: the connector's tools take a `slug`, Claude Code's own a `url`. */
const names = (e) => e.slug ?? e.url

/** The call gives the page's file. */
function gives(e, page, cwd) {
  const flat = (path) => String(path ?? '').replaceAll('\\', '/')
  const file = page.file && flat(page.file)
  return Boolean(file) && (flat(e.file_path) === file || `${flat(cwd)}/${flat(e.file_path)}` === file)
}

/** Why a call is not made: it is about a page by its link on another account. Null: it goes on. */
export function elsewhere(e, conversation, cwd, at) {
  const link = names(e)
  // Without a link, Claude Code's own tool takes the last one it published that file to.
  const stays = (p) => gives(e, p, cwd) && !same(latest(p, published), p.to)
  const page = pagesOf(conversation).find((p) => (link ? p.others.some((o) => same(o, link)) : stays(p)))
  if (!page) return null
  const id = artifact(page.to)
  if (at - (stopped.get(id) ?? -Infinity) < INSISTS_MS) return null
  stopped.set(id, at)
  learned.set(id, at)
  return (
    `Claude Code now works with another of the user's accounts, where this page has a link of its own: ${there(page)}. ` +
    'The one of the account before can neither be opened nor changed from here. Make the call again with that link; to change the page, read it there first.'
  )
}

/** A call was carried out: Claude Code's own tool publishes that file to the same link from now on. */
export function done(e, conversation, cwd, at) {
  const link = names(e)
  const page = pagesOf(conversation).find((p) => (link ? same(p.to, link) : gives(e, p, cwd)))
  if (!page) return
  learned.set(artifact(page.to), at)
  if (e.file_path) published.set(artifact(page.to), at)
}
