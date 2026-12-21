import type { HandoffKind } from '../bridge/types'

export interface SheetInputs {
  /** snap.signIn: who the prompt is for ('agent' while any agent waits). */
  prompt: 'agent' | 'person' | null | undefined
  /** snap.signInPerson: the person's own Open is among the waiters. */
  person: boolean | undefined
  /** The kind of snap.handoff ('signin' when the agent's sign-in is the current handoff). */
  handoff: HandoffKind | undefined
  /** The sheet is up now. */
  shown: boolean
}

/**
 * Whether the sign-in sheet is up (raised by the shell, not by the account area's button).
 * The person's own Open always raises it, also next to an agent's wait. An agent's wait alone
 * raises it only while no browser handoff is active, so it does not cover a captcha or payment
 * banner; it comes up once that handoff ends. A sheet that is up stays up while the prompt
 * lasts: a handoff starting never takes it away from the person typing in it.
 */
export function showSignInSheet({ prompt, person, handoff, shown }: SheetInputs): boolean {
  if (!prompt) return false
  if (shown || person || prompt === 'person') return true
  return prompt === 'agent' && handoff === 'signin'
}

/** The website's sign-in or sign-up page. `app=1` makes it open Burrowser again once the person is signed in. */
export function signInUrl(server: string, page: 'login' | 'register'): string {
  return `${server}/${page}?app=1`
}
