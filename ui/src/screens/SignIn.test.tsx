import { renderToStaticMarkup } from 'react-dom/server'
import { describe, expect, it, vi } from 'vitest'
import { ServerDialog } from './SignIn'

// static render only: nothing is saved, so the bridge is not needed
vi.mock('../bridge', () => ({ api: {}, errorText: String, isMock: false }))

const noop = () => {}

describe('ServerDialog', () => {
  it('offers "Use default" for the default the shell reports', () => {
    const html = renderToStaticMarkup(<ServerDialog current="https://own.example" defaultUrl="https://burrowser.com" onClose={noop} />)
    expect(html).toContain('Use default')
    expect(html).toContain('value="https://own.example"')
  })

  it('has no "Use default" before the shell has said what the default is', () => {
    const html = renderToStaticMarkup(<ServerDialog current="https://own.example" defaultUrl="" onClose={noop} />)
    expect(html).not.toContain('Use default')
  })
})
