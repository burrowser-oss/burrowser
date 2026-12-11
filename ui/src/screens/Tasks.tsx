import { useCallback, useEffect, useRef, useState } from 'react'
import { CircleAlert, Plus } from 'lucide-react'
import { api, errorText, type TaskView } from '../bridge'
import { SleepingBurrow } from '../components/brand'
import { SaveTaskSheet, newTaskInput } from '../components/SaveTaskSheet'
import { Avatar, Skeleton } from '../components/ui'
import { needsLine, sortTasks, statusText } from '../lib/tasks'
import { TASK_PILL, glowTaskId, paused, taskIdentities } from '../lib/taskUi'
import { useI18n, type Lang, type T } from '../i18n'
import { formatList } from '../i18n/format'
import { useApp } from '../store'
import { TaskDetail } from './TaskDetail'

/** The task list, kept fresh: reloads on bw://tasks and after the person's own actions. */
export function useTasks() {
  const [tasks, setTasks] = useState<TaskView[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  const alive = useRef(true)
  const load = useCallback(() => {
    api.tasksList().then(
      (l) => {
        if (!alive.current) return
        setTasks(sortTasks(l))
        setError(null)
      },
      (e) => alive.current && setError(errorText(e)),
    )
  }, [])
  useEffect(() => {
    alive.current = true
    load()
    const off = api.on('bw://tasks', load)
    return () => {
      alive.current = false
      off()
    }
  }, [load])
  // apply a returned task without waiting for the next list
  const put = useCallback((t: TaskView) => setTasks((l) => sortTasks([...(l ?? []).filter((x) => x.id !== t.id), t])), [])
  const drop = useCallback((id: string) => setTasks((l) => (l ?? []).filter((x) => x.id !== id)), [])
  return { tasks, error, load, put, drop }
}

/** Run now and Stop, shared by the list and the detail. */
export function useTaskActions(load: () => void) {
  const { toast, waitForEngine } = useApp()
  const { t } = useI18n()
  const [busy, setBusy] = useState<string | null>(null)
  const act = async (id: string, f: () => Promise<unknown>, title: string) => {
    setBusy(id)
    try {
      await f()
    } catch (e) {
      const starting = e && typeof e === 'object' && 'code' in e && (e as { code: string }).code === 'starting'
      toast({ tone: 'error', title, body: starting ? t('task.error.starting') : errorText(e) })
    } finally {
      setBusy(null)
      load()
    }
  }
  return {
    busy,
    // a run opens browsers: like Open, it waits for the first engine download
    runNow: async (task: TaskView) => {
      if (!waitForEngine()) await act(task.id, () => api.tasksRunNow(task.id), t('task.error.run', { name: task.name }))
    },
    stop: (task: TaskView) => act(task.id, () => api.tasksStop(task.id), t('task.error.stop', { name: task.name })),
    resume: async (task: TaskView, recordId: string) => {
      if (!waitForEngine()) await act(task.id, () => api.tasksContinue(task.id, recordId), t('task.error.continue', { name: task.name }))
    },
    decline: (task: TaskView, recordId: string) => act(task.id, () => api.tasksDecline(task.id, recordId), t('task.error.decline', { name: task.name })),
  }
}

export function Tasks({ openId, onOpen, onBack, onGoChat }: { openId?: string; onOpen: (id: string) => void; onBack: () => void; onGoChat: () => void }) {
  const { identities, agents } = useApp()
  const { t, lang } = useI18n()
  const { tasks, error, load, put, drop } = useTasks()
  const actions = useTaskActions(load)
  const [creating, setCreating] = useState(false)

  if (openId) {
    const task = tasks?.find((x) => x.id === openId)
    if (tasks && !task) {
      // deleted elsewhere: back to the list
      return <GoneBack onBack={onBack} />
    }
    return <TaskDetail task={task ?? null} error={error} actions={actions} onBack={onBack} onSaved={put} onDeleted={(id) => (drop(id), onBack())} reload={load} />
  }

  const empty = tasks !== null && tasks.length === 0
  const glowId = tasks ? glowTaskId(tasks) : null
  return (
    <div className="scroll">
      <div className="page">
        <div className="page__head">
          <div className="grow">
            <h1 className="page__title">{t('tasks.title')}</h1>
            <p className="page__lead">{t('tasks.lead')}</p>
          </div>
          {!empty && tasks && (
            <button className="bw-btn bw-btn--secondary" onClick={() => setCreating(true)}>
              <Plus />
              {t('tasks.new')}
            </button>
          )}
        </div>

        {error && (
          <div className="err-panel" role="alert">
            <div className="err-panel__title">
              <CircleAlert />
              {t('tasks.loadFailed')}
            </div>
            <p>{error}</p>
            <button className="bw-btn bw-btn--secondary bw-btn--sm" onClick={load}>
              {t('common.tryAgain')}
            </button>
          </div>
        )}

        {!tasks && !error && (
          <div className="list" aria-busy="true" aria-label={t('tasks.loading')}>
            {[0, 1, 2].map((i) => (
              <div className="list__row" key={i}>
                <span className="skeleton" style={{ width: 28, height: 30, borderRadius: '999px 999px 8px 8px' }} />
                <div className="grow stack" style={{ gap: 8 }}>
                  <Skeleton w={150} h={13} />
                  <Skeleton w={200} h={11} />
                </div>
                <Skeleton w={84} h={22} />
              </div>
            ))}
          </div>
        )}

        {empty && (
          <div className="bw-empty">
            <SleepingBurrow className="bw-empty__art" />
            <div className="bw-empty__title">{t('tasks.empty.title')}</div>
            <p className="bw-empty__text">{t('tasks.empty.text')}</p>
            <button className="bw-btn bw-btn--primary" onClick={onGoChat}>
              {t('common.startConversation')}
            </button>
          </div>
        )}

        {tasks && tasks.length > 0 && (
          <div className="list">
            {tasks.map((task) => {
              const ids = taskIdentities(task, identities)
              const o = task.lastRun?.outcome
              const needs = task.status === 'needs_you' && o?.status === 'needs_you' ? o : null
              const active = task.status === 'running' || task.status === 'waiting'
              return (
                <div className="list__row task-row" key={task.id}>
                  <TaskAvatars ids={ids} />
                  <div className="grow">
                    <button className="list__name link-btn" onClick={() => onOpen(task.id)}>
                      {task.name}
                    </button>
                    <div className="list__meta">
                      {metaLine(task.scheduleText, paused(task), needs ? [] : ids.map((i) => i.name), t, lang)}
                    </div>
                    {needs && <div className="task-row__needs">{needsLine(needs, t)}</div>}
                  </div>
                  <span className={TASK_PILL[task.status]}>{statusText(task.status, t)}</span>
                  {needs ? (
                    <button className={task.id === glowId ? 'bw-btn bw-btn--glow bw-btn--sm' : 'bw-btn bw-btn--secondary bw-btn--sm'} onClick={() => onOpen(task.id)}>
                      {t('tasks.takeLook')}
                    </button>
                  ) : active && task.status === 'running' ? (
                    <button className="bw-btn bw-btn--secondary bw-btn--sm" onClick={() => void actions.stop(task)} aria-busy={actions.busy === task.id || undefined}>
                      {t('tasks.stop')}
                    </button>
                  ) : (
                    <button className="bw-btn bw-btn--secondary bw-btn--sm" onClick={() => void actions.runNow(task)} disabled={active} aria-busy={actions.busy === task.id || undefined}>
                      {t('tasks.runNow')}
                    </button>
                  )}
                </div>
              )
            })}
          </div>
        )}
      </div>
      {creating && (
        <SaveTaskSheet
          initial={newTaskInput(agents)}
          onClose={() => setCreating(false)}
          onSaved={(saved) => {
            put(saved)
            setCreating(false)
            load()
          }}
        />
      )}
    </div>
  )
}

/** The grey line under a task: its schedule (from the shell), paused, and the profiles it may use. */
function metaLine(schedule: string, isPaused: boolean, names: string[], t: T, lang: Lang): string {
  const line = isPaused ? t('tasks.meta.paused', { schedule }) : schedule
  return names.length > 0 ? t('tasks.meta.profiles', { line, profiles: formatList(names, lang) }) : line
}

function GoneBack({ onBack }: { onBack: () => void }) {
  useEffect(onBack, [onBack])
  return null
}

/** Up to three overlapping-free avatars; all identities shows a plain count. */
export function TaskAvatars({ ids }: { ids: { id: string; name: string; tone: 0 | 1 | 2 }[] }) {
  if (ids.length === 0) return <span className="task-av task-av--none" aria-hidden="true" />
  return (
    <span className="task-av" aria-hidden="true">
      <Avatar name={ids[0].name} tone={ids[0].tone} size="sm" />
      {ids.length > 1 && <span className="task-av__more">+{ids.length - 1}</span>}
    </span>
  )
}
