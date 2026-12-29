import { useEffect, useState } from 'react'
import { Check, ChevronDown, CircleAlert, Copy, Eye, EyeOff, FileCode, Terminal } from 'lucide-react'
import claude from '../assets/agents/claude.svg'
import claudeDesktop from '../assets/agents/claude-desktop.svg'
import codex from '../assets/agents/codex.svg'
import gemini from '../assets/agents/gemini.svg'
import cursor from '../assets/agents/cursor.svg'
import openclaw from '../assets/agents/openclaw.svg'
import hermes from '../assets/agents/hermes.svg'
import opencode from '../assets/agents/opencode.svg'
import copilot from '../assets/agents/copilot.svg'
import grok from '../assets/agents/grok.svg'
import qwen from '../assets/agents/qwen.svg'
import windsurf from '../assets/agents/windsurf.svg'
import cline from '../assets/agents/cline.svg'
import kiro from '../assets/agents/kiro.svg'
import { api, errorCode, errorText, type AgentId, type AgentInfo, type ConnectPlan } from '../bridge'
import { lineDiff } from '../lib/diff'
import { shortPath } from '../lib/paths'
import { useI18n, type T } from '../i18n'
import { Dialog, Menu, Skeleton } from './ui'

/** Each agent's own logo (see assets/agents/README.md). */
const LOGOS: Record<AgentId, string> = { claude, 'claude-desktop': claudeDesktop, codex, gemini, cursor, openclaw, hermes, opencode, copilot, grok, qwen, windsurf, cline, kiro }

export function AgentGlyph({ agent, large }: { agent: Pick<AgentInfo, 'id' | 'installed'>; large?: boolean }) {
  return (
    <span className={large ? `agent-glyph agent-glyph--lg${agent.installed ? ' is-on' : ''}` : 'agent-glyph'} aria-hidden="true">
      <img src={LOGOS[agent.id]} alt="" draggable={false} />
    </span>
  )
}

/** Beside an agent's reply: its logo, or an initial when the name is not one the app knows. */
export function AgentAvatar({ name, agents }: { name: string; agents: Pick<AgentInfo, 'id' | 'name'>[] | null }) {
  const known = agents?.find((a) => a.name === name)
  return (
    <span className={known || !agents ? 'bw-avatar bw-avatar--sm agent-avatar' : 'bw-avatar bw-avatar--sm agent-avatar--initial'} aria-hidden="true">
      {known && <img src={LOGOS[known.id]} alt="" draggable={false} />}
      {/* i18n-ignore: an initial, not text */}
      {agents && !known && (name.charAt(0).toUpperCase() || 'A')}
    </span>
  )
}

/** A form field that picks one agent, with logos (a native select can only show text). */
export function AgentSelect({ label, value, agents, onChange }: { label: string; value: AgentId; agents: Pick<AgentInfo, 'id' | 'name'>[]; onChange: (id: AgentId) => void }) {
  const list = agents.some((a) => a.id === value) ? agents : [...agents, { id: value, name: value }]
  const current = list.find((a) => a.id === value)!
  return (
    <Menu
      label={label}
      trigger={({ open, toggle, ref }) => (
        <button ref={ref} type="button" className="bw-input agent-select" aria-haspopup="menu" aria-expanded={open} aria-label={`${label}: ${current.name}`} onClick={toggle}>
          <AgentGlyph agent={{ id: current.id, installed: true }} />
          <span className="agent-select__name">{current.name}</span>
          <ChevronDown />
        </button>
      )}
    >
      {(close) =>
        list.map((a) => (
          <button
            key={a.id}
            type="button"
            role="menuitemradio"
            aria-checked={a.id === value}
            className="pop__item"
            onClick={() => {
              onChange(a.id)
              close()
            }}
          >
            <AgentGlyph agent={{ id: a.id, installed: true }} />
            {a.name}
          </button>
        ))
      }
    </Menu>
  )
}

function meta(a: AgentInfo, t: T): string {
  if (!a.installed) return a.evidence.length ? t('agents.meta.settingsOnly', { path: shortPath(a.evidence[0]) }) : t('agents.meta.notFound')
  const where = a.evidence[0] ? shortPath(a.evidence[0]) : ''
  if (!a.version) return where
  return where ? t('agents.meta.versionWhere', { version: a.version, where }) : t('agents.meta.version', { version: a.version })
}

