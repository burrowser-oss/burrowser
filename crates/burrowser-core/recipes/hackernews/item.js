async function run(ctx, args) {
  const title = document.querySelector('.titleline > a')
  const comments = Array.from(document.querySelectorAll('.comtr')).slice(0, args.limit)
  if (!title && comments.length === 0) throw new Error('there is no such item')
  return {
    id: args.id,
    title: title?.textContent?.trim() ?? '',
    url: title?.getAttribute('href') ?? '',
    points: Number.parseInt(document.querySelector('.score')?.textContent ?? '', 10) || 0,
    comments: comments.map((row) => ({
      id: row.id,
      author: row.querySelector('a[href^="user?id="]')?.textContent?.trim() ?? '',
      age: row.querySelector('.age')?.textContent?.trim() ?? '',
      indent: Number.parseInt(row.querySelector('.ind')?.getAttribute('indent') ?? '0', 10) || 0,
      text: row.querySelector('.commtext')?.textContent?.trim() ?? '',
    })),
  }
}
