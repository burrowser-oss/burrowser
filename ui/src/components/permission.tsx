import { Ban, Check, CircleSlash } from 'lucide-react'
import { EyesGlyph } from './brand'
import { describePermission, permissionTitle } from '../lib/tools'
import { useI18n } from '../i18n'

export type PermissionState = 'asking' | 'allowed' | 'declined' | 'cancelled'

const ANSWER: Record<Exclude<PermissionState, 'asking'>, { key: string; icon: React.ReactNode }> = {
  allowed: { key: 'permission.allowed', icon: <Check /> },
  declined: { key: 'permission.declined', icon: <Ban /> },
  cancelled: { key: 'permission.cancelled', icon: <CircleSlash /> },
}

/**
 * The agent asks to do something outside its project folder. Shown in a conversation (Allow once)
 * and on a task run that stopped on it (Allow and continue). Without onAllow and onDecline it shows
 * no buttons (the request was already answered).
 */
export function PermissionCard({
  agent,
  project,
  projectPath,
  tool,
  input,
  state,
  allowLabel,
  busy,
  onAllow,
  onDecline,
}: {
  agent: string
  /** The project's name; null when it is not known (removed). */
  project: string | null
  /** The project's folder, to tell its files and agent settings from files outside it. */
  projectPath?: string | null
  tool: string
  input: Record<string, unknown>
  state: PermissionState
  allowLabel?: string
  busy?: 'allow' | 'decline' | null
  onAllow?: () => void
  onDecline?: () => void
}) {
  const { t } = useI18n()
  const d = describePermission(tool, input, t)
  const title = permissionTitle(agent, project, tool, input, projectPath, t)
  const asking = state === 'asking'
  return (
    <section className={`perm${asking ? ' perm--asking' : ''}`} aria-label={title}>
      <div className="perm__head">
        <span className="perm__icon" aria-hidden="true">
          <EyesGlyph />
        </span>
        <span className="perm__title">{title}</span>
      </div>
      <pre className="perm__detail">{d.detail}</pre>
      {asking && onAllow && onDecline && (
        <div className="perm__actions">
          <button className="bw-btn bw-btn--primary bw-btn--sm" onClick={onAllow} disabled={!!busy} aria-busy={busy === 'allow' || undefined}>
            {allowLabel ?? t('permission.allowOnce')}
          </button>
          <button className="bw-btn bw-btn--secondary bw-btn--sm" onClick={onDecline} disabled={!!busy} aria-busy={busy === 'decline' || undefined}>
            {t('permission.decline')}
          </button>
        </div>
      )}
      {!asking && (
        <div className={`perm__state perm__state--${state}`} role="status">
          {ANSWER[state].icon}
          {t(ANSWER[state].key)}
        </div>
      )}
    </section>
  )
}
