// The entry page is the JSON itself.
async function run(ctx, args) {
  const res = JSON.parse(document.body.innerText)
  if (!res.info) throw new Error(`pypi: ${res.message ?? 'no such package'}`)
  const info = res.info
  return {
    name: info.name,
    version: info.version,
    summary: info.summary,
    license: info.license,
    requiresPython: info.requires_python,
    homepage: info.home_page || info.project_url,
    releases: Object.keys(res.releases ?? {}).slice(-args.releases).reverse(),
  }
}
