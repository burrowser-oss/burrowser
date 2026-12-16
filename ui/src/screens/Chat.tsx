import { Fragment, useEffect, useMemo, useRef, useState } from 'react'
import {
  Camera,
  Check,
  ChevronDown,
  CircleAlert,
  DoorClosed,
  FileText,
  Folder,
  FolderOpen,
  FolderX,
  Globe,
  Inbox,
  Info,
  Keyboard,
  MousePointer2,
  Receipt,
  Search,
  ShoppingCart,
  SquarePen,
  Tag,
  UserRound,
  Users,
  Wrench,
  X,
} from 'lucide-react'
import { api, errorText, type BrowserView, type ChatScope, type ProjectView } from '../bridge'
import { AgentGlyph } from '../components/agents'
import { EyesGlyph, SleepingBurrow } from '../components/brand'
import { SaveTaskSheet, newTaskInput } from '../components/SaveTaskSheet'
import { HandoffBanner, HandoffDialog } from '../components/handoff'
import { LiveChip, LivePanel, LiveSheet, useLiveFeed, useNarrow, useWindowVisible } from '../components/live'
import { Avatar, Menu, StatusPill } from '../components/ui'
import { ALL, allGroups, inGroup, isPicked, limitNote, onlyIdentity, resolveScope, scopeLabel, scopeProblem, toggleIdentity } from '../lib/scope'
import { IDLE_AFTER_RUN_MS, followed, lastActivity, liveWanted, shownSession, type SessionPick } from '../lib/live'
import { noticeText, resumeFor, type Item, type ThreadInput, type ToolCall } from '../lib/thread'
import { canSaveAsTask, taskDraft } from '../lib/saveAsTask'
import { clock, seconds } from '../lib/time'
import { describeTool, maskedArgs, type ToolIcon } from '../lib/tools'
import { useI18n } from '../i18n'
import { formatDate, formatNumber } from '../i18n/format'
import { useApp } from '../store'
import { useConversations } from '../conversationsStore'
import { pickerProfiles } from '../lib/profileList'
import { useProjects } from '../projectsStore'
import { projectFor } from '../lib/projects'
import { isBlank } from '../lib/conversations'
import { Markdown } from '../components/markdown'
import { PermissionCard } from '../components/permission'
import { DownloadRow } from '../components/projects'

const ICONS: Record<ToolIcon, React.ReactNode> = {
  globe: <Globe />,
  pointer: <MousePointer2 />,
  type: <Keyboard />,
  camera: <Camera />,
  reader: <FileText />,
  eyes: <EyesGlyph />,
  identity: <UserRound />,
  close: <DoorClosed />,
  tool: <Wrench />,
}

// the prompt is the button's text: it is sent as the person's message in their language
const IDEAS = [
  { icon: <Inbox />, key: 'chat.idea.inbox' },
  { icon: <ShoppingCart />, key: 'chat.idea.prices' },
  { icon: <Receipt />, key: 'chat.idea.invoice' },
]

