import type { TaskStatus, TaskView } from '../bridge/types'
import { tEn, type T } from '../i18n/core'

const WORDS: Record<TaskStatus, string> = {
  needs_you: 'task.status.needsYou',
  running: 'task.status.running',
  waiting: 'task.status.waiting',
  done: 'task.status.done',
  failed: 'task.status.failed',
  missed: 'task.status.missed',
  stopped: 'task.status.stopped',
  idle: 'task.status.idle',
}

export function statusText(s: TaskStatus, t: T = tEn): string {
  return t(WORDS[s])
}

const ACTIVE: TaskStatus[] = ['needs_you', 'running', 'waiting']

/** Tasks that need attention first (needs you, running, waiting), then by next due time; no next due last. */
export function sortTasks(list: TaskView[]): TaskView[] {
  return [...list].sort((a, b) => {
    const ra = ACTIVE.indexOf(a.status)
    const rb = ACTIVE.indexOf(b.status)
    if (ra >= 0 || rb >= 0) {
      if (ra < 0) return 1
      if (rb < 0) return -1
      if (ra !== rb) return ra - rb
    }
    if (a.nextDue !== b.nextDue) {
      if (a.nextDue === null) return 1
      if (b.nextDue === null) return -1
      return a.nextDue - b.nextDue
    }
    return a.name.localeCompare(b.name)
  })
}

/** text as a whole sentence: a full stop added unless it already ends with one. */
function sentence(text: string, t: T): string {
  return /[.!?\u3002\uff01\uff1f]$/.test(text) ? text : t('task.needs.sentence', { text })
}

/** The grey line under a Needs you task: what the person has to do, on one line (`needs_line` in task_copy.rs). */
export function needsLine(o: { kind: string; identity: string; site: string | null; note?: string | null }, t: T = tEn): string {
  const named = o.site?.trim() || null
  const identity = o.identity
  switch (o.kind) {
    case 'login':
      return named ? t('task.needs.login', { site: named, identity }) : t('task.needs.loginNoSite', { identity })
    case 'captcha':
      return named ? t('task.needs.captcha', { site: named, identity }) : t('task.needs.captchaNoSite', { identity })
    case 'payment':
      return named ? t('task.needs.payment', { site: named }) : t('task.needs.paymentNoSite')
    case 'posting':
      return named ? t('task.needs.posting', { site: named }) : t('task.needs.postingNoSite')
    case 'signin':
      return t('task.needs.signin')
    case 'permission': {
      const what = (o.note ?? '').trim() || t('task.needs.permissionDefault')
      return t('task.needs.permission', { what: sentence(what, t) })
    }
    default: {
      const note = (o.note ?? '').replace(/\s+/g, ' ').trim()
      if (note) return named ? t('task.needs.manualOnNote', { identity, site: named, note: sentence(note, t) }) : t('task.needs.manualNote', { identity, note: sentence(note, t) })
      return named ? t('task.needs.manualOn', { identity, site: named }) : t('task.needs.manual', { identity })
    }
  }
}
