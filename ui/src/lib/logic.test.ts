import { describe, expect, it } from 'vitest'
import { describePermission, describeTool, maskedArgs, permissionTitle } from './tools'
import { emptyThread, reduceThread, resumeFor, type ThreadState } from './thread'
import { lineDiff, maskSecret } from './diff'
import { relativeTime } from './time'
import type { ChatEvent } from '../bridge/types'

describe('describeTool', () => {
  it('names Burrowser actions in the person\'s words', () => {
    expect(describeTool('mcp__burrowser__navigate', { url: 'https://www.linkedin.com/messaging/' })).toMatchObject({
      line: 'Open linkedin.com/messaging',
      target: 'linkedin.com/messaging',
      icon: 'globe',
    })
    expect(describeTool('mcp__burrowser__click', { selector: "button[aria-label='Focused']" })).toMatchObject({
      line: 'Click Focused',
      target: 'Focused',
    })
    expect(describeTool('mcp__burrowser__open_profile', { profile: 'Work' })).toMatchObject({ line: 'Open profile Work', target: 'Work' })
    expect(describeTool('mcp__burrowser__read_page', {})).toMatchObject({ line: 'Read the page', target: '' })
    expect(describeTool('mcp__burrowser__screenshot', {}).line).toBe('Screenshot the page')
    expect(describeTool('mcp__burrowser__close_profile', {}).line).toBe('Close the browser')
    expect(describeTool('mcp__burrowser__request_human', { reason: 'Sign in' })).toMatchObject({ line: 'Ask you Sign in', target: 'Sign in' })
  })

  it('cuts the line into wording and values, in the language\'s order', () => {
    expect(describeTool('mcp__burrowser__navigate', { url: 'https://a.example/' }).segments).toEqual([
      { text: 'Open ', arg: false },
      { text: 'a.example', arg: true },
    ])
    const de = (key: string, vars?: Record<string, string | number>) =>
      key === 'tool.navigate.line' ? `${vars?.url} öffnen` : key
    expect(describeTool('mcp__burrowser__navigate', { url: 'https://a.example/' }, de)).toMatchObject({
      line: 'a.example öffnen',
      segments: [
        { text: 'a.example', arg: true },
        { text: ' öffnen', arg: false },
      ],
    })
  })

  it('names the recipe tools', () => {
    expect(describeTool('mcp__burrowser__list_recipes', {}).line).toBe('Look up site recipes')
    expect(describeTool('mcp__burrowser__run_recipe', { recipe: 'github/repo' })).toMatchObject({ line: 'Run the recipe github/repo', target: 'github/repo' })
  })

  it('falls back to the raw name for other tools', () => {
    expect(describeTool('WebSearch', { query: 'burrows' })).toMatchObject({ line: 'WebSearch burrows', target: 'burrows', icon: 'tool' })
    expect(describeTool('WebSearch', {}).line).toBe('WebSearch')
  })

  it('never shows typed secrets', () => {
    const d = describeTool('mcp__burrowser__fill', { selector: 'input[name=password]', value: 'hunter2' })
    expect(d.line).toBe('Type •••• into password')
    expect(describeTool('mcp__burrowser__fill', { selector: '#search', value: 'shoes' }).line).toBe('Type "shoes" into #search')
    expect(maskedArgs('mcp__burrowser__fill', { selector: '#cc-number', value: '4242424242424242' })).not.toContain('4242')
    expect(maskedArgs('mcp__burrowser__fill', { selector: '#search', value: 'shoes' })).toContain('shoes')
    expect(maskedArgs('mcp__burrowser__fill', { selector: '#otp', value: '123456' })).toContain('••••')
  })
})

const ev = (event: ChatEvent, runId = 'r1') => ({ runId, event, at: 1000 })

