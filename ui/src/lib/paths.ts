/** Shows a home-relative path as ~/..., for macOS, Linux and Windows homes. */
export function shortPath(p: string): string {
  const m = p.match(/^(\/Users\/[^/]+|\/home\/[^/]+|\/root|[A-Za-z]:[\\/]Users[\\/][^\\/]+)(?=$|[\\/])/)
  return m ? '~' + p.slice(m[0].length) : p
}
