async function run(ctx) {
  const res = await ctx.fetchJson('/?format=json')
  return { profile: ctx.profileName, ip: res.ip }
}
