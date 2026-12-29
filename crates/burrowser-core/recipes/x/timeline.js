// Read off the rendered timeline, not through the API: the web API needs a token
// the page mints for itself, and a recipe must not hardcode one. Nothing is
// clicked or typed here - the page is left to load and then read.
async function run(ctx, args) {
  const deadline = Date.now() + ctx.waitMs
  let articles = []
  while (Date.now() < deadline) {
    const wall = document.querySelector('[data-testid="loginButton"], [data-testid="login"], a[href="/login"]')
    if (location.pathname.startsWith('/i/flow/login') || location.pathname === '/' || wall) {
      throw new Error('this profile is not signed in to x')
    }
    articles = Array.from(document.querySelectorAll('article[data-testid="tweet"]'))
    if (articles.length) break
    await ctx.sleep(500)
  }
  if (!articles.length) throw new Error('the timeline did not render in time')

  return {
    profile: ctx.profileName,
    items: articles.slice(0, args.limit).map((article) => {
      const link = article.querySelector('a[href*="/status/"]')
      const href = link?.getAttribute('href') ?? ''
      const names = article.querySelectorAll('[data-testid="User-Name"] span')
      const counts = Array.from(article.querySelectorAll('[data-testid$="-count"], [data-testid="app-text-transition-container"]'))
      return {
        id: href.split('/status/')[1]?.split(/[/?]/)[0] ?? '',
        url: href ? `https://x.com${href}` : '',
        author: names[0]?.textContent?.trim() ?? '',
        handle: Array.from(names).map((n) => n.textContent?.trim() ?? '').find((t) => t.startsWith('@')) ?? '',
        time: article.querySelector('time')?.getAttribute('datetime') ?? '',
        text: article.querySelector('[data-testid="tweetText"]')?.textContent?.trim() ?? '',
        counts: counts.map((node) => node.textContent?.trim() ?? '').filter(Boolean),
      }
    }),
  }
}
