import { osKey } from '../lib/os'
import { useEffect, useMemo, useState } from 'react'
import { ChevronDown, ChevronRight, CircleAlert, Download, Ellipsis, Folder, FolderX, MessageSquare, Plus, SquarePen, X } from 'lucide-react'
import { api, errorText, type CmdError, type ProjectView } from '../bridge'
import { useApp } from '../store'
import { useConversations } from '../conversationsStore'
import { useProjects } from '../projectsStore'
import { useI18n } from '../i18n'
import { conversationStatus, conversationTitle, isBlank } from '../lib/conversations'
import { groupConversations, loadCollapsed, projectFor, removeProjectText, saveCollapsed } from '../lib/projects'
import { fileName } from '../lib/thread'
import { Dialog, Menu } from './ui'
import { EyesGlyph } from './brand'

/** Needs you, small enough to leave the row's title its room; the eyes are the product's needs-you sign. */
function NeedsBadge() {
  const { t } = useI18n()
  return (
    <span className="side-needs" role="img" aria-label={t('common.status.needs')} title={t('common.status.needs')}>
      <EyesGlyph size={12} />
    </span>
  )
}

/** A file the browser downloaded for a run: its name; a click shows it in the file manager. */
export function DownloadRow({ path }: { path: string }) {
  const { toast } = useApp()
  const { t } = useI18n()
  const name = fileName(path)
  // the file name is styled, so the sentence is cut at its place
  const [before, after = ''] = t('chat.downloaded', { name: '{name}' }).split('{name}')
  const reveal = async () => {
    try {
      await api.projectsRevealPath(path)
    } catch (e) {
      toast({ tone: 'error', title: t('toast.fileNotOpened', { name }), body: errorText(e) })
    }
  }
  return (
    <button type="button" className="download-row" title={path} onClick={() => void reveal()}>
      <Download size={14} aria-hidden />
      <span>
        {before}
        <span className="download-row__name">{name}</span>
        {after}
      </span>
    </button>
  )
}

const isCode = (e: unknown, code: string) => !!e && typeof e === 'object' && 'code' in e && (e as CmdError).code === code

/**
 * The sidebar's projects, each with its open conversations (newest first). Rows fold; the folded set
 * is remembered. A project whose folder is gone offers to find it or remove it.
 */
