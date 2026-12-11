import { describe, expect, it } from 'vitest'
import { en } from '../i18n/core'
import { permissionTitle } from './tools'

// the title keys are built from parts, so every combination is rendered here
describe('permissionTitle keys', () => {
  const tools = ['Bash', 'Edit', 'Read', 'Grep']
  const projects = ['Shop', null]
  const cases: [string, Record<string, unknown>, string | null][] = []
  for (const tool of tools) {
    cases.push([tool, { file_path: '/x/a.txt' }, null])
    cases.push([tool, { file_path: '/x/a.txt', dangerouslyDisableSandbox: true }, null])
    cases.push([tool, { file_path: '/proj/a.txt' }, '/proj'])
    cases.push([tool, { file_path: '/proj/.mcp.json' }, '/proj'])
  }
  for (const project of projects)
    for (const [tool, input, path] of cases) {
      it(`${tool} ${JSON.stringify(input)} ${path ?? '-'} in ${project ?? 'no project'}`, () => {
        const title = permissionTitle('Claude Code', project, tool, input, path)
        expect(title.startsWith('Claude Code wants to')).toBe(true)
        expect(title).not.toMatch(/permission\.title|\{\w+\}/)
        if (project) expect(title).not.toContain('its project')
      })
    }

  it('has every title key in English, none empty', () => {
    const keys = Object.keys(en).filter((k) => k.startsWith('permission.title.'))
    expect(keys.length).toBe(15)
    for (const k of keys) expect(en[k].trim()).not.toBe('')
  })
})
