import { renderToStaticMarkup } from 'react-dom/server'
import { describe, expect, it, vi } from 'vitest'
import type { BrowserView } from '../bridge'
import { BrowserCard, canHandBack } from './Browsers'

vi.mock('../bridge', () => ({ api: {}, errorText: String, isSignInCancel: () => false }))

const b = {
  sessionId: 's1', identityId: 'work', identityName: 'Work', tone: 1, url: 'https://example.com/', title: 'Example', host: 'example.com',
  shown: true, openedBy: { kind: 'person' }, agent: 'Codex', status: 'needs', startedAt: 0, runIds: [],
} as unknown as BrowserView
const noop = () => {}
const html = (view: BrowserView, handBack: boolean) =>
  renderToStaticMarkup(<BrowserCard b={view} busy={false} onOpen={noop} onTuck={noop} onClose={noop} onDetail={noop} onHandBack={handBack ? noop : undefined} />)

describe('BrowserCard while an agent waits', () => {
  it('offers to hand back once the window is open, next to bringing it forward again', () => {
    expect(html(b, true)).toContain('Hand back to agent')
    expect(html(b, true)).toContain('Open the window')
  })

  it('only opens the window before that', () => {
    expect(html({ ...b, shown: false }, false)).not.toContain('Hand back to agent')
    expect(html({ ...b, shown: false }, false)).toContain('Open the window')
  })

  it('hands back only the browser whose window was opened for the current wait', () => {
    expect(canHandBack({ sessionId: 's1', opened: true }, 's1')).toBe(true)
    expect(canHandBack({ sessionId: 's1', opened: false }, 's1')).toBe(false)
    expect(canHandBack({ sessionId: 's2', opened: true }, 's1')).toBe(false)
    expect(canHandBack(null, 's1')).toBe(false)
  })
})
