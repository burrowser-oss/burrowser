import { mockApi, type MockControl } from './mock'
import { tauriApi } from './tauri'
import type { Api, CmdError } from './types'
import { tCurrent } from '../i18n/core'

export * from './types'

const inTauri = typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window

export const api: Api & { mock?: MockControl } = inTauri ? tauriApi() : mockApi()
export const isMock = !inTauri

/** The person closed the sign-in sheet an Open was waiting for: nothing to report. */
export function isSignInCancel(e: unknown): boolean {
  return !!e && typeof e === 'object' && 'code' in e && (e as CmdError).code === 'sign_in_cancelled'
}

/** The code of a command error, or null for anything else. */
export function errorCode(e: unknown): string | null {
  return !!e && typeof e === 'object' && 'code' in e ? String((e as CmdError).code) : null
}

/** Command errors arrive as { code, message }; anything else becomes a readable message. */
export function errorText(e: unknown): string {
  if (e && typeof e === 'object' && 'message' in e) return String((e as CmdError).message)
  if (typeof e === 'string') return e
  return tCurrent('err.unexpected')
}
