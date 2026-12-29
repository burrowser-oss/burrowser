// The exact counts are in the page's embedded data; some layouts have them in a title attribute.
async function run(ctx, args) {
  if (/^Page not found/.test(document.title)) throw new Error(`github: ${args.owner}/${args.name} not found`)

  const data = Array.from(document.querySelectorAll('script[type="application/json"]')).map((s) => s.textContent ?? '')
  const count = (key, selector) => {
    for (const text of data) {
      const found = text.match(new RegExp(`"${key}":(\\d+)`))
      if (found) return Number.parseInt(found[1], 10)
    }
    const node = document.querySelector(selector)
    const exact = node?.getAttribute('title')?.replace(/[^0-9]/g, '')
    return exact ? Number.parseInt(exact, 10) : null
  }
  return {
    fullName: `${args.owner}/${args.name}`,
    description: document.querySelector('meta[property="og:description"]')?.getAttribute('content') ?? '',
    stars: count('stargazerCount', '#repo-stars-counter-star'),
    forks: count('forksCount', '#repo-network-counter'),
    topics: Array.from(document.querySelectorAll('a[href^="/topics/"]'))
      .map((a) => a.textContent?.trim())
      .filter((topic, index, all) => topic && all.indexOf(topic) === index),
  }
}
