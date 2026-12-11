import { beforeEach, describe, expect, it, vi } from 'vitest'

async function load(search = '') {
  vi.stubGlobal('location', { search })
  vi.resetModules()
  const { mockApi } = await import('./mock')
  return mockApi()
}

beforeEach(() => {
  vi.unstubAllGlobals()
})

describe('mock projects', () => {
  it('starts with the default project and game2', async () => {
    const api = await load()
    const list = await api.projectsList()
    expect(list.map((p) => [p.name, p.isDefault, p.missing])).toEqual([
      ['Burrowser', true, false],
      ['game2', false, false],
    ])
    expect(list[0].path).toBe('/Users/demo/Burrowser')
  })

  it('marks game2 missing in the project-missing scenario', async () => {
    const api = await load('?scenario=project-missing')
    const game2 = (await api.projectsList()).find((p) => p.name === 'game2')
    expect(game2?.missing).toBe(true)
  })

  it('rejects adding the same path twice with already_added', async () => {
    const api = await load()
    const added = await api.projectsAdd('/Users/demo/shop')
    expect(added.name).toBe('shop')
    await expect(api.projectsAdd('/Users/demo/shop')).rejects.toMatchObject({ code: 'already_added' })
    await expect(api.projectsAdd('/Users/demo/game2')).rejects.toMatchObject({ code: 'already_added' })
  })

  it('the download scenario shows one download in the project, and reveals only project files', async () => {
    const api = await load('?scenario=download')
    expect(api.mock.autoplay).toBe('Download my latest invoice from the shop')
    const events: { type: string; path?: string }[] = []
    const off = api.on('bw://chat', ({ event }) => void events.push(event))
    const project = (await api.projectsList())[0]
    await api.chatSend({ agentId: 'claude', scope: { kind: 'all' }, projectId: project.id, prompt: 'go' })
    await vi.waitFor(() => expect(events.some((e) => e.type === 'done')).toBe(true), { timeout: 5000 })
    off()
    const downloads = events.filter((e) => e.type === 'download')
    expect(downloads).toEqual([{ type: 'download', path: '/Users/demo/Burrowser/downloads/Invoice 2026-11 r\u00e9sum\u00e9.pdf' }])
    await expect(api.projectsRevealPath(downloads[0].path!)).resolves.toBeUndefined()
    await expect(api.projectsRevealPath('/Users/demo/secret.txt')).rejects.toMatchObject({ code: 'outside_projects' })
    await expect(api.projectsRevealPath('/Users/demo/Burrowser/../secret.txt')).rejects.toMatchObject({ code: 'outside_projects' })
  })

  it('rejects removing the default project', async () => {
    const api = await load()
    const def = (await api.projectsList()).find((p) => p.isDefault)!
    await expect(api.projectsRemove(def.id)).rejects.toMatchObject({ code: 'invalid_params' })
    const other = (await api.projectsList()).find((p) => !p.isDefault)!
    await api.projectsRemove(other.id)
    expect((await api.projectsList()).length).toBe(1)
  })

  it('moves the tasks of a removed project to the default one', async () => {
    const api = await load()
    const [def, other] = await api.projectsList()
    const t = await api.tasksCreate({
      name: 'Moved',
      prompt: 'Check the inbox',
      agentId: 'claude',
      scope: { kind: 'all' },
      schedule: { kind: 'manual' },
      enabled: true,
      notifyDone: false,
      projectId: other.id,
    })
    await api.projectsRemove(other.id)
    expect((await api.tasksList()).find((x) => x.id === t.id)!.projectId).toBe(def.id)
  })

  it('emits bw://projects after a change and picks a folder', async () => {
    const api = await load()
    const cb = vi.fn()
    api.on('bw://projects', cb)
    await api.projectsCreate('Taxes')
    expect(cb).toHaveBeenCalledTimes(1)
    expect(await api.pickFolder()).toBe('/Users/demo/game2')
  })
})

describe('mock tasks', () => {
  it('words the schedule alone and inside "It runs ..." like Rust', async () => {
    const api = await load()
    const input = { name: 'T', prompt: 'p', agentId: 'claude' as const, scope: { kind: 'all' as const }, enabled: true, notifyDone: false, projectId: '' }
    const daily = await api.tasksCreate({ ...input, schedule: { kind: 'daily', at: '09:00' } })
    expect([daily.scheduleText, daily.scheduleWhen]).toEqual(['Every day at 9:00 AM', 'every day at 9:00 AM'])
    const weekly = await api.tasksCreate({ ...input, schedule: { kind: 'weekly', days: [4, 1], at: '08:30' } })
    expect(weekly.scheduleWhen).toBe('Mondays and Thursdays at 8:30 AM')
    const manual = await api.tasksCreate({ ...input, schedule: { kind: 'manual' } })
    expect(manual.scheduleWhen).toBe('only when you run it')
  })

  it('declines only a run that waits for an OK', async () => {
    const api = await load()
    const [task] = await api.tasksList()
    const [rec] = await api.tasksRuns(task.id)
    await expect(api.tasksDecline(task.id, 'nope')).rejects.toMatchObject({ code: 'not_found' })
    if (rec) await expect(api.tasksDecline(task.id, rec.id)).rejects.toMatchObject({ code: 'invalid_params' })
  })
})

describe('mock language', () => {
  it('starts in English following the system', async () => {
    const api = await load()
    expect(await api.i18nGet()).toEqual({ setting: 'system', lang: 'en' })
  })

  it('takes ?lang= and announces a change', async () => {
    const api = await load('?lang=de')
    expect(await api.i18nGet()).toEqual({ setting: 'de', lang: 'de' })
    const seen: unknown[] = []
    api.on('bw://language', (s) => seen.push(s))
    expect(await api.i18nSet('zh-CN')).toEqual({ setting: 'zh-CN', lang: 'zh-CN' })
    expect(seen).toEqual([{ setting: 'zh-CN', lang: 'zh-CN' }])
    expect(await api.i18nSet('xx')).toEqual({ setting: 'system', lang: 'en' })
  })
})

describe('connect preview errors', () => {
  it('a stale preview is told by its code, not its words', async () => {
    const api = await load()
    const { errorCode } = await import('./index')
    const err = await api.revealPlan('gone').catch((e: unknown) => e)
    expect(errorCode(err)).toBe('preview_stale')
    expect(errorCode({ code: 'agent', message: 'This preview is out of date.' })).toBe('agent')
    expect(errorCode('plain text')).toBeNull()
  })
})
