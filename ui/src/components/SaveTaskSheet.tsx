import { useEffect, useMemo, useState } from 'react'
import { Check, CircleAlert } from 'lucide-react'
import { api, errorText, type AgentId, type AgentInfo, type ChatScope, type TaskInput, type TaskView } from '../bridge'
import { allGroups } from '../lib/scope'
import { DAY_KEY, EVERY_HOURS, MODE_KEY, everyLabel, fromSchedule, toSchedule, type ScheduleForm, type ScheduleMode } from '../lib/schedule'
import { useI18n } from '../i18n'
import { useApp } from '../store'
import { useProjects } from '../projectsStore'
import { projectFor, taskProjectId } from '../lib/projects'
import { AgentSelect } from './agents'
import { Avatar, Dialog } from './ui'

/** The agents a task can use: installed ones that run here, and the one it already has. */
export function taskAgents<A extends Pick<AgentInfo, 'id' | 'chat' | 'installed'>>(agents: A[], current: AgentId): A[] {
  return agents.filter((a) => (a.installed && a.chat === 'ready') || a.id === current)
}

/** The form of a brand new task: every day at 9:00, on, notify, all identities. */
export function newTaskInput(agents: Pick<AgentInfo, 'id' | 'chat' | 'installed'>[] | null, over: Partial<TaskInput> = {}): TaskInput {
  return {
    name: '',
    prompt: '',
    agentId: agents?.find((a) => a.installed && a.chat === 'ready')?.id ?? 'claude',
    scope: { kind: 'all' },
    schedule: { kind: 'daily', at: '09:00' },
    enabled: true,
    notifyDone: true,
    ...over,
  }
}

const MODES: ScheduleMode[] = ['manual', 'daily', 'days', 'every']

type ScopeChoice = 'all' | 'pick' | `group:${string}`

function choiceOf(s: ChatScope): ScopeChoice {
  return s.kind === 'all' ? 'all' : s.kind === 'group' ? `group:${s.name}` : 'pick'
}

/**
 * Create or edit a task. Pass `taskId` to edit that task; without it the sheet creates one.
 * `onSaved` gets the stored task.
 */
