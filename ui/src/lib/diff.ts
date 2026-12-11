export interface DiffLine {
  t: ' ' | '+' | '-'
  line: string
}

/** Line diff by longest common subsequence; config files are small. */
export function lineDiff(before: string, after: string): DiffLine[] {
  const a = before.split('\n')
  const b = after.split('\n')
  if (a[a.length - 1] === '') a.pop()
  if (b[b.length - 1] === '') b.pop()
  const n = a.length
  const m = b.length
  const lcs: number[][] = Array.from({ length: n + 1 }, () => new Array<number>(m + 1).fill(0))
  for (let i = n - 1; i >= 0; i--)
    for (let j = m - 1; j >= 0; j--) lcs[i][j] = a[i] === b[j] ? lcs[i + 1][j + 1] + 1 : Math.max(lcs[i + 1][j], lcs[i][j + 1])
  const out: DiffLine[] = []
  let i = 0
  let j = 0
  while (i < n && j < m) {
    if (a[i] === b[j]) {
      out.push({ t: ' ', line: a[i] })
      i++
      j++
    } else if (lcs[i + 1][j] >= lcs[i][j + 1]) out.push({ t: '-', line: a[i++] })
    else out.push({ t: '+', line: b[j++] })
  }
  while (i < n) out.push({ t: '-', line: a[i++] })
  while (j < m) out.push({ t: '+', line: b[j++] })
  return out
}

/** Replaces each occurrence of `secret` with bullets and its last four characters. */
export function maskSecret(text: string, secret: string): string {
  if (!secret) return text
  const shown = '••••••' + secret.slice(-4)
  return text.split(secret).join(shown)
}
