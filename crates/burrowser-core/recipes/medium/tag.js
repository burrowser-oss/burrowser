// The feed rather than the app shell: the reading surface is a client-rendered
// SPA behind a paywall, and the feed carries the same list as plain XML.
async function run(ctx, args) {
  const xml = await ctx.fetchText(`/feed/tag/${encodeURIComponent(args.tag)}`)
  const doc = new DOMParser().parseFromString(xml, 'text/xml')
  const items = Array.from(doc.querySelectorAll('item')).slice(0, args.limit)
  if (items.length === 0) throw new Error(`medium: no stories for tag "${args.tag}"`)
  return {
    tag: args.tag,
    items: items.map((item) => {
      const text = (name) => item.querySelector(name)?.textContent?.trim() ?? ''
      return {
        title: text('title'),
        url: text('link'),
        author: text('creator') || text('dc\\:creator'),
        published: text('pubDate'),
        categories: Array.from(item.querySelectorAll('category')).map((c) => c.textContent?.trim()).filter(Boolean),
      }
    }),
  }
}
