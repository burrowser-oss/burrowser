import { osKey } from '../lib/os'
import { useState } from 'react'
import { Check, CircleAlert, Copy, RefreshCw } from 'lucide-react'
import { api, errorText, type AgentInfo } from '../bridge'
import { AgentListSkeleton, AgentRow, ConnectDialog } from '../components/agents'
import { Lockup, SleepingBurrow } from '../components/brand'
import { EngineDownload } from '../components/engine'
import { useI18n } from '../i18n'
import { useApp } from '../store'

const STEPS = ['onboarding.step.connect', 'onboarding.step.profile', 'onboarding.step.start'] as const

export function Onboarding({ onFinish }: { onFinish: () => void }) {
  const [step, setStep] = useState(0)
  const { engineDownload } = useApp()
  const { t } = useI18n()
  const [retrying, setRetrying] = useState(false)
  const retry = () => {
    setRetrying(true)
    // the card follows bw://kernel; a failure comes back there with its reason
    api.kernelCheckUpdates().catch(() => {}).finally(() => setRetrying(false))
  }
  return (
    <div className="onboard">
      <div className="drag" data-tauri-drag-region style={{ position: 'absolute', inset: '0 0 auto 0', height: 40 }} />
      <div className="onboard__inner">
        <Lockup />
        <ol className="steps" aria-label={t('onboarding.steps')}>
          {STEPS.map((s, i) => (
            <li key={s} aria-current={i === step ? 'step' : undefined} className={i < step ? 'is-done' : undefined}>
              <span className="steps__n">{i < step ? <Check size={12} strokeWidth={3} /> : i + 1}</span>
              {t(s)}
            </li>
          ))}
        </ol>
        {engineDownload?.first && (
          <EngineDownload d={engineDownload} hint={t('onboarding.engineHint')} onRetry={retry} retrying={retrying} />
        )}
        {step === 0 && <ConnectStep next={() => setStep(1)} />}
        {step === 1 && <IdentityStep next={() => setStep(2)} back={() => setStep(0)} />}
        {step === 2 && (
          <ReadyStep
            finish={() => {
              void api.onboardingDone()
              onFinish()
            }}
          />
        )}
      </div>
    </div>
  )
}

function ConnectStep({ next }: { next: () => void }) {
  const { agents, agentsError, detectAgents, toast } = useApp()
  const { t } = useI18n()
  const [connecting, setConnecting] = useState<AgentInfo | null>(null)
  const [, force] = useState(0)
  const installed = agents?.filter((a) => a.installed) ?? []
  const none = agents !== null && installed.length === 0
  const claude = agents?.find((a) => a.id === 'claude')

  return (
    <>
      <h1 className="onboard__title">{none ? t('onboarding.connect.noneTitle') : t('onboarding.connect.title')}</h1>
      <p className="onboard__lead">
        {none ? t('onboarding.connect.noneLead') : t('onboarding.connect.lead')}
      </p>
      <div className="onboard__body">
        {agentsError && (
          <div className="err-panel" role="alert">
            <div className="err-panel__title">
              <CircleAlert />
              {t('agents.detectFailed')}
            </div>
            <p>{agentsError}</p>
            <button className="bw-btn bw-btn--secondary bw-btn--sm" onClick={detectAgents}>
              {t('agents.lookAgain')}
            </button>
          </div>
        )}
        {!agents && !agentsError && <AgentListSkeleton />}
        {agents && !none && (
          <div className="list">
            {installed.map((a) => (
              <AgentRow key={a.id} agent={a} onConnect={setConnecting} recommended={a.id === 'claude'} />
            ))}
          </div>
        )}
        {none && claude && <InstallClaude onRecheck={detectAgents} />}
      </div>
      <div className="onboard__foot">
        <button className="bw-btn bw-btn--ghost left" onClick={next}>
          {t('onboarding.skipForNow')}
        </button>
        <button className="bw-btn bw-btn--primary" onClick={next} disabled={none}>
          {t('onboarding.continue')}
        </button>
      </div>
      {connecting && (
        <ConnectDialog
          agent={connecting}
          onClose={() => setConnecting(null)}
          onDone={(a) => {
            setConnecting(null)
            toast({ tone: 'success', title: t('agents.connectedToast.title', { name: a.name }), body: t('agents.connectedToast.body', { name: a.name }) })
            detectAgents()
            force((n) => n + 1)
          }}
        />
      )}
    </>
  )
}

