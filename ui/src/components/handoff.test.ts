import { describe, expect, it, vi } from 'vitest'
import type { HandoffView } from '../bridge'
import { tEn } from '../i18n/core'
import { whoLine } from './handoff'

// pure function only: the bridge is not needed
vi.mock('../bridge', () => ({ api: {} }))

const view = (identity: string): HandoffView => ({
  sessionId: 's1',
  identity,
  agent: 'Codex',
  kind: 'login',
  host: 'x.com',
  title: 'Sign in to x.com',
  text: '',
  notifyTitle: '',
  notifyBody: '',
  primary: 'Open the window',
  opened: false,
})

describe('whoLine', () => {
  it('names the profile only when Rust knows it', () => {
    expect(whoLine(view('Work'), tEn)).toBe('Work profile, asked by Codex')
    expect(whoLine(view(''), tEn)).toBe('Asked by Codex')
  })
})