describe('reduceThread', () => {
  const start = (): ThreadState =>
    reduceThread(emptyThread(), { kind: 'user', id: 'u1', text: 'Check my inbox', at: 900, runId: 'r1', agent: 'Claude Code', identity: 'Work' })

  it('adds the prompt and marks the run as running', () => {
    const s = start()
    expect(s.items).toHaveLength(1)
    expect(s.running).toBe('r1')
  })

  it('groups consecutive tool calls and resolves them', () => {
    let s = start()
    s = reduceThread(s, ev({ type: 'text', id: 't1', text: 'Opening.' }))
    s = reduceThread(s, ev({ type: 'tool', id: 'a', name: 'mcp__burrowser__open_profile', input: { profile: 'Work' } }))
    s = reduceThread(s, ev({ type: 'tool_result', id: 'a', ok: true }))
    s = reduceThread(s, ev({ type: 'tool', id: 'b', name: 'mcp__burrowser__navigate', input: { url: 'https://x.com' } }))
    s = reduceThread(s, ev({ type: 'tool_result', id: 'b', ok: false, output: 'net::ERR' }))
    expect(s.items.map((i) => i.kind)).toEqual(['user', 'agent', 'tools'])
    const tools = s.items[2]
    if (tools.kind !== 'tools') throw new Error()
    expect(tools.calls.map((c) => c.status)).toEqual(['done', 'error'])
    expect(tools.calls[1].output).toBe('net::ERR')
  })

  it('a request_human call waits for the person', () => {
    let s = start()
    s = reduceThread(s, ev({ type: 'tool', id: 'h', name: 'mcp__burrowser__request_human', input: { reason: 'Sign in' } }))
    const t = s.items[1]
    if (t.kind !== 'tools') throw new Error()
    expect(t.calls[0].status).toBe('needs')
  })

  it('appends text to a new agent message after tools', () => {
    let s = start()
    s = reduceThread(s, ev({ type: 'tool', id: 'a', name: 'x', input: {} }))
    s = reduceThread(s, ev({ type: 'text', id: 't2', text: 'Done.' }))
    expect(s.items.map((i) => i.kind)).toEqual(['user', 'tools', 'agent'])
  })

  it('reports a failed MCP connection and a failed run', () => {
    let s = start()
    s = reduceThread(s, ev({ type: 'init', mcpOk: false, sessionId: 'sess' }))
    s = reduceThread(s, ev({ type: 'done', ok: false, error: 'Invalid API key' }))
    const notices = s.items.filter((i) => i.kind === 'notice')
    expect(notices).toHaveLength(2)
    expect(s.running).toBeNull()
    expect(s.sessionId).toBe('sess')
  })

  it('notice events become info notices', () => {
    let s = start()
    s = reduceThread(s, ev({ type: 'notice', text: 'Codex can only read project files for now.' }))
    const n = s.items[1]
    if (n.kind !== 'notice') throw new Error()
    expect(n.tone).toBe('info')
    expect(n.text).toBe('Codex can only read project files for now.')
    expect(s.running).toBe('r1')
  })

  it('a stop is an info note, not an error', () => {
    let s = start()
    s = reduceThread(s, ev({ type: 'done', ok: false, error: 'Stopped' }))
    const n = s.items[1]
    if (n.kind !== 'notice') throw new Error()
    expect(n.tone).toBe('info')
    expect(n.text).toBe('Stopped. Claude Code did not finish this request.')
  })

  it('finishing marks running tools as done and records the session', () => {
    let s = start()
    s = reduceThread(s, ev({ type: 'tool', id: 'a', name: 'x', input: {} }))
    s = reduceThread(s, ev({ type: 'done', ok: true, result: 'ok', durationMs: 48210, sessionId: 'sess2' }))
    const t = s.items[1]
    if (t.kind !== 'tools') throw new Error()
    expect(t.calls[0].status).toBe('done')
    expect(s.sessionId).toBe('sess2')
    expect(s.lastDurationMs).toBe(48210)
  })

  it('a download becomes a row with its file name, also after the run ended', () => {
    const path = '/Users/me/My Project \u9879\u76ee/downloads/Q3 r\u00e9sum\u00e9.pdf'
    let s = reduceThread(start(), ev({ type: 'download', path }))
    expect(s.items[1]).toEqual({ kind: 'download', id: 'dl-r1-1', path, name: 'Q3 r\u00e9sum\u00e9.pdf', at: 1000 })
    s = reduceThread(s, ev({ type: 'done', ok: true }))
    // a download that finishes after the answer still shows, once per file
    s = reduceThread(s, ev({ type: 'download', path: 'C:\\Users\\me\\Burrowser\\downloads\\b.zip' }))
    s = reduceThread(s, ev({ type: 'download', path }))
    expect(s.items.filter((i) => i.kind === 'download').map((i) => (i.kind === 'download' ? i.name : ''))).toEqual(['Q3 r\u00e9sum\u00e9.pdf', 'b.zip'])
    // but not one of a run this thread never had
    expect(reduceThread(s, ev({ type: 'download', path: '/x/c.txt' }, 'other')).items).toHaveLength(s.items.length)
  })

  it('ignores events of another run', () => {
    const s = reduceThread(start(), ev({ type: 'text', id: 'x', text: 'stale' }, 'old'))
    expect(s.items).toHaveLength(1)
  })

  it('resumes a session only with the agent that made it', () => {
    let s = reduceThread(start(), ev({ type: 'done', ok: true, sessionId: 'claude-1' }))
    expect(resumeFor(s, 'Claude Code')).toBe('claude-1')
    expect(resumeFor(s, 'Codex')).toBeUndefined()
    s = reduceThread(s, { kind: 'user', id: 'u2', text: 'Next', at: 1000, runId: 'r2', agent: 'Codex', identity: 'Work' })
    expect(s.sessionId).toBeUndefined()
    s = reduceThread(s, { runId: 'r2', at: 1001, event: { type: 'done', ok: true, sessionId: 'thread-9' } })
    expect(resumeFor(s, 'Codex')).toBe('thread-9')
    expect(resumeFor(s, 'Claude Code')).toBeUndefined()
  })
})

