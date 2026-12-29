// The rendered list is React output, but the page also embeds the same data as
// JSON in __NEXT_DATA__ - which does not move nearly as often as the markup.
async function run(ctx, args) {
  if (document.querySelector('#px-captcha') || /robot or human|blocked|denied/i.test(document.querySelector('title')?.textContent ?? '')) {
    throw new Error('walmart served a challenge page instead of results')
  }
  const raw = document.querySelector('#__NEXT_DATA__')?.textContent
  if (!raw) throw new Error('no embedded data found - the page shape probably moved')
  const stacks = JSON.parse(raw)?.props?.pageProps?.initialData?.searchResult?.itemStacks ?? []
  const items = stacks.flatMap((stack) => stack.items ?? []).filter((item) => item.name).slice(0, args.limit)
  if (items.length === 0) throw new Error('no results in the embedded data')
  return {
    query: args.query,
    items: items.map((item) => ({
      id: item.usItemId ?? item.id ?? '',
      title: item.name,
      price: item.priceInfo?.currentPrice?.priceString ?? item.price ?? null,
      rating: item.averageRating ?? null,
      reviews: item.numberOfReviews ?? null,
      seller: item.sellerName ?? '',
    })),
  }
}
