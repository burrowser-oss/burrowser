import { createContext, useCallback, useContext, useEffect, useMemo, useState, type ReactNode } from 'react'
import { api, errorText, type ProjectView } from './bridge'

interface Ctx {
  /** In the shell's order; null until the first list arrives. */
  projects: ProjectView[] | null
  error: string | null
  defaultProject: ProjectView | null
  reload: () => void
}

const C = createContext<Ctx | null>(null)

export function useProjects(): Ctx {
  const c = useContext(C)
  if (!c) throw new Error('useProjects outside provider')
  return c
}

export function ProjectsProvider({ children }: { children: ReactNode }) {
  const [projects, setProjects] = useState<ProjectView[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  const reload = useCallback(() => {
    api.projectsList().then(
      (l) => {
        setProjects(l)
        setError(null)
      },
      (e) => setError(errorText(e)),
    )
  }, [])
  useEffect(() => {
    reload()
    return api.on('bw://projects', reload)
  }, [reload])
  const defaultProject = projects?.find((p) => p.isDefault) ?? null
  const value = useMemo(() => ({ projects, error, defaultProject, reload }), [projects, error, defaultProject, reload])
  return <C.Provider value={value}>{children}</C.Provider>
}