function InstallClaude({ onRecheck }: { onRecheck: () => void }) {
  const { t } = useI18n()
  const cmd = 'curl -fsSL https://claude.ai/install.sh | bash'
  const [copied, setCopied] = useState(false)
  return (
    <div className="bw-empty" style={{ justifyItems: 'stretch', textAlign: 'left', padding: 24 }}>
      <div className="row" style={{ gap: 16, alignItems: 'flex-start' }}>
        <SleepingBurrow className="bw-empty__art" />
        <div className="stack" style={{ gap: 6 }}>
          <div className="bw-empty__title" style={{ fontSize: 18 }}>
            {t('onboarding.claude.title')}
          </div>
          <p className="bw-empty__text" style={{ maxWidth: '48ch' }}>
            {t('onboarding.claude.text')}
          </p>
        </div>
      </div>
      <div className="cmd">
        <code>{cmd}</code>
        <button
          className="bw-btn bw-btn--secondary bw-btn--sm"
          onClick={() => {
            void navigator.clipboard.writeText(cmd).catch(() => {})
            setCopied(true)
            setTimeout(() => setCopied(false), 1500)
          }}
        >
          {copied ? <Check /> : <Copy />}
          {copied ? t('agents.copied') : t('agents.copy')}
        </button>
      </div>
      <div className="row">
        <button className="bw-btn bw-btn--primary bw-btn--sm" onClick={onRecheck}>
          <RefreshCw />
          {t('onboarding.claude.recheck')}
        </button>
        <button className="bw-btn bw-btn--ghost bw-btn--sm" onClick={() => void api.openExternal('https://code.claude.com/docs/en/setup')}>
          {t('onboarding.claude.guide')}
        </button>
      </div>
    </div>
  )
}

const SUGGESTED = ['onboarding.suggest.work', 'onboarding.suggest.shop', 'onboarding.suggest.personal']

function IdentityStep({ next, back }: { next: () => void; back: () => void }) {
  const { identities, setIdentities } = useApp()
  const { t } = useI18n()
  const [name, setName] = useState('')
  const [err, setErr] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const has = (identities?.length ?? 0) > 0
  const create = async (e: React.FormEvent) => {
    e.preventDefault()
    setBusy(true)
    setErr(null)
    try {
      setIdentities(await api.createIdentity({ name }))
      next()
    } catch (x) {
      setErr(errorText(x))
    } finally {
      setBusy(false)
    }
  }
  return (
    <form onSubmit={create}>
      <h1 className="onboard__title">{t('onboarding.profile.title')}</h1>
      <p className="onboard__lead">
        {t('onboarding.profile.lead')}
      </p>
      <div className="onboard__body stack" style={{ gap: 14, maxWidth: 420 }}>
        <label className="bw-field">
          <span className="bw-label">{t('onboarding.profile.name')}</span>
          <input
            className="bw-input"
            value={name}
            placeholder={t('onboarding.profile.placeholder')}
            autoFocus
            aria-invalid={err ? 'true' : undefined}
            aria-describedby={err ? 'id-err' : 'id-hint'}
            onChange={(e) => setName(e.target.value)}
          />
          {err ? (
            <span className="bw-field__error" id="id-err">
              <CircleAlert size={14} />
              {err}
            </span>
          ) : (
            <span className="bw-hint" id="id-hint">
              {t('onboarding.profile.hint')}
            </span>
          )}
        </label>
        <div className="chips" role="group" aria-label={t('onboarding.profile.suggestions')}>
          {SUGGESTED.map((k) => {
            const s = t(k)
            return (
              <button type="button" key={k} className="chip" aria-pressed={name === s} onClick={() => setName(s)}>
                {s}
              </button>
            )
          })}
        </div>
      </div>
      <div className="onboard__foot">
        <button type="button" className="bw-btn bw-btn--ghost left" onClick={back}>
          {t('onboarding.back')}
        </button>
        {has && (
          <button type="button" className="bw-btn bw-btn--ghost" onClick={next}>
            {t('onboarding.skip')}
          </button>
        )}
        <button className="bw-btn bw-btn--primary" disabled={!name.trim() || busy} aria-busy={busy || undefined}>
          {t('newProfile.create')}
        </button>
      </div>
    </form>
  )
}

function ReadyStep({ finish }: { finish: () => void }) {
  const { t } = useI18n()
  return (
    <>
      <h1 className="onboard__title">{t('onboarding.ready.title')}</h1>
      <p className="onboard__lead">
        {t(osKey('onboarding.ready.lead'))}
      </p>
      <div className="onboard__body">
        <div className="bw-handoff" style={{ animation: 'none', margin: 0 }} aria-label={t('onboarding.ready.example')}>
          <div className="bw-handoff__eyes" aria-hidden="true">
            <span />
            <span />
          </div>
          <div className="bw-handoff__who">{t('onboarding.ready.who')}</div>
          <div className="bw-handoff__title">{t('onboarding.ready.what')}</div>
          <p className="bw-handoff__text">{t('onboarding.ready.text')}</p>
        </div>
      </div>
      <div className="onboard__foot">
        <button className="bw-btn bw-btn--primary" onClick={finish} autoFocus>
          {t('common.startConversation')}
        </button>
      </div>
    </>
  )
}
