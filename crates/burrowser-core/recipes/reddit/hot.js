async function run(ctx, args) {
  const base = args.subreddit ? `/r/${encodeURIComponent(args.subreddit)}` : ''
  const res = await ctx.fetchJson(`${base}/hot.json?limit=${args.limit}`)
  return {
    items: res.data.children.map((c) => ({
      id: c.data.id,
      title: c.data.title,
      author: c.data.author,
      score: c.data.score,
      comments: c.data.num_comments,
      permalink: `https://www.reddit.com${c.data.permalink}`,
    })),
  }
}
