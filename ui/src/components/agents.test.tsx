import { renderToStaticMarkup } from 'react-dom/server'
import { describe, expect, it, vi } from 'vitest'
// the agents the app can detect, from the Rust side: a new one without a logo fails here
import rust from '../../../crates/burrowser-agents/src/types.rs?raw'
import type { AgentId } from '../bridge'
import { AgentAvatar, AgentGlyph, AgentSelect } from './agents'

vi.mock('../bridge', () => ({ api: {} }))

const ids = [...rust.matchAll(/^ {4}#\[serde\(rename = "([a-z-]+)"\)\]\n {4}[A-Z]\w+,/gm)].map((m) => m[1] as AgentId)

describe('AgentGlyph', () => {
  it('shows a different logo for every agent', () => {
    expect(ids.length).toBeGreaterThanOrEqual(14)
    const srcs = ids.map((id) => /<img src="([^"]+)"/.exec(renderToStaticMarkup(<AgentGlyph agent={{ id, installed: true }} />))?.[1])
    expect(ids.filter((_, n) => !srcs[n])).toEqual([])
    expect(new Set(srcs).size).toBe(ids.length)
  })
})

describe('AgentSelect', () => {
  const agents = [
    { id: 'claude' as const, name: 'Claude Code' },
    { id: 'codex' as const, name: 'Codex' },
  ]
  it('shows the chosen agent with its logo', () => {
    const html = renderToStaticMarkup(<AgentSelect label="Agent" value="codex" agents={agents} onChange={() => {}} />)
    expect(html).toContain('<img')
    expect(html).toContain('Codex')
    expect(html).not.toContain('Claude Code')
    // inside a form a plain button would submit it
    expect(html).toContain('type="button"')
  })
})

describe('AgentAvatar', () => {
  const agents = [{ id: 'codex' as const, name: 'Codex' }]
  it('is the logo of the agent that wrote the reply', () => {
    expect(renderToStaticMarkup(<AgentAvatar name="Codex" agents={agents} />)).toContain('<img')
  })
  it('is blank until the agents are known, so no letter flashes first', () => {
    expect(renderToStaticMarkup(<AgentAvatar name="Codex" agents={null} />)).not.toContain('C')
  })
  it('is an initial for an agent the app does not know', () => {
    const html = renderToStaticMarkup(<AgentAvatar name="other" agents={agents} />)
    expect(html).not.toContain('<img')
    expect(html).toContain('O')
  })
})