export function SideProjects({ chatShown, onOpenChat }: { chatShown: boolean; onOpenChat: () => void }) {
  const { toast } = useApp()
  const { t } = useI18n()
  const conv = useConversations()
  const { projects, error, reload } = useProjects()
  // the mock starts every scenario fresh, like the conversations
  const persist = !api.mock
  const [collapsed, setCollapsed] = useState<string[]>(() => (persist ? loadCollapsed() : []))
  useEffect(() => {
    if (persist) saveCollapsed(collapsed)
  }, [collapsed, persist])
  const [creating, setCreating] = useState(false)
  const [renaming, setRenaming] = useState<ProjectView | null>(null)
  const [removing, setRemoving] = useState<ProjectView | null>(null)

  // conversations with something in them; a blank one is reached with New conversation
  const groups = useMemo(() => groupConversations(projects ?? [], conv.list.filter((c) => !isBlank(c))), [projects, conv.list])
  const defaultName = projects?.find((p) => p.isDefault)?.name ?? t('projects.defaultFallback')

  const startIn = (id: string) => {
    conv.startNew(id)
    onOpenChat()
  }
  const toggle = (id: string) => setCollapsed((l) => (l.includes(id) ? l.filter((x) => x !== id) : [...l, id]))
  // a click on a project starts (or reuses) a blank conversation there and unfolds it
  const pick = (id: string) => {
    setCollapsed((l) => l.filter((x) => x !== id))
    startIn(id)
  }
  // the project a blank conversation is about to run in is the one marked as current
  const shownProjectId = chatShown && isBlank(conv.active) && projects ? (projectFor(projects, conv.active.projectId)?.id ?? null) : null

  const addFolder = async () => {
    try {
      const path = await api.pickFolder()
      if (!path) return
      const p = await api.projectsAdd(path)
      startIn(p.id)
    } catch (e) {
      toast({ tone: 'error', title: isCode(e, 'already_added') ? t('toast.alreadyProject') : t('toast.folderNotAdded'), body: errorText(e) })
    }
  }
  const findFolder = async (p: ProjectView) => {
    try {
      const path = await api.pickFolder()
      if (!path) return
      await api.projectsRelocate(p.id, path)
    } catch (e) {
      toast({ tone: 'error', title: t('toast.projectNotMoved', { name: p.name }), body: errorText(e) })
    }
  }
  const reveal = async (p: ProjectView) => {
    try {
      await api.projectsReveal(p.id)
    } catch (e) {
      toast({ tone: 'error', title: t('toast.fileNotOpened', { name: p.name }), body: errorText(e) })
    }
  }

  return (
    <>
      <div className="side-label">
        <span>{t('sidebar.projects')}</span>
        <Menu
          label={t('sidebar.addProject')}
          fixed
          trigger={({ open: o, toggle: tg, ref }) => (
            <button ref={ref} className="side-label__btn" aria-label={t('sidebar.addProject')} title={t('sidebar.addProject')} aria-haspopup="menu" aria-expanded={o} onClick={tg}>
              <Plus />
            </button>
          )}
        >
          {(close) => (
            <>
              <button
                role="menuitem"
                className="pop__item"
                onClick={() => {
                  close()
                  void addFolder()
                }}
              >
                {t('sidebar.addProjectFolder')}
              </button>
              <button
                role="menuitem"
                className="pop__item"
                onClick={() => {
                  close()
                  setCreating(true)
                }}
              >
                {t('sidebar.newProjectMenu')}
              </button>
            </>
          )}
        </Menu>
      </div>
      <div className="side-ids side-projects">
        {error && !projects && (
          <div className="side-empty">
            {t('sidebar.projectsFailed')}{' '}
            <button className="link-btn" onClick={reload}>
              {t('common.tryAgain')}
            </button>
          </div>
        )}
        {groups.map(({ project: p, conversations }) => {
          const foldable = !p.missing && conversations.length > 0
          const folded = foldable && collapsed.includes(p.id)
          const current = !p.missing && shownProjectId === p.id
          const needs = conversations.some((c) => conversationStatus(c) === 'needs')
          const working = conversations.some((c) => conversationStatus(c) === 'running')
          const head = (
            <>
              {p.missing ? <FolderX className="side-proj__icon side-proj__icon--missing" /> : foldable ? <span className="side-proj__icon" aria-hidden /> : <Folder className="side-proj__icon" />}
              <span className="grow side-conv__title">{p.name}</span>
              <span className="side-id__state">
                {p.missing ? (
                  <span className="side-proj__missing">{t('projects.folderNotFound')}</span>
                ) : folded && needs ? (
                  <NeedsBadge />
                ) : folded && working ? (
                  <span className="dot dot--working" aria-label={t('common.status.working')} />
                ) : folded && conversations.length > 0 ? (
                  conversations.length
                ) : (
                  ''
                )}
              </span>
            </>
          )
          return (
            <div key={p.id} className="side-proj">
              <div className={`side-proj__row${p.missing ? ' side-proj__row--missing' : ''}`}>
                {p.missing ? (
                  <Menu
                    label={t('projects.missingLabel', { name: p.name })}
                    fixed
                    trigger={({ open: o, toggle: tg, ref }) => (
                      <button ref={ref} className="side-id side-proj__open" aria-haspopup="menu" aria-expanded={o} onClick={tg} title={t('projects.pathGone', { path: p.path })}>
                        {head}
                      </button>
                    )}
                  >
                    {(close) => (
                      <>
                        <div className="pop__note pop__note--wrap">{t('projects.missingNote', { path: p.path, name: p.name })}</div>
                        <button
                          role="menuitem"
                          className="pop__item"
                          onClick={() => {
                            close()
                            void findFolder(p)
                          }}
                        >
                          {t('projects.findIt')}
                        </button>
                        {!p.isDefault && (
                          <button
                            role="menuitem"
                            className="pop__item pop__item--danger"
                            onClick={() => {
                              close()
                              setRemoving(p)
                            }}
                          >
                            {t('common.remove')}
                          </button>
                        )}
                      </>
                    )}
                  </Menu>
                ) : (
                  <button className="side-id side-proj__open" aria-current={current ? 'page' : undefined} onClick={() => pick(p.id)} title={p.path}>
                    {head}
                  </button>
                )}
                {foldable && (
                  <button
                    className="side-proj__fold"
                    aria-expanded={!folded}
                    aria-label={t(folded ? 'projects.unfold' : 'projects.fold', { name: p.name })}
                    title={t(folded ? 'projects.unfold' : 'projects.fold', { name: p.name })}
                    onClick={() => toggle(p.id)}
                  >
                    {folded ? <ChevronRight /> : <ChevronDown />}
                  </button>
                )}
                {!p.missing && (
                  <span className="side-proj__acts">
                    <button className="side-proj__act" aria-label={t('sidebar.newConversationIn', { name: p.name })} title={t('chat.newConversation')} onClick={() => startIn(p.id)}>
                      <SquarePen />
                    </button>
                    <Menu
                      label={t('projects.options', { name: p.name })}
                      fixed
                      trigger={({ open: o, toggle: tg, ref }) => (
                        <button ref={ref} className="side-proj__act" aria-label={t('projects.options', { name: p.name })} title={t('common.more')} aria-haspopup="menu" aria-expanded={o} onClick={tg}>
                          <Ellipsis />
                        </button>
                      )}
                    >
                      {(close) => (
                        <>
                          <button
                            role="menuitem"
                            className="pop__item"
                            onClick={() => {
                              close()
                              void reveal(p)
                            }}
                          >
                            {t(osKey('projects.showInFinder'))}
                          </button>
                          <button
                            role="menuitem"
                            className="pop__item"
                            onClick={() => {
                              close()
                              setRenaming(p)
                            }}
                          >
                            {t('projects.rename')}
                          </button>
                          {!p.isDefault && (
                            <button
                              role="menuitem"
                              className="pop__item pop__item--danger"
                              onClick={() => {
                                close()
                                setRemoving(p)
                              }}
                            >
                              {t('projects.removeMenu')}
                            </button>
                          )}
                        </>
                      )}
                    </Menu>
                  </span>
                )}
              </div>
              {!folded &&
                conversations.map((c) => {
                  const title = conversationTitle(c, t)
                  const st = conversationStatus(c)
                  const current = chatShown && conv.active.id === c.id
                  return (
                    <div key={c.id} className="side-conv side-conv--nested" aria-current={current ? 'page' : undefined}>
                      <button
                        className="side-id side-conv__open"
                        aria-current={current ? 'page' : undefined}
                        onClick={() => {
                          conv.open(c.id)
                          onOpenChat()
                        }}
                        title={st === 'needs' ? t('sidebar.conversationNeeds', { title }) : title}
                      >
                        <MessageSquare className="side-conv__icon" />
                        <span className="grow side-conv__title">{title}</span>
                        <span className="side-id__state">{st === 'needs' ? <NeedsBadge /> : st === 'running' ? <span className="dot dot--working" aria-label={t('common.status.working')} /> : ''}</span>
                      </button>
                      <button className="side-conv__close" aria-label={t('sidebar.closeConversation', { title })} title={st === 'idle' ? t('common.close') : t('sidebar.stopAndClose')} onClick={() => conv.close(c.id)}>
                        <X />
                      </button>
                    </div>
                  )
                })}
            </div>
          )
        })}
      </div>
      {creating && (
        <NewProjectDialog
          onClose={() => setCreating(false)}
          onMade={(p) => {
            setCreating(false)
            startIn(p.id)
          }}
        />
      )}
      {renaming && <RenameDialog project={renaming} onClose={() => setRenaming(null)} />}
      {removing && <RemoveDialog project={removing} defaultName={defaultName} onClose={() => setRemoving(null)} />}
    </>
  )
}

