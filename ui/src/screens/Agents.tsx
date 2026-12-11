import { useState } from 'react'
import { Check, CircleAlert, Copy, RefreshCw } from 'lucide-react'
import type { AgentInfo } from '../bridge'
import { AgentListSkeleton, AgentRow, ConnectDialog, McpConfigBlock } from '../components/agents'
import { useI18n } from '../i18n'
import { useApp } from '../store'

function InstallCommand({ agent }: { agent: AgentInfo }) {
  const { t } = useI18n()
  const [copy, setCopy] = useState<'idle' | 'done' | 'failed'>('idle')
  if (!agent.installCommand) return null
  const command = agent.installCommand
  const doCopy = async () => {
    try {
      await navigator.clipboard.writeText(command)
      setCopy('done')
    } catch {
      setCopy('failed')
    }
    setTimeout(() => setCopy('idle'), 2000)
  }
  return (
    <div className="stack" style={{ gap: 6 }}>
      <span className="muted" style={{ fontSize: 14 }}>
        {t('agents.install', { name: agent.name })}
      </span>
      <div className="row">
        <pre className="code grow" tabIndex={0} aria-label={t('agents.installCommand', { name: agent.name })} style={{ margin: 0 }}>
          {command}
        </pre>
        <button className="bw-btn bw-btn--secondary bw-btn--sm" onClick={doCopy} aria-label={t('agents.copyInstallCommand', { name: agent.name })}>
          {copy === 'done' ? <Check /> : <Copy />}
          {copy === 'done' ? t('agents.copied') : copy === 'failed' ? t('agents.copyFailedShort') : t('agents.copy')}
        </button>
      </div>
    </div>
  )
}

export function Agents() {
  const { agents, agentsError, detectAgents, toast } = useApp()
  const { t } = useI18n()
  const [connecting, setConnecting] = useState<AgentInfo | null>(null)
  const here = agents?.filter((a) => a.installed) ?? []
  const missing = agents?.filter((a) => !a.installed) ?? []
  return (
    <div className="scroll">
      <div className="page">
        <div className="page__head">
          <div className="grow">
            <h1 className="page__title">{t('agents.title')}</h1>
            <p className="page__lead">{t('agents.lead')}</p>
          </div>
          <button className="bw-btn bw-btn--ghost" onClick={detectAgents} disabled={!agents && !agentsError}>
            <RefreshCw />
            {t('agents.lookAgain')}
          </button>
        </div>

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
        {!agents && !agentsError && <AgentListSkeleton rows={4} />}

        {agents && (
          <>
            <h2 className="group-label">{t('agents.here')}</h2>
            {here.length ? (
              <div className="list">
                {here.map((a) => (
                  <AgentRow key={a.id} agent={a} onConnect={setConnecting} />
                ))}
              </div>
            ) : (
              <p className="muted" style={{ fontSize: 15 }}>
                {t('agents.noneFound')}
              </p>
            )}
            {missing.length > 0 && (
              <>
                <h2 className="group-label">{t('agents.missing')}</h2>
                <div className="list">
                  {missing.map((a) => (
                    <AgentRow key={a.id} agent={a} onConnect={setConnecting} />
                  ))}
                </div>
                {missing.some((a) => a.installCommand) && (
                  <div className="stack" style={{ gap: 14, marginTop: 14 }}>
                    <p className="muted" style={{ fontSize: 15, maxWidth: '60ch' }}>
                      {t('agents.installHint')}
                    </p>
                    {missing.map((a) => (
                      <InstallCommand key={a.id} agent={a} />
                    ))}
                  </div>
                )}
              </>
            )}
            <h2 className="group-label">{t('agents.other')}</h2>
            <p className="muted" style={{ fontSize: 15, marginBottom: 12, maxWidth: '60ch' }}>
              {t('agents.other.text')}
            </p>
            <McpConfigBlock />
          </>
        )}
      </div>
      {connecting && (
        <ConnectDialog
          agent={connecting}
          onClose={() => setConnecting(null)}
          onDone={(a) => {
            setConnecting(null)
            toast({ tone: 'success', title: t('agents.connectedToast.title', { name: a.name }), body: t('agents.connectedToast.body', { name: a.name }) })
            detectAgents()
          }}
        />
      )}
    </div>
  )
}