export function Chat({ onGoAgents }: { onGoAgents: () => void }) {
  const { snap, identities, agents, browsers, toast } = useApp()
  const { t, tn } = useI18n()
  const conv = useConversations()
  const c = conv.active
  const { thread, agentId, scope, live } = c
  const prompt = c.draft
  const dispatch = (input: ThreadInput) => conv.dispatch(c.id, input)
  const setAgentId = (id: typeof agentId) => conv.patch(c.id, { agentId: id })
  // Every new conversation may use all identities; a limit holds for this conversation only.
  const setScope = (next: ChatScope | ((s: ChatScope) => ChatScope)) => conv.patch(c.id, { scope: typeof next === 'function' ? next(scope) : next })
  const setPrompt = (draft: string) => conv.patch(c.id, { draft })
  const setLive = (v: boolean) => conv.patch(c.id, { live: v })
  const [details, setDetails] = useState(false)
  const [saving, setSaving] = useState(false)
  const scroller = useRef<HTMLDivElement>(null)
  const input = useRef<HTMLTextAreaElement>(null)
  const autoplayed = useRef(false)

  const label = scopeLabel(scope, identities, t, tn)
  const problem = identities ? scopeProblem(scope, identities, t) : null
  const ready = !!identities && !problem
  // the one identity in reach, when there is exactly one (named in the copy and the header)
  const identity = onlyIdentity(scope, identities)
  const agent = agents?.find((a) => a.id === agentId)
  const agentName = agent?.name ?? 'Claude Code'
  const note = limitNote(scope, agentId, agentName, t)
  const handoff = snap?.handoff ?? null
  const { projects } = useProjects()
  const project = projects ? projectFor(projects, c.projectId) : null
  // a conversation stays in its project once something was sent
  const blank = isBlank(c)

  // The browser beside the conversation: the one the agent touched last, or the person's pick.
  const [pick, setPick] = useState<SessionPick | null>(null)
  const [endedAt, setEndedAt] = useState<number | null>(null)
  const [liveBusy, setLiveBusy] = useState(false)
  const runIds = useMemo(() => thread.items.flatMap((it) => (it.kind === 'user' && it.runId ? [it.runId] : [])), [thread.items])
  const follow = useMemo(() => followed(thread.items, browsers ?? [], runIds), [thread.items, browsers, runIds])
  const shownId = shownSession(follow, pick)
  const shown = follow.sessions.find((b) => b.sessionId === shownId) ?? null
  const narrow = useNarrow()
  const windowVisible = useWindowVisible()
  const wasRunning = useRef<string | null>(null)
  useEffect(() => {
    if (wasRunning.current && !thread.running) setEndedAt(Date.now())
    if (thread.running) setEndedAt(null)
    wasRunning.current = thread.running
  }, [thread.running])
  // re-evaluate when the 30 s after a run are over
  const [, tick] = useState(0)
  useEffect(() => {
    if (endedAt === null) return
    const timer = setTimeout(() => tick((n) => n + 1), Math.max(0, endedAt + IDLE_AFTER_RUN_MS - Date.now()) + 50)
    return () => clearTimeout(timer)
  }, [endedAt])
  const wanted =
    !!shown &&
    liveWanted({
      panelVisible: true,
      windowVisible,
      running: !!thread.running,
      needs: shown.status === 'needs',
      endedAt,
      now: Date.now(),
    })
  const activityAt = shown ? lastActivity(thread.items, shown, browsers ?? [], runIds) : 0
  const feed = useLiveFeed(shown, wanted, activityAt, windowVisible)
  // narrow window: the panel waits behind a chip in the top bar
  const [sheet, setSheet] = useState(false)
  const handoffId = handoff ? `${handoff.sessionId}:${handoff.kind}` : null
  useEffect(() => setSheet(false), [handoffId, narrow])
  const liveAct = async (f: () => Promise<unknown>, title: string) => {
    setLiveBusy(true)
    try {
      await f()
    } catch (e) {
      toast({ tone: 'error', title, body: errorText(e) })
    } finally {
      setLiveBusy(false)
    }
  }
  const openWindow = (b: BrowserView) =>
    void liveAct(() => (handoff?.sessionId === b.sessionId ? api.handoffOpen() : api.browserShow(b.sessionId)), t('toast.notForward', { name: b.identityName }))

  useEffect(() => {
    const el = scroller.current
    if (el) el.scrollTo({ top: el.scrollHeight, behavior: 'smooth' })
  }, [thread.items, handoff])

  const send = async (text: string) => {
    const msg = text.trim()
    if (!msg || thread.running) return
    if (problem) {
      toast({ tone: 'error', title: t('toast.notSent'), body: problem })
      return
    }
    setPrompt('')
    try {
      // the list normally is here already; before it is, ask the shell once
      const projectId = project?.id ?? projectFor(await api.projectsList(), c.projectId)?.id ?? ''
      if (projectId !== c.projectId) conv.patch(c.id, { projectId })
      const r = await api.chatSend({ agentId, scope, projectId, prompt: msg, resume: resumeFor(thread, agentName) })
      setLive(r.live)
      const input: ThreadInput = { kind: 'user', id: `u-${r.runId}`, text: msg, at: Date.now(), runId: r.runId, agent: agentName, identity: label }
      dispatch(input)
    } catch (e) {
      setPrompt(msg)
      toast({ tone: 'error', title: t('toast.couldNotStart', { agent: agentName }), body: errorText(e) })
    }
  }

  // screenshots: the mock asks the chat to send a recorded prompt once identities are in
  useEffect(() => {
    const auto = api.mock?.autoplay
    if (auto && ready && !autoplayed.current && thread.items.length === 0 && conv.list.length === 1) {
      autoplayed.current = true
      void send(auto)
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [ready])

  const [answering, setAnswering] = useState<{ id: string; allow: boolean } | null>(null)
  const answer = async (id: string, allow: boolean) => {
    // one answer per card: a sent one waits for the shell's permission_answered
    const sent = thread.items.some((it) => it.kind === 'tools' && it.calls.some((c) => c.permissionId === id && (c.answerSent || c.status !== 'asking')))
    if (sent || answering) return
    setAnswering({ id, allow })
    try {
      const waiting = await api.approvalAnswer(id, allow)
      if (waiting) dispatch({ kind: 'answer_sent', id, allow })
      else {
        // gone already (the run ended or it was answered elsewhere): settle the card here until the shell says more
        dispatch({ kind: 'answer_lost', id, at: Date.now() })
        toast({ tone: 'error', title: t('toast.notAnswered'), body: t('toast.notWaiting') })
      }
    } catch (e) {
      toast({ tone: 'error', title: t('toast.noAnswerSent', { agent: thread.agent }), body: errorText(e) })
    } finally {
      setAnswering(null)
    }
  }
  const reveal = async () => {
    if (!project) return
    try {
      await api.projectsReveal(project.id)
    } catch (e) {
      toast({ tone: 'error', title: t('toast.fileNotOpened', { name: project.name }), body: errorText(e) })
    }
  }

  const stop = () => thread.running && void api.chatStop(thread.running)
  const newChat = () => conv.startNew()

  const onKey = (e: React.KeyboardEvent) => {
    if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
      e.preventDefault()
      void send(prompt)
    }
  }

  useEffect(() => {
    const el = input.current
    if (!el) return
    el.style.height = 'auto'
    el.style.height = `${Math.min(el.scrollHeight, 192)}px`
  }, [prompt])

  const panel = (b: BrowserView) => ({
    b,
    sessions: follow.sessions,
    onPick: (sessionId: string) => setPick({ sessionId, afterOpen: follow.lastOpen }),
    handoff,
    feed,
    busy: liveBusy,
    agent: thread.agent,
    running: !!thread.running,
    onOpen: () => openWindow(b),
    onTuck: () => void liveAct(() => api.browserTuck(b.sessionId), t('toast.notTucked', { name: b.identityName })),
  })
  // the link is a button, so the sentence is cut where it goes
  const [connectBefore, connectAfter = ''] = t('chat.empty.connect', { agent: agentName, link: '{link}' }).split('{link}')
  const chatAgents = agents?.filter((a) => a.installed) ?? []
  const items = thread.items

  const agentPicker = (
    <Menu
      label={t('chat.chooseAgent')}
      trigger={({ open, toggle, ref }) => (
        <button ref={ref} className="picker" aria-haspopup="menu" aria-expanded={open} onClick={toggle}>
          <AgentGlyph agent={{ id: agentId, installed: true }} />
          {agentName}
          <ChevronDown className="chev" />
        </button>
      )}
    >
      {(close) => (
        <>
          {chatAgents.map((a) => (
            <button
              key={a.id}
              role="menuitemradio"
              aria-checked={a.id === agentId}
              className="pop__item"
              disabled={a.chat !== 'ready'}
              onClick={() => {
                setAgentId(a.id)
                close()
              }}
            >
              <AgentGlyph agent={a} />
              <span className="grow">{a.name}</span>
              {a.chat !== 'ready' && <span className="muted" style={{ fontSize: 12 }}>{t('chat.comingSoon')}</span>}
            </button>
          ))}
          <div className="pop__sep" />
          <button
            role="menuitem"
            className="pop__item"
            onClick={() => {
              close()
              onGoAgents()
            }}
          >
            {t('chat.connectAnother')}
          </button>
        </>
      )}
    </Menu>
  )
  const scopePicker = (
    <Menu
      label={t('chat.chooseScope')}
      trigger={({ open, toggle, ref }) => (
        <button ref={ref} className="picker" aria-haspopup="menu" aria-expanded={open} onClick={toggle} disabled={!identities?.length}>
          {scope.kind !== 'all' && identity ? <Avatar name={identity.name} tone={identity.tone} size="xs" /> : scope.kind === 'group' ? <Tag /> : <Users />}
          {identities?.length ? label : t('chat.noProfile')}
          <ChevronDown className="chev" />
        </button>
      )}
    >
      {(close) => <ScopeMenu scope={scope} setScope={setScope} note={note} close={close} />}
    </Menu>
  )
  return (
    <>
      <header className="topbar drag" data-tauri-drag-region>
        {/* one sentence with both pickers in it, so each language orders them itself */}
        {t('chat.pickers', { agent: '{agent}', profiles: '{profiles}' })
          .split(/(\{agent\}|\{profiles\})/)
          .map((piece, i) =>
            piece === '{agent}' ? (
              <Fragment key={i}>{agentPicker}</Fragment>
            ) : piece === '{profiles}' ? (
              <Fragment key={i}>{scopePicker}</Fragment>
            ) : piece.trim() ? (
              <span key={i} className="muted">
                {piece.trim()}
              </span>
            ) : null,
          )}
        {project && (
          <Menu
            label={t('chat.project')}
            trigger={({ open, toggle, ref }) => (
              <button
                ref={ref}
                className={`picker picker--project${project.missing ? ' picker--missing' : ''}`}
                aria-haspopup="menu"
                aria-expanded={open}
                onClick={toggle}
                title={project.missing ? t('projects.missingLabel', { name: project.name }) : project.path}
                aria-label={project.missing ? t('chat.projectMissingLabel', { name: project.name }) : t('chat.projectLabel', { name: project.name })}
              >
                {project.missing ? <FolderX /> : <Folder />}
                <span className="picker__text">{project.name}</span>
                <ChevronDown className="chev" />
              </button>
            )}
          >
            {(close) => (
              <ProjectMenu
                current={project}
                projects={projects ?? []}
                canSwitch={blank}
                onReveal={() => {
                  close()
                  void reveal()
                }}
                onPick={(id) => {
                  conv.patch(c.id, { projectId: id })
                  close()
                }}
              />
            )}
          </Menu>
        )}
        <span className="grow" />
        {shown && narrow ? (
          <LiveChip b={shown} feed={feed} open={sheet} onToggle={() => setSheet((o) => !o)} />
        ) : (
          identity && <StatusPill status={identity.status} />
        )}
        <button className="bw-btn bw-btn--ghost bw-btn--icon" aria-label={t('chat.newConversation')} title={t('chat.newConversation')} onClick={newChat}>
          <SquarePen />
        </button>
      </header>

      <div className={`chat-body${shown && !narrow ? ' chat-body--live' : ''}`}>
      <div className="chat-col">
      {agent?.containmentNote && <p className="agent-note">{agent.containmentNote}</p>}
      {note && <p className="agent-note">{note}</p>}

      {handoff && <HandoffBanner h={handoff} queued={snap?.queued ?? 0} onDetails={() => setDetails(true)} />}

      <div className="scroll" ref={scroller}>
        {items.length === 0 ? (
          <div className="chat-empty">
            <SleepingBurrow className="chat-empty__art" />
            <h1 className="chat-empty__title">
              {!identities?.length ? t('chat.empty.makeProfile') : t('chat.empty.title', { agent: agentName })}
            </h1>
            <p className="chat-empty__text">
              {!identities?.length
                ? t('chat.empty.noProfiles')
                : problem
                  ? problem
                  : identity
                    ? t('chat.empty.one', { name: identity.name })
                    : scope.kind === 'identities'
                      ? tn('chat.empty.many.identities', resolveScope(scope, identities).length)
                      : t(`chat.empty.many.${scope.kind}`, { group: scope.kind === 'group' ? scope.name : '' })}
            </p>
            {ready && (
              <div className="ideas">
                {IDEAS.map((i) => (
                  <button key={i.key} className="idea" onClick={() => void send(t(i.key))}>
                    {i.icon}
                    {t(i.key)}
                  </button>
                ))}
              </div>
            )}
            {agent && !agent.connected && agent.installed && (
              <p className="chat-empty__text" style={{ fontSize: 13 }}>
                {connectBefore}
                <button className="link-btn" onClick={onGoAgents}>
                  {t('chat.empty.connectLink', { agent: agent.name })}
                </button>
                {connectAfter}
              </p>
            )}
          </div>
        ) : (
          <div className="thread" role="log" aria-live="polite" aria-label={t('chat.thread')}>
            {items.map((it) => (
              <ThreadItem
                key={it.id}
                it={it}
                identity={thread.identity}
                agent={thread.agent}
                project={project?.name ?? null}
                projectPath={project?.path ?? null}
                answering={answering}
                onAnswer={(id, allow) => void answer(id, allow)}
                onNeeds={() => setDetails(true)}
              />
            ))}
            {thread.running && items[items.length - 1]?.kind === 'user' && (
              <div className="bw-msg bw-msg--agent">
                <AgentAvatar name={thread.agent} />
                <div className="typing" aria-label={t('chat.starting', { agent: thread.agent })}>
                  <span />
                  <span />
                  <span />
                </div>
              </div>
            )}
            {!thread.running && thread.lastDurationMs !== undefined && <div className="run-meta">{t('chat.finishedIn', { time: seconds(thread.lastDurationMs) })}</div>}
            {canSaveAsTask(thread) && (
              <div className="run-meta">
                <button type="button" className="bw-btn bw-btn--secondary bw-btn--sm" onClick={() => setSaving(true)}>
                  {t('chat.doRegularly')}
                </button>
              </div>
            )}
          </div>
        )}
      </div>

      <div className="composer-wrap">
        <form
          className="composer"
          onSubmit={(e) => {
            e.preventDefault()
            void send(prompt)
          }}
        >
          <label className="sr-only" htmlFor="prompt">
            {t('chat.message', { agent: agentName })}
          </label>
          <textarea
            id="prompt"
            ref={input}
            rows={1}
            value={prompt}
            placeholder={!identities?.length ? t('chat.placeholder.noProfile') : t('chat.placeholder', { agent: agentName })}
            onChange={(e) => setPrompt(e.target.value)}
            onKeyDown={onKey}
            disabled={!identities?.length}
          />
          <div className="composer__bar">
            <span className="composer__hint">
              {problem && identities?.length ? (
                <>
                  <CircleAlert />
                  {problem}
                </>
              ) : snap?.engine === 'preview' && live !== true ? (
                <>
                  <Info />
                  {t('chat.previewNote')}
                </>
              ) : (
                <>{t('chat.hint')}</>
              )}
            </span>
            <span className="grow" />
            {thread.running ? (
              <button type="button" className="bw-btn bw-btn--secondary bw-btn--sm" onClick={stop}>
                {t('chat.stop')}
              </button>
            ) : (
              <button className="bw-btn bw-btn--primary bw-btn--sm" disabled={!prompt.trim() || !ready}>
                {t('chat.send')}
              </button>
            )}
          </div>
        </form>
      </div>
      </div>
      {shown && !narrow && <LivePanel {...panel(shown)} />}
      {shown && narrow && sheet && <LiveSheet {...panel(shown)} onClose={() => setSheet(false)} />}
      </div>
      {saving && (
        <SaveTaskSheet
          initial={newTaskInput(agents, { ...taskDraft(items), agentId, scope, projectId: project?.id })}
          onClose={() => setSaving(false)}
          onSaved={(task) => {
            setSaving(false)
            toast({ tone: 'success', title: t('toast.saved'), body: t('toast.savedBody', { when: task.scheduleWhen }) })
          }}
        />
      )}
      {details && handoff && <HandoffDialog h={handoff} onClose={() => setDetails(false)} />}
    </>
  )
}

/** The "which profiles" menu: all of them, a group, or picked ones, with a search for long lists. */
function ScopeMenu({ scope, setScope, note, close }: { scope: ChatScope; setScope: (s: ChatScope | ((s: ChatScope) => ChatScope)) => void; note: string | null; close: () => void }) {
  const { identities } = useApp()
  const { lang, t, tn } = useI18n()
  const [query, setQuery] = useState('')
  const all = identities ?? []
  const many = all.length > 8
  const groups = allGroups(identities).filter((g) => !query.trim() || g.toLowerCase().includes(query.trim().toLowerCase()))
  const { shown, hidden } = useMemo(() => pickerProfiles(all, query, (id) => isPicked(scope, id)), [all, query, scope])
  return (
    <>
      {many && (
        <div className="pop__search">
          <label className="search">
            <Search aria-hidden="true" />
            <span className="sr-only">{t('chat.scope.find')}</span>
            <input className="bw-input" type="search" placeholder={t('chat.scope.find')} value={query} onChange={(e) => setQuery(e.target.value)} data-autofocus />
          </label>
        </div>
      )}
      <div className="pop__scroll">
        {!query.trim() && (
          <>
            <button
              role="menuitemradio"
              aria-checked={scope.kind === 'all'}
              className="pop__item"
              onClick={() => {
                setScope(ALL)
                close()
              }}
            >
              <Users size={16} />
              <span className="grow">{t('scope.all')}</span>
              <span className="muted pop__count">{formatNumber(all.length, lang)}</span>
            </button>
            <div className="pop__note pop__note--sub">{t('chat.scope.agentPicks')}</div>
            <div className="pop__sep" role="separator" />
            <div className="pop__note">{t('chat.scope.limitTo')}</div>
            {note && <div className="pop__note pop__note--sub">{note}</div>}
          </>
        )}
        {groups.map((g) => (
          <button
            key={`g-${g}`}
            role="menuitemradio"
            aria-checked={scope.kind === 'group' && scope.name.toLowerCase() === g.toLowerCase()}
            className="pop__item"
            onClick={() => {
              setScope({ kind: 'group', name: g })
              close()
            }}
          >
            <Tag size={16} />
            <span className="grow">{t('scope.group', { name: g })}</span>
            <span className="muted pop__count">{formatNumber(inGroup(identities, g).length, lang)}</span>
          </button>
        ))}
        {shown.map((i) => (
          <button key={i.id} role="menuitemcheckbox" aria-checked={isPicked(scope, i.id)} className="pop__item pop__item--check" onClick={() => setScope((s) => toggleIdentity(s, i.id))}>
            <span className="checkmark" aria-hidden="true">
              {isPicked(scope, i.id) && <Check />}
            </span>
            <Avatar name={i.name} tone={i.tone} size="xs" />
            <span className="grow">{i.name}</span>
          </button>
        ))}
        {query.trim() && groups.length === 0 && shown.length === 0 && <div className="pop__note">{t('chat.scope.nothing', { query: query.trim() })}</div>}
        {hidden > 0 && <div className="pop__note">{tn('chat.scope.more', hidden)}</div>}
      </div>
    </>
  )
}

/** The project chip's menu: show the folder; before anything is sent, move the conversation to another project. */
function ProjectMenu({
  current,
  projects,
  canSwitch,
  onReveal,
  onPick,
}: {
  current: ProjectView
  projects: ProjectView[]
  canSwitch: boolean
  onReveal: () => void
  onPick: (id: string) => void
}) {
  const { t } = useI18n()
  return (
    <>
      {current.missing ? (
        <div className="pop__note pop__note--wrap pop__note--warn">{t('chat.project.gone', { path: current.path })}</div>
      ) : (
        <button role="menuitem" className="pop__item" onClick={onReveal}>
          <FolderOpen size={16} />
          <span className="grow">{t('projects.showInFinder')}</span>
        </button>
      )}
      <div className="pop__sep" role="separator" />
      {canSwitch ? (
        <>
          <div className="pop__note">{t('chat.project.workIn')}</div>
          <div className="pop__scroll">
            {projects.map((p) => (
              <button key={p.id} role="menuitemradio" aria-checked={p.id === current.id} className="pop__item" onClick={() => onPick(p.id)}>
                {p.missing ? <FolderX size={16} /> : <Folder size={16} />}
                <span className="grow pop__label">{p.name}</span>
                {p.missing && <span className="muted pop__count">{t('projects.folderNotFound')}</span>}
              </button>
            ))}
          </div>
        </>
      ) : (
        <div className="pop__note pop__note--wrap">{t('chat.project.stays', { name: current.name })}</div>
      )}
    </>
  )
}

function AgentAvatar({ name }: { name: string }) {
  return (
    <span className="bw-avatar bw-avatar--sm" style={{ background: 'var(--bw-surface-inverse)', color: 'var(--bw-text-inverse)' }} aria-hidden="true">
      {/* i18n-ignore: an initial, not text */}
      {name.charAt(0).toUpperCase() || 'A'}
    </span>
  )
}

/** Splits a group of calls into runs of browser actions and permission cards, in order. */
function toolRuns(calls: ToolCall[]): { key: string; perm: boolean; calls: ToolCall[] }[] {
  const out: { key: string; perm: boolean; calls: ToolCall[] }[] = []
  for (const c of calls) {
    const perm = c.kind === 'permission'
    const last = out[out.length - 1]
    if (last && last.perm === perm && !perm) last.calls.push(c)
    else out.push({ key: c.id, perm, calls: [c] })
  }
  return out
}

function ThreadItem({
  it,
  identity,
  agent,
  project,
  projectPath,
  answering,
  onAnswer,
  onNeeds,
}: {
  it: Item
  identity: string
  agent: string
  project: string | null
  projectPath: string | null
  answering: { id: string; allow: boolean } | null
  onAnswer: (id: string, allow: boolean) => void
  onNeeds: () => void
}) {
  const { lang, t } = useI18n()
  switch (it.kind) {
    case 'user':
      return <div className="bw-msg bw-msg--user msg-body">{it.text}</div>
    case 'agent':
      return (
        <div className="bw-msg bw-msg--agent">
          <AgentAvatar name={it.agent} />
          <div>
            <div className="bw-msg__who">
              {it.agent}
              <span className="bw-msg__meta">{formatDate(it.at, lang, { hour: 'numeric', minute: '2-digit' })}</span>
            </div>
            <Markdown className="bw-msg__body" text={it.text} />
          </div>
        </div>
      )
    case 'tools':
      return (
        <div className="tools-wrap">
          {toolRuns(it.calls).map((run) =>
            run.perm ? (
              run.calls.map((c) => {
                const id = c.permissionId ?? c.id
                return (
                  <PermissionCard
                    key={c.id}
                    agent={agent}
                    project={project}
                    projectPath={projectPath}
                    tool={c.name}
                    input={c.input}
                    state={c.status === 'allowed' || c.status === 'declined' || c.status === 'cancelled' ? c.status : 'asking'}
                    busy={answering?.id === id ? (answering.allow ? 'allow' : 'decline') : (c.answerSent ?? null)}
                    onAllow={() => onAnswer(id, true)}
                    onDecline={() => onAnswer(id, false)}
                  />
                )
              })
            ) : (
              <div className="bw-tools" key={run.key} aria-label={t('chat.browserActions', { identity })}>
                {run.calls.map((c) => (
                  <ToolRow key={c.id} c={c} onNeeds={onNeeds} />
                ))}
              </div>
            ),
          )}
        </div>
      )
    case 'download':
      return <DownloadRow path={it.path} />
    case 'notice':
      return (
        <div className={`notice notice--${it.tone}`} role={it.tone === 'error' ? 'alert' : undefined}>
          {it.tone === 'error' ? <CircleAlert /> : <Info />}
          <span>{noticeText(it, t)}</span>
        </div>
      )
  }
}

function useNow(active: boolean) {
  const [now, setNow] = useState(Date.now())
  useEffect(() => {
    if (!active) return
    const t = setInterval(() => setNow(Date.now()), 1000)
    return () => clearInterval(t)
  }, [active])
  return now
}

function ToolRow({ c, onNeeds }: { c: ToolCall; onNeeds: () => void }) {
  const { t } = useI18n()
  const [open, setOpen] = useState(false)
  const d = useMemo(() => describeTool(c.name, c.input, t), [c.name, c.input, t])
  const now = useNow(c.status === 'needs')
  const needs = c.status === 'needs'
  const human = /request_human$/.test(c.name)
  // waiting on the person, or handed back: a status label stands before the call's value
  const status = needs ? t('chat.tool.waiting') : human && c.status === 'done' ? t('chat.tool.handedBack') : null
  // a person's turn is worth timing only when it took a while
  const took = c.endedAt ? c.endedAt - c.startedAt : 0
  const time = needs ? clock(now - c.startedAt) : c.endedAt && (!human || took >= 2000) ? seconds(took) : ''
  const id = `tool-${c.id}`
  return (
    <div className={`bw-tool bw-tool--${c.status}`}>
      <button
        className="bw-tool__head"
        aria-expanded={needs ? undefined : open}
        aria-controls={needs ? undefined : id}
        onClick={() => (needs ? onNeeds() : setOpen((o) => !o))}
      >
        <span className="bw-tool__icon">{ICONS[d.icon]}</span>
        {status ? (
          <>
            <span className="bw-tool__verb">{status}</span>
            <span className="bw-tool__target" title={d.target || d.line}>
              {d.target || d.line}
            </span>
          </>
        ) : (
          <span className="bw-tool__line">
            {d.segments.map((s, i) => (
              <span key={i} className={s.arg ? 'bw-tool__target' : 'bw-tool__verb'}>
                {s.text}
              </span>
            ))}
          </span>
        )}
        <span className="bw-tool__time">{time}</span>
        <span className="bw-tool__state" aria-label={c.status === 'running' ? t('chat.tool.running') : c.status === 'error' ? t('chat.tool.failed') : c.status === 'done' ? t('chat.tool.done') : t('common.status.needs')}>
          {c.status === 'done' && <Check />}
          {c.status === 'error' && <X />}
        </span>
      </button>
      {c.status === 'error' && c.output && <div className="bw-tool__err">{c.output}</div>}
      {open && !needs && (
        <pre className="bw-tool__details" id={id}>
          {maskedArgs(c.name, c.input)}
        </pre>
      )}
    </div>
  )
}