export function AgentRow({ agent, onConnect, recommended }: { agent: AgentInfo; onConnect: (a: AgentInfo) => void; recommended?: boolean }) {
  const { t } = useI18n()
  let action: React.ReactNode
  if (agent.connected) action = <span className="bw-pill bw-pill--done">{t('agents.connected')}</span>
  else if (!agent.installed)
    action = (
      <button className="bw-btn bw-btn--ghost bw-btn--sm" onClick={() => void api.openExternal(agent.docsUrl)}>
        {t('agents.installGuide')}
      </button>
    )
  else if (!agent.connectable) action = <span className="bw-pill bw-pill--idle">{t('agents.comingSoon')}</span>
  else
    action = (
      <button className={`bw-btn ${recommended ? 'bw-btn--primary' : 'bw-btn--secondary'} bw-btn--sm`} onClick={() => onConnect(agent)}>
        {t('agents.connect', { name: agent.name })}
      </button>
    )
  return (
    <div className="list__row">
      <AgentGlyph agent={agent} large />
      <div className="grow">
        <div className="list__name row" style={{ gap: 8 }}>
          {agent.name}
          {agent.installed && agent.chat === 'external' && agent.connectable && <span className="agent-soon">{t('agents.chatOwnApp')}</span>}
        </div>
        <div className="list__meta" title={agent.note ?? undefined}>
          {agent.note && agent.installed ? agent.note : meta(agent, t)}
        </div>
      </div>
      {action}
    </div>
  )
}

export function AgentListSkeleton({ rows = 3 }: { rows?: number }) {
  const { t } = useI18n()
  return (
    <div className="list" aria-busy="true" aria-label={t('agents.looking')}>
      {Array.from({ length: rows }, (_, i) => (
        <div className="list__row" key={i}>
          <span className="skeleton" style={{ width: 40, height: 40, borderRadius: 10 }} />
          <div className="grow stack" style={{ gap: 8 }}>
            <Skeleton w={120} h={13} />
            <Skeleton w={220} h={11} />
          </div>
          <Skeleton w={96} h={28} />
        </div>
      ))}
    </div>
  )
}

function DiffBlock({ before, after }: { before: string; after: string }) {
  const { t } = useI18n()
  const lines = lineDiff(before, after)
  return (
    <pre className="code" tabIndex={0} aria-label={t('agents.connectDialog.diff')}>
      {lines.map((l, i) => (
        <span key={i} className={l.t === '+' ? 'code__line code__line--add' : l.t === '-' ? 'code__line code__line--del' : 'code__line'}>
          {l.line}
          {'\n'}
        </span>
      ))}
    </pre>
  )
}

/** Shows exactly what Burrowser will write or run (tokens masked by the shell), then applies
 *  that same plan by id. */