function Problem({ text }: { text: string | null }) {
  if (!text) return null
  return (
    <p className="bw-field__error" role="alert" style={{ marginTop: 12 }}>
      <CircleAlert size={14} />
      {text}
    </p>
  )
}

function NewProjectDialog({ onClose, onMade }: { onClose: () => void; onMade: (p: ProjectView) => void }) {
  const { t } = useI18n()
  const [name, setName] = useState('')
  const [err, setErr] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const go = async (e: React.FormEvent) => {
    e.preventDefault()
    if (busy) return
    if (!name.trim()) return setErr(t('projects.nameNeeded'))
    setBusy(true)
    setErr(null)
    try {
      onMade(await api.projectsCreate(name.trim()))
    } catch (x) {
      setErr(errorText(x))
      setBusy(false)
    }
  }
  return (
    <Dialog label={t('projects.new.title')} onClose={onClose} size="sm">
      <form onSubmit={go}>
        <h2 className="dialog__title">{t('projects.new.title')}</h2>
        <p className="dialog__text">{t('projects.new.text')}</p>
        <label className="bw-field" style={{ marginTop: 16 }}>
          <span className="bw-label">{t('common.name')}</span>
          <input className="bw-input" value={name} onChange={(e) => setName(e.target.value)} placeholder={t('projects.new.placeholder')} data-autofocus />
        </label>
        <Problem text={err} />
        <div className="dialog__actions">
          <button type="button" className="bw-btn bw-btn--ghost" onClick={onClose}>
            {t('common.cancel')}
          </button>
          <button type="submit" className="bw-btn bw-btn--primary" aria-busy={busy || undefined}>
            {t('projects.new.submit')}
          </button>
        </div>
      </form>
    </Dialog>
  )
}

