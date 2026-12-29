async function run(ctx, args) {
  const res = await ctx.fetchJson(`/comments/${encodeURIComponent(args.id)}.json?limit=${args.limit}`)
  const post = res[0]?.data?.children?.[0]?.data
  const comments = res[1]?.data?.children ?? []
  return {
    post: post ? { id: post.id, title: post.title, score: post.score } : null,
    comments: comments
      .filter((c) => c.kind === 't1')
      .map((c) => ({
        id: c.data.id,
        author: c.data.author,
        score: c.data.score,
        body: c.data.body,
        replies: c.data.replies?.data?.children?.length ?? 0,
      })),
  }
}
