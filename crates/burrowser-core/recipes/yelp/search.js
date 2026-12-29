// The structured block is the stable half of this page; the markup around it is
// generated class names that change constantly.
async function run(ctx, args) {
  const deadline = Date.now() + ctx.waitMs
  let listings = []
  while (Date.now() < deadline) {
    // The challenge arrives as an iframe from a vendor host the allowlist
    // blocks, so the page text stays empty and only the mount is visible.
    if (
      document.querySelector('iframe[src*="captcha-delivery"], [id*="px-captcha"], script[src*="captcha-delivery"]')
      || /access to this page has been denied|unusual activity|verify you are a human/i.test(
        document.body?.innerText?.slice(0, 400) ?? '',
      )
    ) {
      throw new Error('yelp served an anti-bot challenge instead of results')
    }
    listings = Array.from(document.querySelectorAll('script[type="application/ld+json"]'))
      .map((node) => {
        try {
          return JSON.parse(node.textContent ?? '')
        } catch (error) {
          return null
        }
      })
      .filter(Boolean)
      .flatMap((block) => {
        const list = block.itemListElement ?? (Array.isArray(block) ? block : [])
        return list.map((row) => row.item ?? row).filter((row) => row && row.name)
      })
    if (listings.length) break
    await ctx.sleep(500)
  }
  if (listings.length === 0) {
    // Fall back to the rendered list, so a page that dropped its structured
    // block still returns something rather than looking like zero results.
    listings = Array.from(document.querySelectorAll('[data-testid="serp-ia-card"], li div h3 a'))
      .map((node) => ({ name: node.textContent?.trim(), url: node.getAttribute?.('href') ?? '' }))
      .filter((row) => row.name)
  }
  if (listings.length === 0) throw new Error('no businesses rendered in time')

  return {
    query: args.query,
    location: args.location,
    items: listings.slice(0, args.limit).map((row) => ({
      name: row.name,
      url: row.url ? new URL(row.url, location.origin).toString() : '',
      rating: row.aggregateRating?.ratingValue ?? null,
      reviews: row.aggregateRating?.reviewCount ?? null,
      priceRange: row.priceRange ?? '',
      address: row.address
        ? [row.address.streetAddress, row.address.addressLocality].filter(Boolean).join(', ')
        : '',
    })),
  }
}
