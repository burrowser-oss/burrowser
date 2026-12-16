import { renderToStaticMarkup } from 'react-dom/server'
import { describe, expect, it, vi } from 'vitest'
import { Markdown } from './markdown'
import claude from './fixtures/claude.md?raw'
import codex from './fixtures/codex.md?raw'

vi.mock('../bridge', () => ({ api: {}, errorText: String }))
vi.mock('../store', () => ({ useApp: () => ({ toast: () => {} }) }))

const html = (text: string) => renderToStaticMarkup(<Markdown text={text} />)

describe('Markdown', () => {
  // fixtures: real answers of Claude Code 2.1.348 and codex-cli 0.178.0
  it.each([['claude', claude], ['codex', codex]])('renders every element of a real %s answer', (_, text) => {
    const h = html(text)
    for (const tag of ['h2', 'h3', 'strong', 'em', 'del', 'code', 'ul', 'ol', 'table', 'th', 'td', 'blockquote', 'pre', 'hr']) {
      expect(h, tag).toContain(`<${tag}`)
    }
    expect(h).toMatch(/<li>(?:(?!<\/li>).)*<ul>/s) // nested list
    expect(h).toContain('type="checkbox"')
    expect(h).toContain('href="https://example.com"')
    for (const mark of ['**', '~~', '```', '## ', '|', '[x]', '- [']) expect(h, mark).not.toContain(mark)
  })

  it('keeps single line breaks and plain text', () => {
    expect(html('Desk: shipped\nLamp: delivered')).toBe('<div class="md"><p>Desk: shipped<br/>Lamp: delivered</p></div>')
  })

  it('shows characters and entities once decoded, and code as written', () => {
    expect(html('a < b & c &amp; d')).toContain('<p>a &lt; b &amp; c &amp; d</p>')
    expect(html('`&amp;`')).toContain('&amp;amp;')
  })

  it('never turns HTML from the agent into elements', () => {
    const h = html('<script>alert(1)</script>\n\nHi <img src=x onerror=alert(1)> there')
    expect(h).not.toMatch(/<script|<img/)
    expect(h).toContain('&lt;img src=x')
  })

  it('drops formatting tags but keeps their text', () => {
    const h = html('<details>\n<summary>How</summary>\n\n- one\n\n</details>\n\n| a |\n|---|\n| x<br>y |')
    expect(h).toContain('How')
    expect(h).not.toContain('&lt;')
    expect(h).toContain('x<br/>y')
  })

  it('links only to web addresses', () => {
    expect(html('[x](javascript:alert(1))')).not.toContain('href')
    const file = html('[notes.txt](/Users/me/notes.txt)')
    expect(file).not.toContain('href')
    expect(file).toContain('notes.txt')
  })

  it('shows an image as a link, so nothing is loaded from the web', () => {
    const h = html('![Chart](https://example.com/c.png)')
    expect(h).not.toContain('<img')
    expect(h).toContain('href="https://example.com/c.png"')
    expect(h).toContain('Chart')
  })

  it('copes with text cut in the middle of a code block', () => {
    expect(html('```ts\nconst a = 1…')).toContain('const a = 1…')
  })
})
