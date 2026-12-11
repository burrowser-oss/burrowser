import { useEffect, useState } from 'react'
import { api, errorText, type AccountInfo } from '../bridge'
import { useApp } from '../store'
import { useI18n } from '../i18n'
import { Dialog } from './ui'

/** A sign-in link was verified by the shell; nothing is stored until the person confirms. */
export function LinkConfirm() {
  const { account, snap, toast } = useApp()
  const { t } = useI18n()
  const [pending, setPending] = useState<AccountInfo | null>(null)
  const [busy, setBusy] = useState(false)
  useEffect(() => api.on('bw://signin-confirm', setPending), [])
  useEffect(
    () =>
      api.on('bw://signin-error', (e) => {
        // a sign-in sheet that is up shows its own error; otherwise a toast says what happened
        if (account?.state === 'in' || !snap?.signIn) toast({ tone: 'error', title: t('toast.linkFailed'), body: e.message })
      }),
    [account?.state, snap?.signIn, toast, t],
  )
  if (!pending) return null
  const current = account?.state === 'in' ? account.account.user.email : null
  const answer = async (accept: boolean) => {
    setBusy(true)
    try {
      await api.confirmLink(accept)
      if (accept) toast({ tone: 'success', title: t('toast.signedInAs', { email: pending.user.email }) })
    } catch (e) {
      toast({ tone: 'error', title: t('toast.signInFailed'), body: errorText(e) })
    } finally {
      setBusy(false)
      setPending(null)
    }
  }
  return (
    <Dialog label={t('link.confirm.label')} onClose={() => void answer(false)} size="sm">
      <h2 className="dialog__title">{t('link.confirm.title', { email: pending.user.email })}</h2>
      <p className="dialog__text">
        {current && current !== pending.user.email ? t('link.confirm.textReplace', { current }) : t('link.confirm.text')}
      </p>
      <div className="dialog__actions">
        <button className="bw-btn bw-btn--ghost" onClick={() => void answer(false)} disabled={busy}>
          {t('common.cancel')}
        </button>
        <button className="bw-btn bw-btn--primary" onClick={() => void answer(true)} aria-busy={busy || undefined} data-autofocus>
          {t('link.confirm.signIn')}
        </button>
      </div>
    </Dialog>
  )
}
