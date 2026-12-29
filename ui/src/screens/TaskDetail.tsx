import { useEffect, useReducer, useRef, useState } from 'react'
import { ChevronLeft, CircleAlert, Pencil, Trash2 } from 'lucide-react'
import { AgentGlyph } from '../components/agents'
import { DownloadRow } from '../components/projects'
import { api, errorText, isSignInCancel, type RunOutcome, type RunRecord, type TaskInput, type TaskView } from '../bridge'
import { SaveTaskSheet } from '../components/SaveTaskSheet'
import { Avatar, Dialog, Skeleton } from '../components/ui'
import { emptyThread, noticeText, reduceThread } from '../lib/thread'
import { describeTool } from '../lib/tools'
import { Markdown } from '../components/markdown'
import { PermissionCard } from '../components/permission'
import { useProjects } from '../projectsStore'
import { projectLabel } from '../lib/projects'
import { needsLine, statusText } from '../lib/tasks'
import { OUTCOME_PILL, TASK_PILL, TRIGGER_KEY, agentName, asksTo, browserFor, paused, permissionAsked, taskIdentities } from '../lib/taskUi'
import { scopeLabel } from '../lib/scope'
import { useI18n, type Lang } from '../i18n'
import { formatDate } from '../i18n/format'
import { useApp } from '../store'

interface Actions {
  busy: string | null
  runNow: (t: TaskView) => Promise<void>
  stop: (t: TaskView) => Promise<void>
  resume: (t: TaskView, recordId: string) => Promise<void>
  decline: (t: TaskView, recordId: string) => Promise<void>
}

function inputOf(t: TaskView): TaskInput {
  return { name: t.name, prompt: t.prompt, agentId: t.agent, scope: t.scope, schedule: t.schedule, enabled: t.enabled, notifyDone: t.notifyDone, projectId: t.projectId }
}

