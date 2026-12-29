async function run(ctx, args) {
  if (document.querySelector('.anomaly-modal, [class*="anomaly-modal"]')) throw new Error('duckduckgo asks for a check instead of showing results')
  const rows = Array.from(document.querySelectorAll('.result')).slice(0, args.limit)
  if (rows.length === 0) throw new Error('no results parsed - the result markup probably moved')
  return {
    query: args.query,
    items: rows.map((row) => {
      const link = row.querySelector('.result__a')
      const target = new URLSearchParams((link?.getAttribute('href') ?? '').split('?')[1] ?? '').get('uddg')
      return {
        title: link?.textContent?.trim() ?? '',
        url: target ?? link?.getAttribute('href') ?? '',
        snippet: row.querySelector('.result__snippet')?.textContent?.trim() ?? '',
      }
    }).filter((item) => item.title),
  }
}