function RenameDialog({ project, onClose }: { project: ProjectView; onClose: () => void }) {
  const { t } = useI18n()
  const [name, setName] = useState(project.name)
  const [err, setErr] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const go = async (e: React.FormEvent) => {
    e.preventDefault()
    if (busy) return
    if (!name.trim()) return setErr(t('projects.nameNeeded'))
    setBusy(true)
    setErr(null)
    try {
      await api.projectsRename(project.id, name.trim())
      onClose()
    } catch (x) {
      setErr(errorText(x))
      setBusy(false)
    }
  }
  return (
    <Dialog label={t('projects.rename.title', { name: project.name })} onClose={onClose} size="sm">
      <form onSubmit={go}>
        <h2 className="dialog__title">{t('projects.rename.title', { name: project.name })}</h2>
        <p className="dialog__text">{t('projects.rename.text')}</p>
        <label className="bw-field" style={{ marginTop: 16 }}>
          <span className="bw-label">{t('common.name')}</span>
          <input className="bw-input" value={name} onChange={(e) => setName(e.target.value)} data-autofocus />
        </label>
        <Problem text={err} />
        <div className="dialog__actions">
          <button type="button" className="bw-btn bw-btn--ghost" onClick={onClose}>
            {t('common.cancel')}
          </button>
          <button type="submit" className="bw-btn bw-btn--primary" aria-busy={busy || undefined}>
            {t('common.save')}
          </button>
        </div>
      </form>
    </Dialog>
  )
}

function RemoveDialog({ project, defaultName, onClose }: { project: ProjectView; defaultName: string; onClose: () => void }) {
  const { t, tn } = useI18n()
  const [err, setErr] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  // its tasks move to the default project and keep running there
  const [taskCount, setTaskCount] = useState(0)
  useEffect(() => {
    let alive = true
    api.tasksList().then(
      (l) => alive && setTaskCount(l.filter((t) => t.projectId === project.id).length),
      () => {},
    )
    return () => {
      alive = false
    }
  }, [project.id])
  const go = async () => {
    setBusy(true)
    try {
      await api.projectsRemove(project.id)
      onClose()
    } catch (x) {
      setErr(errorText(x))
      setBusy(false)
    }
  }
  return (
    <Dialog label={t('projects.remove.label', { name: project.name })} onClose={onClose} size="sm">
      <h2 className="dialog__title">{t('projects.remove.title', { name: project.name })}</h2>
      <p className="dialog__text">{removeProjectText(project, defaultName, taskCount, t, tn)}</p>
      <Problem text={err} />
      <div className="dialog__actions">
        <button className="bw-btn bw-btn--ghost" onClick={onClose} data-autofocus>
          {t('common.cancel')}
        </button>
        <button className="bw-btn bw-btn--danger" onClick={go} aria-busy={busy || undefined}>
          {t('common.remove')}
        </button>
      </div>
    </Dialog>
  )
}

