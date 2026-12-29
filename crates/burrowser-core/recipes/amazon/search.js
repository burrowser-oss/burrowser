async function run(ctx, args) {
  if (document.querySelector('form[action*="validateCaptcha"], #captchacharacters')) {
    throw new Error('amazon served a captcha instead of results')
  }
  const rows = Array.from(document.querySelectorAll('[data-component-type="s-search-result"]')).slice(0, args.limit)
  if (rows.length === 0) throw new Error('no results parsed - the result markup probably moved')
  const text = (row, selector) => row.querySelector(selector)?.textContent?.trim() ?? ''
  return {
    query: args.query,
    items: rows.map((row) => ({
      asin: row.getAttribute('data-asin') ?? '',
      title: text(row, 'h2 span') || text(row, 'h2'),
      price: text(row, '.a-price .a-offscreen'),
      rating: text(row, '[aria-label$="out of 5 stars"]') || row.querySelector('[aria-label*="out of 5"]')?.getAttribute('aria-label') || '',
      reviews: text(row, '[data-csa-c-content-id*="reviews"] span') || text(row, 'span.a-size-base.s-underline-text'),
      sponsored: !!row.querySelector('[aria-label="Sponsored"], .puis-sponsored-label-text'),
    })),
  }
}
