async function run(ctx, args) {
  const base = args.subreddit ? `/r/${encodeURIComponent(args.subreddit)}` : ''
  const restrict = args.subreddit ? '&restrict_sr=1' : ''
  const path = `${base}/search.json?q=${encodeURIComponent(args.query)}` +
    `&sort=${encodeURIComponent(args.sort)}&limit=${args.limit}${restrict}`
  const res = await ctx.fetchJson(path)
  return {
    query: args.query,
    items: res.data.children.map((c) => ({
      id: c.data.id,
      title: c.data.title,
      subreddit: c.data.subreddit,
      score: c.data.score,
      created: new Date(c.data.created_utc * 1000).toISOString(),
      permalink: `https://www.reddit.com${c.data.permalink}`,
    })),
  }
}