describe('permission cards', () => {
  const start = (): ThreadState =>
    reduceThread(emptyThread(), { kind: 'user', id: 'u1', text: 'Count my files', at: 900, runId: 'r1', agent: 'Claude Code', identity: 'Work' })
  const ask = (id = 'q1'): ChatEvent => ({ type: 'permission', id, tool: 'Bash', input: { command: 'ls ~/Documents | wc -l' } })
  const calls = (s: ThreadState) => s.items.flatMap((i) => (i.kind === 'tools' ? i.calls : []))

  it('permission events add an asking call and the answer settles it', () => {
    let s = start()
    s = reduceThread(s, ev(ask('q1')))
    expect(calls(s)).toHaveLength(1)
    expect(calls(s)[0]).toMatchObject({ kind: 'permission', name: 'Bash', status: 'asking', permissionId: 'q1' })
    s = reduceThread(s, ev({ type: 'permission_answered', id: 'q1', allowed: true }))
    expect(calls(s)[0].status).toBe('allowed')
    s = reduceThread(s, ev(ask('q2')))
    s = reduceThread(s, ev({ type: 'permission_answered', id: 'q2', allowed: false, reason: 'declined' }))
    expect(calls(s)[1].status).toBe('declined')
    s = reduceThread(s, ev(ask('q3')))
    s = reduceThread(s, ev({ type: 'permission_answered', id: 'q3', allowed: false, reason: 'stopped' }))
    expect(calls(s)[2].status).toBe('cancelled')
  })

  it('ignores a permission that arrives after its answer', () => {
    let s = start()
    s = reduceThread(s, ev({ type: 'permission_answered', id: 'q1', allowed: false, reason: 'closed' }))
    s = reduceThread(s, ev(ask('q1')))
    expect(calls(s)).toHaveLength(0)
    // a second copy of the same request is not drawn twice either
    s = reduceThread(s, ev(ask('q2')))
    s = reduceThread(s, ev(ask('q2')))
    expect(calls(s)).toHaveLength(1)
  })

  it('a sent answer locks the card until the shell settles it', () => {
    let s = start()
    s = reduceThread(s, ev(ask('q1')))
    s = reduceThread(s, { kind: 'answer_sent', id: 'q1', allow: true })
    expect(calls(s)[0]).toMatchObject({ status: 'asking', answerSent: 'allow' })
    // a second click finds the request gone: the card is not marked cancelled
    s = reduceThread(s, { kind: 'answer_lost', id: 'q1', at: 1100 })
    expect(calls(s)[0].status).toBe('asking')
    s = reduceThread(s, ev({ type: 'permission_answered', id: 'q1', allowed: true }))
    expect(calls(s)[0].status).toBe('allowed')
  })

  it('the shell\'s answer replaces a card cancelled only here', () => {
    let s = start()
    s = reduceThread(s, ev(ask('q1')))
    s = reduceThread(s, { kind: 'answer_lost', id: 'q1', at: 1100 })
    expect(calls(s)[0]).toMatchObject({ status: 'cancelled', localOnly: true })
    s = reduceThread(s, ev({ type: 'permission_answered', id: 'q1', allowed: false, reason: 'declined' }))
    expect(calls(s)[0].status).toBe('declined')
    expect(calls(s)[0].localOnly).toBeUndefined()
    // a settled card does not change again
    s = reduceThread(s, ev({ type: 'permission_answered', id: 'q1', allowed: true }))
    expect(calls(s)[0].status).toBe('declined')
  })

  it('a run that ends while asking cancels the card', () => {
    let s = start()
    s = reduceThread(s, ev(ask('q1')))
    s = reduceThread(s, ev({ type: 'done', ok: false, error: 'Stopped' }))
    expect(calls(s)[0].status).toBe('cancelled')
  })

  it('says what is asked in the person\'s words', () => {
    expect(describePermission('Bash', { command: 'ls ~/Documents' })).toEqual({ verb: 'run a command', detail: 'ls ~/Documents' })
    expect(describePermission('Edit', { file_path: '/Users/me/a.md' })).toEqual({ verb: 'change a file', detail: '/Users/me/a.md' })
    expect(describePermission('Write', { file_path: '/Users/me/b.md', content: 'x' })).toEqual({ verb: 'change a file', detail: '/Users/me/b.md' })
    expect(describePermission('Read', { file_path: '/etc/hosts' })).toEqual({ verb: 'read a file', detail: '/etc/hosts' })
    expect(describePermission('Grep', { pattern: 'x', path: '/etc' })).toEqual({ verb: 'use Grep', detail: '{"pattern":"x","path":"/etc"}' })
  })

  it('titles a command without the sandbox as such, not as outside the project', () => {
    expect(permissionTitle('Claude', 'Taxes', 'Read', { file_path: '/etc/hosts' })).toBe('Claude wants to read a file outside the Taxes project')
    expect(permissionTitle('Claude', null, 'Bash', { command: 'ls ~' })).toBe('Claude wants to run a command outside its project')
    expect(permissionTitle('Claude', 'Taxes', 'Bash', { command: 'npm install', dangerouslyDisableSandbox: true })).toBe(
      'Claude wants to run a command without the sandbox',
    )
    // Windows has no sandbox: every command is asked for, also inside the project
    for (const tool of ['Bash', 'PowerShell'])
      expect(permissionTitle('Claude', 'Taxes', tool, { command: 'dir' }, 'C:\\Users\\me\\Taxes')).toBe('Claude wants to run a command without the sandbox')
    expect(permissionTitle('Claude', 'Taxes', 'Read', { file_path: 'C:\\x' }, 'C:\\Users\\me\\Taxes')).toBe('Claude wants to read a file outside the Taxes project')
  })

  it("names changes to the project's agent settings, never as outside the project", () => {
    const root = '/Users/me/My Taxes'
    const t = (tool: string, file_path: string) => permissionTitle('Claude', 'Taxes', tool, { file_path }, root)
    expect(t('Edit', `${root}/.mcp.json`)).toBe("Claude wants to change this project's agent settings")
    expect(t('Write', `${root}/.claude/settings.json`)).toBe("Claude wants to change this project's agent settings")
    expect(t('Write', `${root}/.claude/agents/x.md`)).toBe("Claude wants to change this project's agent settings")
    // another file inside the project is not called outside it
    expect(t('Edit', `${root}/notes.md`)).toBe('Claude wants to change a file in the Taxes project')
    // look-alikes and other projects
    expect(t('Edit', '/Users/me/My Taxes 2/.mcp.json')).toBe('Claude wants to change a file outside the Taxes project')
    expect(t('Edit', `${root}/.claudex/a`)).toBe('Claude wants to change a file in the Taxes project')
    expect(t('Edit', `${root}/../x/.mcp.json`)).toBe('Claude wants to change a file outside the Taxes project')
    // without the project's path: as before
    expect(permissionTitle('Claude', 'Taxes', 'Edit', { file_path: `${root}/.mcp.json` })).toBe('Claude wants to change a file outside the Taxes project')
  })
})

