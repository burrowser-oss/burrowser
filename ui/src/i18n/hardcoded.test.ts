// Guards: person-facing text in .tsx goes through t()/tn(), and every literal key used exists in en.json.
import { readdirSync, readFileSync } from 'node:fs'
import { join, relative, resolve } from 'node:path'
import ts from 'typescript'
import { describe, expect, it } from 'vitest'
import { en } from './core'

const SRC = resolve(__dirname, '..')
const ATTRS = new Set(['title', 'placeholder', 'aria-label', 'alt', 'label', 'description', 'hint'])
const LETTER = /\p{L}/u

function files(dir: string, ext: RegExp): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((e) => {
    const p = join(dir, e.name)
    if (e.isDirectory()) return files(p, ext)
    return ext.test(e.name) && !/\.test\.tsx?$/.test(e.name) ? [p] : []
  })
}

function parse(path: string): ts.SourceFile {
  const kind = path.endsWith('.tsx') ? ts.ScriptKind.TSX : ts.ScriptKind.TS
  return ts.createSourceFile(path, readFileSync(path, 'utf8'), ts.ScriptTarget.Latest, true, kind)
}

function walk(node: ts.Node, visit: (n: ts.Node) => void): void {
  visit(node)
  node.forEachChild((c) => walk(c, visit))
}

function literalText(e: ts.Expression | undefined): string | null {
  if (!e) return null
  if (ts.isStringLiteral(e) || ts.isNoSubstitutionTemplateLiteral(e)) return e.text
  return null
}

/** The string literals an expression can render as it stands: itself, either branch of `?:`, the sides of `&&`, `||`, `??`. */
function shownLiterals(e: ts.Expression | undefined): ts.StringLiteralLike[] {
  if (!e) return []
  if (ts.isStringLiteral(e) || ts.isNoSubstitutionTemplateLiteral(e)) return [e]
  if (ts.isParenthesizedExpression(e)) return shownLiterals(e.expression)
  if (ts.isConditionalExpression(e)) return [...shownLiterals(e.whenTrue), ...shownLiterals(e.whenFalse)]
  if (ts.isBinaryExpression(e) && [ts.SyntaxKind.AmpersandAmpersandToken, ts.SyntaxKind.BarBarToken, ts.SyntaxKind.QuestionQuestionToken].includes(e.operatorToken.kind))
    return [...shownLiterals(e.left), ...shownLiterals(e.right)]
  return []
}

/** Hardcoded person-facing text in one .tsx source: `file:line text` per finding. */
export function hardcodedText(path: string, src = parse(path)): string[] {
  const lines = src.text.split('\n')
  // `// i18n-ignore`, or `{/* i18n-ignore */}` among JSX children, on the line or the one above
  const mark = /(\/\/|\/\*)\s*i18n-ignore/
  const ignored = (line: number) => mark.test(lines[line] ?? '') || mark.test(lines[line - 1] ?? '')
  const out: string[] = []
  const report = (n: ts.Node, text: string) => {
    const line = src.getLineAndCharacterOfPosition(n.getStart(src)).line
    if (!ignored(line)) out.push(`${relative(SRC, path)}:${line + 1} ${text.trim().replace(/\s+/g, ' ')}`)
  }
  walk(src, (n) => {
    if (ts.isJsxText(n) && LETTER.test(n.text)) report(n, n.text)
    // {'Text'}, {x ? 'A' : 'B'}, {a && 'Text'} among children
    if (ts.isJsxExpression(n) && (ts.isJsxElement(n.parent) || ts.isJsxFragment(n.parent)))
      for (const l of shownLiterals(n.expression)) if (LETTER.test(l.text)) report(l, l.text)
    if (ts.isJsxAttribute(n) && ATTRS.has(n.name.getText(src)) && n.initializer) {
      const init = n.initializer
      if (ts.isStringLiteral(init)) {
        if (LETTER.test(init.text)) report(n, init.text)
      } else if (ts.isJsxExpression(init)) {
        for (const l of shownLiterals(init.expression)) if (LETTER.test(l.text)) report(l, l.text)
      }
    }
  })
  return out
}

/** Literal keys passed to t, tn, tEn and tnEn: [key, plural]. */
function usedKeys(src: ts.SourceFile): [string, boolean][] {
  const out: [string, boolean][] = []
  walk(src, (n) => {
    if (!ts.isCallExpression(n)) return
    const callee = ts.isIdentifier(n.expression) ? n.expression.text : ts.isPropertyAccessExpression(n.expression) ? n.expression.name.text : ''
    if (!['t', 'tn', 'tEn', 'tnEn'].includes(callee)) return
    const key = literalText(n.arguments[0])
    if (key !== null) out.push([key, callee === 'tn' || callee === 'tnEn'])
  })
  return out
}

describe('hardcoded text', () => {
  it('reports JSX text and text attributes, and honours i18n-ignore', () => {
    const code = [
      'const a = <p title="Hi there">Hello</p>',
      '// i18n-ignore',
      'const b = <p>Skip me</p>',
      'const c = <p aria-label={"Label"}>{t("x")} 42 · </p>',
      'const d = <p>Also skip</p> // i18n-ignore',
      'const spacer = 1',
      "const e = <p>{x ? 'Yes' : 'No'}{'Some text'}{a && 'Text'}{b ?? (c || 'Other')}{x ? 'a-b' : '42'}{t('k')}</p>",
      "const f = <p title={x ? 'Up' : t('k')} className={x ? 'not text' : ''} />",
      'const g = (',
      '  <p>',
      '    {/* i18n-ignore */}',
      '    <b>Wordmark</b>',
      '  </p>',
      ')',
      "const h = <>{'Fragment text'}</>",
    ].join('\n')
    const src = ts.createSourceFile('x.tsx', code, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX)
    expect(hardcodedText(join(SRC, 'x.tsx'), src)).toEqual([
      'x.tsx:1 Hi there',
      'x.tsx:1 Hello',
      'x.tsx:4 Label',
      'x.tsx:7 Yes',
      'x.tsx:7 No',
      'x.tsx:7 Some text',
      'x.tsx:7 Text',
      'x.tsx:7 Other',
      'x.tsx:7 a-b',
      'x.tsx:8 Up',
      'x.tsx:15 Fragment text',
    ])
  })

  it('finds none in ui/src', () => {
    expect(files(SRC, /\.tsx$/).flatMap((f) => hardcodedText(f))).toEqual([])
  })
})

describe('used keys', () => {
  it('exist in en.json', () => {
    const missing = files(SRC, /\.tsx?$/).flatMap((f) =>
      usedKeys(parse(f))
        .filter(([key, plural]) => (plural ? en[`${key}.other`] === undefined || en[`${key}.one`] === undefined : en[key] === undefined))
        .map(([key]) => `${relative(SRC, f)} ${key}`),
    )
    expect(missing).toEqual([])
  })
})