const when = (ms: number, lang: Lang) => formatDate(ms, lang, { month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit' })

export function TaskDetail({
  task,
  error,
  actions,
  onBack,
  onSaved,
  onDeleted,
  reload,
}: {
  task: TaskView | null
  error: string | null
  actions: Actions
  onBack: () => void
  onSaved: (t: TaskView) => void
  onDeleted: (id: string) => void
  reload: () => void
}) {
  const { identities, agents, browsers, snap, toast, waitForEngine } = useApp()
  const { t, tn, lang } = useI18n()
  const [runs, setRuns] = useState<RunRecord[] | null>(null)
  const [runsError, setRunsError] = useState<string | null>(null)
  const [editing, setEditing] = useState(false)
  const [deleting, setDeleting] = useState(false)
  const [opening, setOpening] = useState(false)
  const [answering, setAnswering] = useState<'allow' | 'decline' | null>(null)
  const { projects } = useProjects()
  const id = task?.id
  // a run starting, ending or needing you changes the record list
  const stamp = task ? `${task.status}|${task.runId ?? ''}|${task.lastRun?.id ?? ''}|${task.lastRun?.endedAt ?? ''}` : ''

  useEffect(() => {
    if (!id) return
    let alive = true
    api.tasksRuns(id).then(
      (l) => {
        if (!alive) return
        setRuns(l)
        setRunsError(null)
      },
      (e) => alive && setRunsError(errorText(e)),
    )
    return () => {
      alive = false
    }
  }, [id, stamp])

  const back = (
    <button className="bw-btn bw-btn--ghost bw-btn--sm back" onClick={onBack}>
      <ChevronLeft />
      {t('task.back')}
    </button>
  )

  if (!task) {
    return (
      <div className="scroll">
        <div className="page">
          {back}
          {error ? (
            <div className="err-panel" role="alert">
              <div className="err-panel__title">
                <CircleAlert />
                {t('task.loadFailed')}
              </div>
              <p>{error}</p>
              <button className="bw-btn bw-btn--secondary bw-btn--sm" onClick={reload}>
                {t('common.tryAgain')}
              </button>
            </div>
          ) : (
            <div className="stack" style={{ gap: 12 }} aria-busy="true" aria-label={t('task.loading')}>
              <Skeleton w={220} h={24} />
              <Skeleton w={320} h={12} />
            </div>
          )}
        </div>
      </div>
    )
  }

  const ids = taskIdentities(task, identities)
  const busy = actions.busy === task.id
  const running = task.status === 'running'
  const active = running || task.status === 'waiting'
  const needsId = task.status === 'needs_you' ? task.lastRun?.id : undefined
  const project = projects ? projectLabel(projects, task.projectId) : null
  const answer = async (recordId: string, allow: boolean) => {
    setAnswering(allow ? 'allow' : 'decline')
    try {
      await (allow ? actions.resume(task, recordId) : actions.decline(task, recordId))
    } finally {
      setAnswering(null)
    }
  }

  const openWindow = async (o: Extract<RunOutcome, { status: 'needs_you' }>) => {
    setOpening(true)
    try {
      const b = browserFor(o.identity, browsers)
      if (b) {
        await (snap?.handoff?.sessionId === b.sessionId ? api.handoffOpen() : api.browserShow(b.sessionId))
      } else {
        const ident = identities?.find((i) => i.name.toLowerCase() === o.identity.toLowerCase())
        if (!ident) throw new Error(t('task.error.profileGone', { name: o.identity }))
        if (waitForEngine()) return
        await api.browserOpen(ident.id)
      }
    } catch (e) {
      if (!isSignInCancel(e)) toast({ tone: 'error', title: t('task.error.open', { name: o.identity }), body: errorText(e) })
    } finally {
      setOpening(false)
    }
  }

  return (
    <div className="scroll">
      <div className="page">
        {back}
        <header className="task-head">
          <div className="grow">
            <div className="row" style={{ gap: 12, flexWrap: 'wrap' }}>
              <h1 className="page__title">{task.name}</h1>
              <span className={TASK_PILL[task.status]}>{statusText(task.status, t)}</span>
            </div>
            <p className="idhead__meta">
              {paused(task) ? t('tasks.meta.paused', { schedule: task.scheduleText }) : task.scheduleText}
            </p>
          </div>
          <div className="task-head__actions">
            {running ? (
              <button className="bw-btn bw-btn--secondary" onClick={() => void actions.stop(task)} aria-busy={busy || undefined}>
                {t('tasks.stop')}
              </button>
            ) : (
              <button className="bw-btn bw-btn--secondary" onClick={() => void actions.runNow(task)} disabled={active} aria-busy={busy || undefined}>
                {t('tasks.runNow')}
              </button>
            )}
            <button className="bw-btn bw-btn--secondary bw-btn--icon" onClick={() => setEditing(true)} aria-label={t('task.edit')} title={t('task.edit')}>
              <Pencil />
            </button>
            <button className="bw-btn bw-btn--ghost bw-btn--icon" onClick={() => setDeleting(true)} aria-label={t('task.delete')} title={t('task.delete')}>
              <Trash2 />
            </button>
          </div>
        </header>

        <section className="list task-about" aria-label={t('task.about.label')}>
          <div className="setting setting--top">
            <div className="setting__label task-about__k">{t('task.about.prompt')}</div>
            <div className="grow task-about__prompt">{task.prompt}</div>
          </div>
          <div className="setting">
            <div className="setting__label task-about__k">{t('task.about.when')}</div>
            <div className="grow">{paused(task) ? t('task.about.paused', { schedule: task.scheduleText }) : task.scheduleText}</div>
          </div>
          <div className="setting">
            <div className="setting__label task-about__k">{t('task.about.profiles')}</div>
            <div className="grow row" style={{ flexWrap: 'wrap' }}>
              {ids.map((i) => (
                <span className="task-who" key={i.id}>
                  <Avatar name={i.name} tone={i.tone} size="xs" />
                  {i.name}
                </span>
              ))}
              {ids.length === 0 && <span className="muted">{scopeLabel(task.scope, identities, t, tn)}</span>}
              {task.scope.kind === 'all' && ids.length > 0 && <span className="muted">{t('task.about.all')}</span>}
              {task.scope.kind === 'group' && <span className="muted">{t('task.about.group', { name: task.scope.name })}</span>}
            </div>
          </div>
          <div className="setting">
            <div className="setting__label task-about__k">{t('task.about.agent')}</div>
            <div className="grow row" style={{ gap: 8 }}>
              <AgentGlyph agent={{ id: task.agent, installed: true }} />
              {agentName(task.agent, agents)}
            </div>
          </div>
          {project && (
            <div className="setting">
              <div className="setting__label task-about__k">{t('task.about.project')}</div>
              <div className="grow task-about__project">
                {project.name}
                <span className="muted">{project.detail}</span>
              </div>
            </div>
          )}
        </section>

        <h2 className="task-h2">{t('task.runs')}</h2>
        {runsError && (
          <div className="err-panel" role="alert">
            <div className="err-panel__title">
              <CircleAlert />
              {t('task.runsFailed')}
            </div>
            <p>{runsError}</p>
          </div>
        )}
        {!runs && !runsError && <Skeleton w="100%" h={56} />}
        {runs && runs.length === 0 && <p className="task-none">{t('task.noRuns')}</p>}
        {runs && runs.length > 0 && (
          <ul className="list task-runs">
            {runs.map((r) => {
              const o = r.outcome
              const pill = OUTCOME_PILL[o.status]
              const needs = o.status === 'needs_you' && r.id === needsId ? o : null
              const live = o.status === 'running' && task.runId
              return (
                <li className="task-run" key={r.id}>
                  <div className="task-run__top">
                    <span className="task-run__time">{when(r.startedAt, lang)}</span>
                    <span className="task-run__trigger">{t(TRIGGER_KEY[r.trigger])}</span>
                    <span className="grow" />
                    <span className={pill.cls}>{t(pill.key)}</span>
                  </div>
                  {o.status === 'needs_you' && o.kind !== 'permission' && <p className="task-run__text">{needsLine(o, t)}</p>}
                  {o.status === 'needs_you' && o.kind === 'permission' && !(needs && o.permission) && (
                    // answered already, or an older run: what it asked for, without buttons
                    <p className="task-run__text">{o.note?.trim() || (o.permission ? permissionAsked(agentName(r.agent ?? task.agent, agents), o.permission.tool, t) : t('task.permission.unknown'))}</p>
                  )}
                  {o.status === 'failed' && <p className="task-run__text">{o.reason}</p>}
                  {r.summary && <Markdown className="task-run__text" text={r.summary} />}
                  {r.downloads && r.downloads.length > 0 && (
                    <div className="run-downloads" aria-label={t('task.downloads')}>
                      {r.downloads.map((p) => (
                        <DownloadRow key={p} path={p} />
                      ))}
                    </div>
                  )}
                  {needs && needs.kind === 'permission' && needs.permission && (
                    <PermissionCard
                      agent={agentName(r.agent ?? task.agent, agents)}
                      project={project?.known ? project.name : null}
                      projectPath={projects?.find((p) => p.id === task.projectId)?.path ?? null}
                      tool={needs.permission.tool}
                      input={needs.permission.input}
                      state="asking"
                      allowLabel={t('task.allowContinue')}
                      busy={answering}
                      onAllow={() => void answer(r.id, true)}
                      onDecline={() => void answer(r.id, false)}
                    />
                  )}
                  {needs && needs.kind !== 'permission' && (
                    <div className="task-run__actions">
                      {needs.kind !== 'signin' && (
                        <button className="bw-btn bw-btn--glow bw-btn--sm" onClick={() => void openWindow(needs)} aria-busy={opening || undefined}>
                          {t('task.openWindow')}
                        </button>
                      )}
                      <button className="bw-btn bw-btn--secondary bw-btn--sm" onClick={() => void actions.resume(task, r.id)} aria-busy={busy || undefined}>
                        {t('task.continue')}
                      </button>
                    </div>
                  )}
                  {live && task.runId && <LiveRun key={task.runId} runId={task.runId} agent={agentName(task.agent, agents)} />}
                </li>
              )
            })}
          </ul>
        )}
      </div>

      {editing && (
        <SaveTaskSheet
          initial={inputOf(task)}
          taskId={task.id}
          onClose={() => setEditing(false)}
          onSaved={(t) => {
            onSaved(t)
            setEditing(false)
            reload()
          }}
        />
      )}
      {deleting && <DeleteTask task={task} onClose={() => setDeleting(false)} onDeleted={() => onDeleted(task.id)} />}
    </div>
  )
}

function DeleteTask({ task, onClose, onDeleted }: { task: TaskView; onClose: () => void; onDeleted: () => void }) {
  const { t } = useI18n()
  const [err, setErr] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const go = async () => {
    setBusy(true)
    try {
      await api.tasksDelete(task.id)
      onDeleted()
    } catch (x) {
      setErr(errorText(x))
      setBusy(false)
    }
  }
  return (
    <Dialog label={t('task.deleteDialog.label', { name: task.name })} onClose={onClose} size="sm">
      <h2 className="dialog__title">{t('task.deleteDialog.title', { name: task.name })}</h2>
      <p className="dialog__text">{t('task.deleteDialog.text')}</p>
      {err && (
        <p className="bw-field__error" role="alert" style={{ marginTop: 12 }}>
          <CircleAlert size={14} />
          {err}
        </p>
      )}
      <div className="dialog__actions">
        <button className="bw-btn bw-btn--ghost" onClick={onClose} data-autofocus>
          {t('common.cancel')}
        </button>
        <button className="bw-btn bw-btn--danger" onClick={go} aria-busy={busy || undefined}>
          {t('task.delete')}
        </button>
      </div>
    </Dialog>
  )
}

/** The run in progress: what the agent says and which tools it uses, newest at the bottom. */
function LiveRun({ runId, agent }: { runId: string; agent: string }) {
  const { t } = useI18n()
  const [thread, dispatch] = useReducer(reduceThread, undefined, () => reduceThread(emptyThread(), { kind: 'user', id: `u-${runId}`, text: '', at: Date.now(), runId, agent, identity: '' }))
  const end = useRef<HTMLDivElement>(null)
  useEffect(() => api.on('bw://chat', (m) => m.runId === runId && dispatch({ runId, event: m.event, at: Date.now() })), [runId])
  useEffect(() => {
    const el = end.current?.parentElement
    if (el) el.scrollTop = el.scrollHeight
  }, [thread.items])
  const lines = thread.items.filter((i) => i.kind !== 'user')
  return (
    <div className="task-live" role="log" aria-label={t('task.live.label')} tabIndex={0}>
      {lines.length === 0 && <p className="task-live__wait">{t('task.live.starting', { agent })}</p>}
      {lines.map((it) => {
        if (it.kind === 'agent') return <Markdown className="task-live__text" key={it.id} text={it.text} />
        if (it.kind === 'notice') return <p className="task-live__text" key={it.id}>{noticeText(it, t)}</p>
        if (it.kind === 'download') return <p className="task-live__text" key={it.id}>{t('chat.downloaded', { name: it.name })}</p>
        if (it.kind === 'tools')
          return it.calls.map((c) => {
            if (c.kind === 'permission')
              return (
                <p className="task-live__tool" key={c.id}>
                  <span className={`dot dot--${c.status === 'asking' ? 'needs' : 'idle'}`} aria-hidden="true" />
                  {asksTo(c.name, t)}
                </p>
              )
            return (
              <p className="task-live__tool" key={c.id}>
                <span className={`dot dot--${c.status === 'running' ? 'working' : c.status === 'needs' ? 'needs' : c.status === 'error' ? 'stopped' : 'idle'}`} aria-hidden="true" />
                {describeTool(c.name, c.input, t).line}
              </p>
            )
          })
        return null
      })}
      <div ref={end} />
    </div>
  )
}