describe('lineDiff', () => {
  it('marks added and removed lines', () => {
    expect(lineDiff('a\nb\n', 'a\nc\nb\n')).toEqual([
      { t: ' ', line: 'a' },
      { t: '+', line: 'c' },
      { t: ' ', line: 'b' },
    ])
    expect(lineDiff('x = 1\n', 'y = 2\n')).toEqual([
      { t: '-', line: 'x = 1' },
      { t: '+', line: 'y = 2' },
    ])
    expect(lineDiff('', 'new\n')).toEqual([{ t: '+', line: 'new' }])
  })
})

describe('maskSecret', () => {
  it('masks every occurrence but the last four characters', () => {
    expect(maskSecret('Bearer abcdef0123 and abcdef0123', 'abcdef0123')).toBe('Bearer ••••••0123 and ••••••0123')
    expect(maskSecret('nothing', '')).toBe('nothing')
  })
})

describe('relativeTime', () => {
  const now = 1_000_000_000_000
  it('reads like a person', () => {
    expect(relativeTime(now - 20_000, now)).toBe('just now')
    expect(relativeTime(now - 4 * 60_000, now)).toBe('4 minutes ago')
    expect(relativeTime(now - 60 * 60_000, now)).toBe('1 hour ago')
    expect(relativeTime(now - 3 * 86_400_000, now)).toBe('3 days ago')
    expect(relativeTime(undefined, now)).toBe('Never used')
  })
})

import { shortPath } from './paths'

describe('shortPath', () => {
  it('shortens home folders on every desktop platform', () => {
    expect(shortPath('/Users/maya/.codex/config.toml')).toBe('~/.codex/config.toml')
    expect(shortPath('/home/maya/.config/x')).toBe('~/.config/x')
    expect(shortPath('C:\\Users\\Maya\\.cursor\\mcp.json')).toBe('~\\.cursor\\mcp.json')
    expect(shortPath('C:/Users/Maya/.gemini/settings.json')).toBe('~/.gemini/settings.json')
    expect(shortPath('/opt/homebrew/bin/codex')).toBe('/opt/homebrew/bin/codex')
    expect(shortPath('/Users/mayabc')).toBe('~')
  })
})