export function SaveTaskSheet({ initial, taskId, onSaved, onClose }: { initial: TaskInput; taskId?: string; onSaved: (t: TaskView) => void; onClose: () => void }) {
  const { agents, identities } = useApp()
  const { t, tn } = useI18n()
  const [name, setName] = useState(initial.name)
  const [prompt, setPrompt] = useState(initial.prompt)
  const [agentId, setAgentId] = useState<AgentId>(initial.agentId)
  const [scope, setScope] = useState<ChatScope>(initial.scope)
  const [sched, setSched] = useState<Required<ScheduleForm>>(() => fromSchedule(initial.schedule))
  const [enabled, setEnabled] = useState(initial.enabled)
  const [notifyDone, setNotifyDone] = useState(initial.notifyDone)
  const { projects } = useProjects()
  // empty: the default project (or, when editing, the task's own)
  const [projectId, setProjectId] = useState(initial.projectId ?? '')
  const shownProject = projects ? projectFor(projects, projectId) : null
  const [autostart, setAutostart] = useState<boolean | null>(null)
  const [startAtLogin, setStartAtLogin] = useState(true)
  const [err, setErr] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)

  useEffect(() => {
    api.autostartGet().then(setAutostart, () => setAutostart(null))
  }, [])

  const groups = allGroups(identities)
  const choice = choiceOf(scope)
  const scheduled = sched.mode !== 'manual'
  // asked once: only while start at login is off and the task has a schedule
  const askAutostart = scheduled && autostart === false
  const picked = scope.kind === 'identities' ? scope.ids : []
  const chatAgents = useMemo(() => taskAgents(agents ?? [], agentId), [agents, agentId])

  const setChoice = (v: string) => {
    if (v === 'all') setScope({ kind: 'all' })
    else if (v === 'pick') setScope({ kind: 'identities', ids: picked })
    else setScope({ kind: 'group', name: v.slice('group:'.length) })
  }
  const toggleId = (id: string) => setScope({ kind: 'identities', ids: picked.includes(id) ? picked.filter((x) => x !== id) : [...picked, id] })
  const toggleDay = (d: number) => setSched({ ...sched, days: sched.days.includes(d) ? sched.days.filter((x) => x !== d) : [...sched.days, d] })

  const save = async (e: React.FormEvent) => {
    e.preventDefault()
    if (busy) return
    if (!name.trim()) return setErr(t('task.form.error.name'))
    if (!prompt.trim()) return setErr(t('task.form.error.prompt'))
    if (scope.kind === 'identities' && scope.ids.length === 0) return setErr(t('task.form.error.profiles'))
    const r = toSchedule(sched, t)
    if ('error' in r) return setErr(r.error)
    const input: TaskInput = { name: name.trim(), prompt: prompt.trim(), agentId, scope, schedule: r.schedule, enabled: scheduled ? enabled : initial.enabled, notifyDone, projectId: taskProjectId(projects, projectId) || initial.projectId }
    setBusy(true)
    setErr(null)
    try {
      const saved = taskId ? await api.tasksUpdate(taskId, input) : await api.tasksCreate(input)
      if (askAutostart && startAtLogin) await api.autostartSet(true).catch(() => false)
      onSaved(saved)
    } catch (x) {
      setErr(errorText(x))
      setBusy(false)
    }
  }

  return (
    <Dialog label={taskId ? t('task.edit') : t('tasks.new')} onClose={onClose}>
      <form onSubmit={save} className="task-form">
        <h2 className="dialog__title">{taskId ? t('task.edit') : t('task.form.title')}</h2>

        <label className="bw-field">
          <span className="bw-label">{t('common.name')}</span>
          <input className="bw-input" value={name} onChange={(e) => setName(e.target.value)} placeholder={t('task.form.name.placeholder')} data-autofocus />
        </label>

        <label className="bw-field">
          <span className="bw-label">{t('task.form.prompt')}</span>
          <textarea className="bw-input" value={prompt} onChange={(e) => setPrompt(e.target.value)} rows={4} />
        </label>

        <div className="task-form__pair">
          <div className="bw-field">
            <span className="bw-label" aria-hidden="true">{t('task.about.agent')}</span>
            <AgentSelect label={t('task.about.agent')} value={agentId} agents={chatAgents} onChange={setAgentId} />
          </div>
          <label className="bw-field">
            <span className="bw-label">{t('task.form.scope')}</span>
            <select className="bw-input" value={choice} onChange={(e) => setChoice(e.target.value)}>
              <option value="all">{t('task.form.scope.all')}</option>
              {groups.map((g) => (
                <option key={g} value={`group:${g}`}>
                  {t('task.form.scope.group', { name: g })}
                </option>
              ))}
              <option value="pick">{t('task.form.scope.pick')}</option>
            </select>
          </label>
        </div>

        {choice === 'pick' && (
          <div className="task-form__ids" role="group" aria-label={t('task.form.scope')}>
            {(identities ?? []).map((i) => (
              <button type="button" key={i.id} className="task-chip" role="checkbox" aria-checked={picked.includes(i.id)} onClick={() => toggleId(i.id)}>
                <Avatar name={i.name} tone={i.tone} size="xs" />
                {i.name}
                {picked.includes(i.id) && <Check />}
              </button>
            ))}
          </div>
        )}

        {projects && projects.length > 0 && (
          <label className="bw-field">
            <span className="bw-label">{t('task.about.project')}</span>
            <select className="bw-input" value={shownProject?.id ?? ''} onChange={(e) => setProjectId(e.target.value)}>
              {projects.map((p) => (
                <option key={p.id} value={p.id}>
                  {p.missing ? t('task.form.projectMissing', { name: p.name }) : p.name}
                </option>
              ))}
            </select>
            <span className="bw-hint">{t('task.form.project.hint')}</span>
          </label>
        )}

        <div className="bw-field">
          <span className="bw-label" id="sched-label">
            {t('task.form.when')}
          </span>
          <div className="bw-tabs task-form__modes" role="group" aria-labelledby="sched-label">
            {MODES.map((m) => (
              <button type="button" key={m} aria-pressed={sched.mode === m} className="bw-tab" onClick={() => setSched({ ...sched, mode: m })}>
                {t(MODE_KEY[m])}
              </button>
            ))}
          </div>
        </div>

        {sched.mode === 'days' && (
          <div className="task-form__ids" role="group" aria-label={t('task.form.days')}>
            {DAY_KEY.map((d, i) => (
              <button type="button" key={d} className="task-chip" role="checkbox" aria-checked={sched.days.includes(i + 1)} onClick={() => toggleDay(i + 1)}>
                {t(d)}
              </button>
            ))}
          </div>
        )}
        {(sched.mode === 'daily' || sched.mode === 'days') && (
          <label className="bw-field task-form__time">
            <span className="bw-label">{t('task.form.at')}</span>
            <input className="bw-input" type="time" value={sched.at} onChange={(e) => setSched({ ...sched, at: e.target.value })} />
          </label>
        )}
        {sched.mode === 'every' && (
          <label className="bw-field task-form__time">
            <span className="bw-label">{t('task.form.howOften')}</span>
            <select className="bw-input" value={sched.hours} onChange={(e) => setSched({ ...sched, hours: Number(e.target.value) })}>
              {EVERY_HOURS.map((h) => (
                <option key={h} value={h}>
                  {everyLabel(h, tn)}
                </option>
              ))}
            </select>
          </label>
        )}

        <div className="task-form__switches">
          {scheduled && <Switch id="tf-on" label={t('task.form.enabled')} hint={t('task.form.enabled.hint')} on={enabled} set={setEnabled} />}
          <Switch id="tf-notify" label={t('task.form.notify')} on={notifyDone} set={setNotifyDone} />
          {askAutostart && <Switch id="tf-login" label={t('task.form.autostart')} hint={t('task.form.autostart.hint')} on={startAtLogin} set={setStartAtLogin} />}
        </div>

        {err && (
          <p className="bw-field__error" role="alert">
            <CircleAlert size={14} />
            {err}
          </p>
        )}
        <div className="dialog__actions">
          <button type="button" className="bw-btn bw-btn--ghost" onClick={onClose}>
            {t('common.cancel')}
          </button>
          <button type="submit" className="bw-btn bw-btn--primary" aria-busy={busy || undefined}>
            {taskId ? t('task.form.saveChanges') : t('task.form.save')}
          </button>
        </div>
      </form>
    </Dialog>
  )
}

function Switch({ id, label, hint, on, set }: { id: string; label: string; hint?: string; on: boolean; set: (v: boolean) => void }) {
  return (
    <div className="task-switch">
      <div className="grow">
        <div className="setting__label" id={id}>
          {label}
        </div>
        {hint && <div className="setting__hint">{hint}</div>}
      </div>
      <button type="button" className="bw-switch" role="switch" aria-checked={on} aria-labelledby={id} onClick={() => set(!on)} />
    </div>
  )
}
