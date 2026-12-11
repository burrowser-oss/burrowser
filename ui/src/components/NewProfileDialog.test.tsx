import { renderToStaticMarkup } from 'react-dom/server'
import { describe, expect, it, vi } from 'vitest'
import { NewProfileDialog } from './NewProfileDialog'

// static render only: nothing is created, so the bridge is not needed
vi.mock('../bridge', () => ({ api: {}, errorText: String }))

const labels = (html: string) => [...html.matchAll(/class="bw-label"[^>]*>([^<]+)</g)].map((m) => m[1])
const noop = () => {}

describe('NewProfileDialog', () => {
  it('shows only name, device and proxy until More options is opened', () => {
    const html = renderToStaticMarkup(<NewProfileDialog knownGroups={['Work']} onClose={noop} onCreated={noop} />)
    expect(labels(html)).toEqual(['Name', 'Device', 'Proxy'])
    expect(html).toContain('<option value="host" selected="">Same as this computer</option>')
    // Mac and Android are added only once Burrowser says this computer and engine allow them.
    expect([...html.matchAll(/<option value="([a-z]+)"/g)].map((m) => m[1])).toEqual(['host', 'windows'])
    expect(html).toMatch(/aria-expanded="false"[^>]*>.*More options/)
    expect(html).not.toContain('Start page')
  })

  it('More options adds the start page and groups', () => {
    const html = renderToStaticMarkup(<NewProfileDialog knownGroups={['Work']} onClose={noop} onCreated={noop} initialMore />)
    expect(labels(html)).toEqual(['Name', 'Device', 'Proxy', 'Start page', 'Groups'])
    expect(html).toContain('role="checkbox" aria-checked="false">Work')
  })
})

describe('NewProfileDialog devices', () => {
  it('lists the devices it is given, Android included', () => {
    const html = renderToStaticMarkup(<NewProfileDialog knownGroups={[]} onClose={noop} onCreated={noop} initialChoices={['host', 'windows', 'mac', 'android']} />)
    expect([...html.matchAll(/<option value="[a-z]+"[^>]*>([^<]+)</g)].map((m) => m[1])).toEqual(['Same as this computer', 'Windows PC', 'Mac', 'Android phone'])
  })
})
