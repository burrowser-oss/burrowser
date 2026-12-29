// The DOM path, for a site with no JSON endpoint of its own. Nothing is
// imported and nothing is fetched: the page the runtime already loaded is read.
async function run(ctx, args) {
  const rows = Array.from(document.querySelectorAll('tr.athing')).slice(0, args.limit)
  return {
    items: rows.map((row) => {
      const link = row.querySelector('.titleline > a')
      const sub = row.nextElementSibling
      const score = sub?.querySelector('.score')?.textContent ?? ''
      return {
        id: row.id,
        title: link?.textContent?.trim() ?? '',
        url: link?.href ?? '',
        points: Number.parseInt(score, 10) || 0,
        comments: Number.parseInt(Array.from(sub?.querySelectorAll('a[href^="item?id="]') ?? []).at(-1)?.textContent ?? '', 10) || 0,
      }
    }),
  }
}