export function ConnectDialog({ agent, onClose, onDone }: { agent: AgentInfo; onClose: () => void; onDone: (a: AgentInfo) => void }) {
  const { t } = useI18n()
  const [masked, setMasked] = useState<ConnectPlan | null>(null)
  const [revealed, setRevealed] = useState<ConnectPlan | null>(null)
  const [reveal, setReveal] = useState(false)
  const [err, setErr] = useState<string | null>(null)
  /** The error says the preview is stale, so "Review again" helps. */
  const [stale, setStale] = useState(false)
  const [busy, setBusy] = useState(false)
  const fail = (e: unknown) => {
    setErr(errorText(e))
    setStale(errorCode(e) === 'preview_stale')
  }

  const load = () => {
    setErr(null)
    setMasked(null)
    setRevealed(null)
    setReveal(false)
    api.planConnect(agent.id).then(setMasked, fail)
  }
  useEffect(load, [agent.id])

  const toggleReveal = async () => {
    if (reveal) return setReveal(false)
    if (!masked) return
    try {
      if (!revealed) setRevealed(await api.revealPlan(masked.id))
      setReveal(true)
    } catch (e) {
      fail(e)
    }
  }

  const go = async () => {
    if (!masked) return
    setBusy(true)
    setErr(null)
    try {
      onDone(await api.connect(agent.id, masked.id))
    } catch (e) {
      fail(e)
    } finally {
      setBusy(false)
    }
  }

  const plan = reveal && revealed ? revealed : masked
  const hasCommand = plan?.steps.some((s) => s.kind === 'command')
  return (
    <Dialog label={t('agents.connect', { name: agent.name })} onClose={onClose}>
      <h2 className="dialog__title">{t('agents.connectDialog.title', { name: agent.name })}</h2>
      <p className="dialog__text">
        {plan?.steps.some((s) => s.kind === 'file') ? t('agents.connectDialog.textFile', { name: agent.name }) : t('agents.connectDialog.text', { name: agent.name })}
      </p>
      {!plan && !err && (
        <div className="plan-step">
          <Skeleton w="40%" h={13} />
          <div style={{ height: 8 }} />
          <Skeleton w="100%" h={96} />
        </div>
      )}
      {plan?.steps.map((s, i) => (
        <div className="plan-step" key={i}>
          <div className="plan-step__label">
            {s.kind === 'file' ? <FileCode /> : <Terminal />}
            {s.kind === 'file' ? (s.before ? t('agents.connectDialog.edit', { path: shortPath(s.path) }) : t('agents.connectDialog.create', { path: shortPath(s.path) })) : t('agents.connectDialog.run')}
            {i === 0 && (
              <button className="bw-btn bw-btn--ghost bw-btn--sm secret-toggle" onClick={toggleReveal} aria-pressed={reveal}>
                {reveal ? <EyeOff /> : <Eye />}
                {reveal ? t('agents.token.hide') : t('agents.token.show')}
              </button>
            )}
          </div>
          {s.kind === 'file' ? (
            <DiffBlock before={s.before} after={s.after} />
          ) : (
            <pre className="code code--wrap" tabIndex={0}>
              <span className="code__line">{s.display}</span>
            </pre>
          )}
        </div>
      ))}
      {hasCommand && (
        <p className="bw-hint" style={{ marginTop: 10 }}>
          {t('agents.connectDialog.commandHint', { name: agent.name })}
        </p>
      )}
      {err && (
        <p className="bw-field__error" role="alert" style={{ marginTop: 16 }}>
          <CircleAlert size={14} />
          {err}
          {stale && (
            <button className="link-btn" style={{ marginLeft: 8 }} onClick={load}>
              {t('agents.connectDialog.reviewAgain')}
            </button>
          )}
        </p>
      )}
      <div className="dialog__actions">
        <button className="bw-btn bw-btn--ghost" onClick={onClose}>
          {t('common.cancel')}
        </button>
        <button className="bw-btn bw-btn--primary" onClick={go} disabled={!masked || busy} aria-busy={busy || undefined} data-autofocus>
          {t('agents.connect', { name: agent.name })}
        </button>
      </div>
    </Dialog>
  )
}

/** The MCP config for any other agent. The shell sends it masked; Show token and Copy go
 *  through separate shell commands, so the full token only reaches the webview on request. */
export function McpConfigBlock() {
  const { t } = useI18n()
  const [masked, setMasked] = useState<string | null>(null)
  const [full, setFull] = useState<string | null>(null)
  const [reveal, setReveal] = useState(false)
  const [copy, setCopy] = useState<'idle' | 'done' | 'failed'>('idle')
  useEffect(() => {
    api.mcpConfig().then(setMasked, () => {})
  }, [])
  const shown = reveal && full ? full : masked
  const pretty = shown ? pretty_(shown) : ''
  const doCopy = async () => {
    try {
      await api.mcpConfigCopy()
      setCopy('done')
    } catch {
      setCopy('failed')
    }
    setTimeout(() => setCopy('idle'), 2000)
  }
  const toggle = async () => {
    if (reveal) return setReveal(false)
    if (!full) setFull(await api.mcpConfigReveal())
    setReveal(true)
  }
  return (
    <div className="stack" style={{ gap: 10 }}>
      <pre className="code" tabIndex={0} aria-label={t('agents.mcpConfig')}>
        {pretty.split('\n').map((l, i) => (
          <span className="code__line" key={i}>
            {l}
            {'\n'}
          </span>
        ))}
      </pre>
      <div className="row">
        <button className="bw-btn bw-btn--secondary bw-btn--sm" onClick={doCopy} disabled={!masked}>
          {copy === 'done' ? <Check /> : <Copy />}
          {copy === 'done' ? t('agents.copied') : t('agents.copyConfig')}
        </button>
        <button className="bw-btn bw-btn--ghost bw-btn--sm" onClick={toggle} aria-pressed={reveal}>
          {reveal ? <EyeOff /> : <Eye />}
          {reveal ? t('agents.token.hide') : t('agents.token.show')}
        </button>
        <span role="status" className="bw-field__error" style={{ visibility: copy === 'failed' ? 'visible' : 'hidden' }}>
          <CircleAlert size={14} />
          {t('agents.copyFailed')}
        </span>
      </div>
    </div>
  )
}

function pretty_(cfg: string): string {
  try {
    return JSON.stringify(JSON.parse(cfg), null, 2)
  } catch {
    return cfg
  }
}
