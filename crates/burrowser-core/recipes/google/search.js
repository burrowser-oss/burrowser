// Results are parsed first and the page is only diagnosed if there are none: a
// normal SERP can carry a consent form in its footer, and checking for one up
// front reports a challenge that is not there.
async function run(ctx, args) {
  const deadline = Date.now() + ctx.waitMs
  let items = []
  while (Date.now() < deadline) {
    items = collect(args.limit)
    if (items.length) break
    await ctx.sleep(400)
  }
  if (items.length === 0) {
    if (location.hostname.startsWith('consent.') || document.querySelector('#captcha-form, form[action*="sorry"]')) {
      throw new Error('google asks for consent or a check instead of showing results')
    }
    throw new Error('no results parsed - the result markup probably moved')
  }
  return { query: args.query, items }
}

// The anchor carrying a heading is the shape being matched, not any class name:
// the class names change every few months, that relationship does not.
function collect(limit) {
  const seen = new Set()
  const items = []
  for (const heading of Array.from(document.querySelectorAll('h3'))) {
    const anchor = heading.closest('a[href]')
    const url = anchor?.href ?? ''
    if (!url.startsWith('http') || url.includes('google.com/search') || seen.has(url)) continue
    seen.add(url)
    const block = heading.closest('div[data-hveid], div[data-sokoban-container]') ?? anchor.parentElement
    const snippet = Array.from(block?.querySelectorAll('div, span') ?? [])
      .map((node) => node.textContent?.trim() ?? '')
      .filter((text) => text.length > 60)
      .sort((a, b) => b.length - a.length)[0] ?? ''
    items.push({ title: heading.textContent?.trim() ?? '', url, snippet: snippet.slice(0, 400) })
    if (items.length >= limit) break
  }
  return items
}
