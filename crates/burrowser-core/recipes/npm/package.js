// The entry page is the JSON itself.
async function run(ctx, args) {
  const res = JSON.parse(document.body.innerText)
  if (res.error) throw new Error(`npm: ${res.error}`)
  const latest = res['dist-tags']?.latest
  const versions = Object.keys(res.versions ?? {})
  return {
    name: res.name,
    latest,
    description: res.description,
    license: res.license,
    modified: res.time?.modified,
    dependencies: Object.keys(res.versions?.[latest]?.dependencies ?? {}),
    versions: versions.slice(-args.versions).reverse(),
  }
}
