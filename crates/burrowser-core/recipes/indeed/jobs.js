async function run(ctx, args) {
  const deadline = Date.now() + ctx.waitMs
  let cards = []
  while (Date.now() < deadline) {
    if (/verifying you are human|just a moment|additional verification/i.test(document.body?.innerText?.slice(0, 400) ?? '')) {
      throw new Error('indeed served a challenge page instead of results')
    }
    cards = Array.from(document.querySelectorAll('.job_seen_beacon'))
    if (cards.length) break
    await ctx.sleep(500)
  }
  if (cards.length === 0) {
    throw new Error('no postings rendered in time')
  }

  const text = (card, selector) => card.querySelector(selector)?.textContent?.trim() ?? ''
  return {
    query: args.query,
    location: args.location,
    items: cards.slice(0, args.limit).map((card) => ({
      id: card.querySelector('[data-jk]')?.getAttribute('data-jk')
        ?? card.querySelector('a[id^="job_"]')?.id?.replace('job_', '') ?? '',
      title: text(card, 'a[data-jk]') || text(card, 'h2') || text(card, 'h3'),
      company: text(card, '[data-testid="company-name"]') || text(card, '.companyName'),
      location: text(card, '[data-testid="text-location"]') || text(card, '.companyLocation'),
      salary: text(card, '[class*="salary-snippet"]') || text(card, '[class*="metadata"] [class*="salary"]'),
      posted: text(card, '[data-testid="myJobsStateDate"]') || text(card, '.date'),
    })),
  }
}
