import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { api, type AgentId } from './bridge'
import { ALL } from './lib/scope'
import type { ThreadInput } from './lib/thread'
import { useProjects } from './projectsStore'
import {
  adoptProject,
  closeConversation,
  dispatchThread,
  initialConversations,
  load,
  openBlank,
  patchConversation,
  routeChatEvent,
  save,
  type Conversation,
  type ConversationPatch,
  type ConversationsState,
} from './lib/conversations'

interface Ctx {
  list: Conversation[]
  active: Conversation
  open: (id: string) => void
  /** Shows a blank conversation with the same agent as the one shown now, in `projectId` (default: the shown one's project). */
  startNew: (projectId?: string) => void
  close: (id: string) => void
  patch: (id: string, p: ConversationPatch) => void
  dispatch: (id: string, input: ThreadInput) => void
}

const C = createContext<Ctx | null>(null)

export function useConversations(): Ctx {
  const c = useContext(C)
  if (!c) throw new Error('useConversations outside provider')
  return c
}

const DEFAULT_AGENT: AgentId = 'claude'

export function ConversationsProvider({ children }: { children: ReactNode }) {
  // the mock starts every scenario fresh, so screenshots do not depend on an earlier visit
  const persist = !api.mock
  // the project list loads after the first paint: conversations without a project get the default one then
  const defaultId = useProjects().defaultProject?.id ?? ''
  const [state, setState] = useState<ConversationsState>(() => (persist ? load(defaultId) : null) ?? initialConversations(api.mock?.scope ?? ALL, DEFAULT_AGENT, defaultId))
  useEffect(() => {
    if (defaultId) setState((s) => adoptProject(s, defaultId))
  }, [defaultId])

  // runs keep going while another screen is shown, so their events are taken here
  useEffect(() => api.on('bw://chat', ({ runId, event }) => setState((s) => routeChatEvent(s, { runId, event, at: Date.now() }))), [])

  const stateRef = useRef(state)
  stateRef.current = state

  const saveTimer = useRef<ReturnType<typeof setTimeout> | null>(null)
  useEffect(() => {
    if (!persist) return
    if (saveTimer.current) clearTimeout(saveTimer.current)
    saveTimer.current = setTimeout(() => save(state), 300)
  }, [state, persist])
  useEffect(() => {
    if (!persist) return
    const flush = () => save(stateRef.current)
    window.addEventListener('beforeunload', flush)
    return () => window.removeEventListener('beforeunload', flush)
  }, [persist])
  const open = useCallback((id: string) => setState((s) => (s.list.some((c) => c.id === id) ? { ...s, activeId: id } : s)), [])
  const startNew = useCallback(
    (projectId?: string) =>
      setState((s) => {
        const shown = s.list.find((c) => c.id === s.activeId)
        return openBlank(s, ALL, shown?.agentId ?? DEFAULT_AGENT, projectId ?? shown?.projectId ?? '')
      }),
    [],
  )
  const close = useCallback((id: string) => {
    const c = stateRef.current.list.find((x) => x.id === id)
    if (c?.thread.running) void api.chatStop(c.thread.running).catch(() => {})
    setState((s) => closeConversation(s, id, ALL, c?.agentId ?? DEFAULT_AGENT, c?.projectId ?? ''))
  }, [])
  const patch = useCallback((id: string, p: ConversationPatch) => setState((s) => patchConversation(s, id, p)), [])
  const dispatch = useCallback((id: string, input: ThreadInput) => setState((s) => dispatchThread(s, id, input)), [])

  const active = state.list.find((c) => c.id === state.activeId) ?? state.list[0]
  const value = useMemo(() => ({ list: state.list, active, open, startNew, close, patch, dispatch }), [state.list, active, open, startNew, close, patch, dispatch])
  return <C.Provider value={value}>{children}</C.Provider>
}
