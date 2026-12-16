import { Fragment, memo, useMemo, type ReactNode } from 'react'
import { marked, type Token, type Tokens } from 'marked'
import { api, errorText } from '../bridge'
import { useApp } from '../store'

/** Tags agents use for layout inside Markdown: dropped, their text stays. Other HTML is shown as written. */
const LAYOUT_TAG = /<\/?(?:details|summary|div|span|p|b|strong|i|em|u|s|sub|sup|kbd|small|mark|center)(?:\s[^<>]*)?>|<!--[\s\S]*?-->/gi
const BR = /<br\s*\/?>/gi

const ENTITIES: Record<string, string> = { amp: '&', lt: '<', gt: '>', quot: '"', apos: "'", nbsp: ' ' }

function decode(s: string): string {
  return s.replace(/&(?:#x([0-9a-f]{1,6})|#(\d{1,7})|(\w+));/gi, (all, hex, dec, name) => {
    if (name) return ENTITIES[name] ?? all
    const code = hex ? parseInt(hex, 16) : Number(dec)
    return code > 0 && code <= 0x10ffff ? String.fromCodePoint(code) : all
  })
}

function htmlText(raw: string): ReactNode {
  const lines = raw.replace(LAYOUT_TAG, '').trimEnd().split(BR)
  return lines.map((l, i) => (
    <Fragment key={i}>
      {i > 0 && <br />}
      {decode(l)}
    </Fragment>
  ))
}

/** Opens in the person's own browser, never in the app's window. Anything but a web address stays text. */
function Link({ href, title, children }: { href: string; title?: string | null; children: ReactNode }) {
  const { toast } = useApp()
  if (!/^https?:\/\//i.test(href)) return <span title={href}>{children}</span>
  const open = (e: React.MouseEvent) => {
    e.preventDefault()
    if (e.button > 1) return
    api.openExternal(href).catch((x) => toast({ tone: 'error', title: errorText(x) }))
  }
  return (
    <a className="link-btn" href={href} title={title || href} onClick={open} onAuxClick={open}>
      {children}
    </a>
  )
}

function nodes(tokens: Token[] | undefined): ReactNode {
  return tokens?.map((t, i) => <Fragment key={i}>{node(t)}</Fragment>)
}

function table(t: Tokens.Table): ReactNode {
  const cell = (c: Tokens.TableCell, i: number) => {
    const Tag = c.header ? 'th' : 'td'
    return (
      <Tag key={i} style={c.align ? { textAlign: c.align } : undefined}>
        {nodes(c.tokens)}
      </Tag>
    )
  }
  return (
    <div className="md__table" tabIndex={0}>
      <table>
        <thead>
          <tr>{t.header.map(cell)}</tr>
        </thead>
        <tbody>
          {t.rows.map((r, i) => (
            <tr key={i}>{r.map(cell)}</tr>
          ))}
        </tbody>
      </table>
    </div>
  )
}

function node(token: Token): ReactNode {
  const t = token as Tokens.Generic
  switch (t.type) {
    case 'space':
    case 'def':
      return null
    case 'heading': {
      const Tag = `h${t.depth}` as 'h1'
      return <Tag>{nodes(t.tokens)}</Tag>
    }
    case 'paragraph':
      return <p>{nodes(t.tokens)}</p>
    case 'blockquote':
      return <blockquote>{nodes(t.tokens)}</blockquote>
    case 'code':
      return (
        <pre tabIndex={0}>
          <code>{t.text}</code>
        </pre>
      )
    case 'hr':
      return <hr />
    case 'table':
      return table(token as Tokens.Table)
    case 'list': {
      const items = (t.items as Tokens.ListItem[]).map((it, i) => (
        <li key={i} className={it.task ? 'md__task' : undefined}>
          {nodes(it.tokens)}
        </li>
      ))
      return t.ordered ? <ol start={t.start === 1 ? undefined : Number(t.start)}>{items}</ol> : <ul>{items}</ul>
    }
    case 'checkbox':
      return <input type="checkbox" checked={!!t.checked} disabled readOnly />
    case 'strong':
      return <strong>{nodes(t.tokens)}</strong>
    case 'em':
      return <em>{nodes(t.tokens)}</em>
    case 'del':
      return <del>{nodes(t.tokens)}</del>
    case 'codespan':
      return <code className="bw-code">{t.text}</code>
    case 'br':
      return <br />
    case 'link':
      return (
        <Link href={t.href} title={t.title}>
          {nodes(t.tokens)}
        </Link>
      )
    // not loaded: an address chosen by a page the agent read could carry data out
    case 'image':
      return <Link href={t.href}>{decode(t.text) || t.href}</Link>
    case 'html':
      return htmlText(t.raw)
    case 'text':
      return t.tokens ? nodes(t.tokens) : decode(t.text)
    case 'escape':
      return t.text
    default:
      return t.raw
  }
}

/** An agent's text (Markdown, as Claude Code and Codex write it) as React elements; no HTML is injected. */
export const Markdown = memo(function Markdown({ text, className }: { text: string; className?: string }) {
  const tokens = useMemo(() => marked.lexer(text, { gfm: true, breaks: true }), [text])
  return <div className={className ? `md ${className}` : 'md'}>{nodes(tokens)}</div>
})
