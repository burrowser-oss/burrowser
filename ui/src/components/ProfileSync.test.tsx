import { renderToStaticMarkup } from 'react-dom/server'
import { describe, expect, it, vi } from 'vitest'
import type { SyncStatus } from '../bridge'
import { DeleteCloudCopy, SyncBadge, SyncPanel } from './ProfileSync'

vi.mock('../bridge', () => ({ api: {}, errorText: String }))

const noop = () => {}
const html = (status: SyncStatus, running = false) =>
  renderToStaticMarkup(<SyncPanel name="Work" status={status} running={running} busy={false} onToggle={noop} onNow={noop} onResolve={noop} onPlans={noop} />)

describe('SyncPanel', () => {
  it('is an off switch that cannot be turned on while the browser is open', () => {
    expect(html({ state: 'off' })).toContain('aria-checked="false"')
    expect(html({ state: 'off' })).not.toContain('disabled')
    expect(html({ state: 'off' }, true)).toContain('disabled')
    expect(html({ state: 'off' })).not.toContain('Sync now')
  })

  it('can be turned off while the browser is open', () => {
    expect(html({ state: 'pending' }, true)).not.toMatch(/role="switch"[^>]*disabled/)
  })

  it('asks which copy to keep, and says to close the browser first', () => {
    const h = html({ state: 'conflict' })
    expect(h).toContain('Work changed on two computers')
    expect(h).toContain('Keep the other computer&#x27;s copy')
    expect(h).toContain('Keep this computer&#x27;s copy')
    expect(html({ state: 'conflict' }, true).match(/disabled/g)).toHaveLength(2)
  })

  it('shows the last problem, with the way to plans when that is the cause', () => {
    const offline = html({ state: 'pending', problem: { code: 'sync_offline', message: 'No connection.' } })
    expect(offline).toContain('No connection.')
    expect(offline).not.toContain('See plans')
    expect(html({ state: 'pending', problem: { code: 'sync_plan_required', message: 'Paid.' } })).toContain('See plans')
  })
})

describe('SyncBadge', () => {
  it('says in the list whether each profile is synced', () => {
    const badge = (state?: SyncStatus['state']) => renderToStaticMarkup(<SyncBadge state={state} />)
    expect(badge('synced')).toContain('Synced')
    expect(badge('off')).toContain('Not synced')
    expect(badge(undefined)).toContain('Not synced')
    expect(badge('pending')).toContain('Not uploaded yet')
    expect(badge('syncing')).toContain('Syncing')
    expect(badge('conflict')).toContain('Two versions')
  })
})

describe('DeleteCloudCopy', () => {
  it('says what happens to the cloud copy either way', () => {
    const off = renderToStaticMarkup(<DeleteCloudCopy on={false} onChange={noop} />)
    expect(off).toContain('aria-checked="false"')
    expect(off).toContain('stays in the cloud')
    const on = renderToStaticMarkup(<DeleteCloudCopy on onChange={noop} />)
    expect(on).toContain('aria-checked="true"')
    expect(on).toContain('Other computers keep the profile')
  })
})
