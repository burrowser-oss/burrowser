import { tEn, type T } from '../i18n/core'

export type ToolIcon = 'globe' | 'pointer' | 'type' | 'camera' | 'reader' | 'eyes' | 'identity' | 'close' | 'tool'

/** A piece of a tool line: fixed wording, or a value from the call (a URL, a field, a reason). */
export interface ToolSegment {
  text: string
  arg: boolean
}

export interface ToolLabel {
  /** The whole line, like "Open linkedin.com" or "Read the page". */
  line: string
  /** The same line cut into wording and values, so values can be styled. */
  segments: ToolSegment[]
  /** The call's main value (URL, field, reason), or '' when the line has none. */
  target: string
  icon: ToolIcon
}

const SENSITIVE = /pass|pwd|otp|one-time|code|card|cc-|cvc|cvv|ssn|secret|token|pin\b|iban|account/i
const MASK = '••••'

function short(n: string): string {
  return n.replace(/^mcp__burrowser__/, '')
}

function stripUrl(u: string): string {
  return u.replace(/^https?:\/\//, '').replace(/^www\./, '').replace(/\/$/, '')
}

/** "button[aria-label='Focused']" -> "Focused"; "input[name=password]" -> "password". */
function humanSelector(sel: string): string {
  const aria = sel.match(/aria-label\s*=\s*['"]?([^'"\]]+)/i)
  if (aria) return aria[1]
  const named = sel.match(/(?:name|placeholder|id)\s*=\s*['"]?([^'"\]]+)/i)
  if (named) return named[1]
  return sel
}

function str(v: unknown): string {
  return typeof v === 'string' ? v : ''
}

export function isSensitiveFill(input: Record<string, unknown>): boolean {
  return SENSITIVE.test(str(input.selector))
}

/**
 * One whole phrase per tool, so each language orders the words itself. The template is read with
 * its placeholders kept, then cut at them, so the values can be styled apart from the wording.
 */
function phrase(t: T, key: string, vars: Record<string, string>, target: string, icon: ToolIcon): ToolLabel {
  const template = t(key, Object.fromEntries(Object.keys(vars).map((k) => [k, `{${k}}`])))
  const segments: ToolSegment[] = []
  for (const piece of template.split(/(\{\w+\})/)) {
    if (!piece) continue
    const name = piece.slice(1, -1)
    const isArg = piece.startsWith('{') && Object.prototype.hasOwnProperty.call(vars, name)
    segments.push(isArg ? { text: vars[name], arg: true } : { text: piece, arg: false })
  }
  return { line: segments.map((s) => s.text).join('').trim(), segments, target, icon }
}

export function describeTool(name: string, input: Record<string, unknown>, t: T = tEn): ToolLabel {
  switch (short(name)) {
    case 'list_profiles':
      return phrase(t, 'tool.listProfiles.line', {}, '', 'identity')
    case 'open_profile': {
      const profile = str(input.profile)
      return phrase(t, 'tool.openProfile.line', { name: profile }, profile, 'identity')
    }
    case 'navigate': {
      const url = stripUrl(str(input.url))
      return phrase(t, 'tool.navigate.line', { url }, url, 'globe')
    }
    case 'read_page':
      return phrase(t, 'tool.readPage.line', {}, '', 'reader')
    case 'click': {
      const target = humanSelector(str(input.selector))
      return phrase(t, 'tool.click.line', { target }, target, 'pointer')
    }
    case 'fill': {
      const field = humanSelector(str(input.selector))
      const value = isSensitiveFill(input) ? MASK : `"${str(input.value)}"`
      return phrase(t, 'tool.fill.line', { value, field }, field, 'type')
    }
    case 'list_recipes':
      return phrase(t, 'tool.listRecipes.line', {}, '', 'reader')
    case 'run_recipe': {
      const recipe = str(input.recipe)
      return phrase(t, 'tool.runRecipe.line', { recipe }, recipe, 'reader')
    }
    case 'screenshot':
      return phrase(t, 'tool.screenshot.line', {}, '', 'camera')
    case 'request_human': {
      const reason = str(input.reason)
      return phrase(t, 'tool.requestHuman.line', { reason }, reason, 'eyes')
    }
    case 'close_profile':
      return phrase(t, 'tool.closeProfile.line', {}, '', 'close')
    default: {
      // another agent's tool: its raw name, and its first text argument as is
      const first = Object.values(input).find((v) => typeof v === 'string')
      const detail = typeof first === 'string' ? first : ''
      return phrase(t, 'tool.other.line', { tool: name, detail }, detail, 'tool')
    }
  }
}

/** Arguments as shown in the expanded row; typed secrets are masked. */
export function maskedArgs(name: string, input: Record<string, unknown>): string {
  const copy: Record<string, unknown> = { ...input }
  if (short(name) === 'fill' && isSensitiveFill(input)) copy.value = MASK
  return JSON.stringify(copy, null, 2)
}

export type PermissionKind = 'run' | 'change' | 'read' | 'use'

export interface PermissionLabel {
  /** Follows "<Agent> wants to". */
  verb: string
  /** The command or path as given, else the input as compact JSON. */
  detail: string
}

const RUN = new Set(['Bash', 'PowerShell'])
const CHANGE = new Set(['Edit', 'Write', 'MultiEdit', 'NotebookEdit'])

/** How a permission request is worded, by Claude Code's tool name. */
export function permissionKind(tool: string): PermissionKind {
  if (RUN.has(tool)) return 'run'
  if (CHANGE.has(tool)) return 'change'
  return tool === 'Read' ? 'read' : 'use'
}

/** What a permission card asks for (Claude Code's tool names). */
export function describePermission(tool: string, input: Record<string, unknown>, t: T = tEn): PermissionLabel {
  const json = JSON.stringify(input)
  if (RUN.has(tool)) return { verb: t('permission.verb.run'), detail: str(input.command) || json }
  if (CHANGE.has(tool)) return { verb: t('permission.verb.change'), detail: str(input.file_path) || str(input.notebook_path) || json }
  if (tool === 'Read') return { verb: t('permission.verb.read'), detail: str(input.file_path) || json }
  return { verb: t('permission.verb.use', { tool }), detail: json }
}

/** `p` with `.` and `..` resolved and backslashes as `/`, for comparing paths. */
function normalPath(p: string): string {
  const out: string[] = []
  for (const part of p.replace(/\\/g, '/').split('/')) {
    if (part === '..') out.pop()
    else if (part !== '.' && (part !== '' || out.length === 0)) out.push(part)
  }
  return out.join('/')
}

/** Where a file is relative to the project: its agent settings (.mcp.json, .claude/), elsewhere inside, or outside. */
function placeInProject(file: string, root: string): 'settings' | 'inside' | 'outside' {
  const f = normalPath(file)
  const r = normalPath(root).replace(/\/+$/, '')
  if (!r || !f.startsWith(`${r}/`)) return 'outside'
  const rest = f.slice(r.length + 1)
  return rest === '.mcp.json' || rest.startsWith('.claude/') ? 'settings' : 'inside'
}

/**
 * The permission card's title. A command asked to run without the sandbox may stay inside the
 * project, so it is not called "outside" it; nor is a file change inside the project (Claude asks
 * for its agent settings, .mcp.json and .claude/, which run with the next run). On Windows there is
 * no sandbox, so every command is asked for and may well stay inside the project.
 */
export function permissionTitle(
  agent: string,
  project: string | null,
  tool: string,
  input: Record<string, unknown>,
  projectPath?: string | null,
  t: T = tEn,
): string {
  const kind = permissionKind(tool)
  // whole sentences per case, so each language can order the words itself
  const where = project ? 'named' : 'unnamed'
  const vars = { agent, project: project ?? '', tool }
  const windows = tool === 'PowerShell' || /^[a-z]:[\\/]/i.test(projectPath ?? '')
  if (input.dangerouslyDisableSandbox === true || (kind === 'run' && windows)) return t(`permission.title.noSandbox.${kind}`, vars)
  if (projectPath && (tool === 'Edit' || tool === 'Write') && typeof input.file_path === 'string') {
    const place = placeInProject(input.file_path, projectPath)
    if (place === 'settings') return t('permission.title.settings', vars)
    if (place === 'inside') return t(`permission.title.inside.${where}`, vars)
  }
  return t(`permission.title.outside.${kind}.${where}`, vars)
}
