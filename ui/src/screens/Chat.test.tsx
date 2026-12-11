import { renderToStaticMarkup } from 'react-dom/server'
import { describe, expect, it, vi } from 'vitest'
import { I18nProvider } from '../i18n'
import { newConversation } from '../lib/conversations'
import { Chat } from './Chat'

// static render only: the bridge and the stores are stubbed, nothing runs
vi.mock('../bridge', () => ({ api: {}, errorText: String, isMock: false }))
vi.mock('../store', () => ({ useApp: () => ({ snap: null, identities: [], agents: [], browsers: [], toast: () => {} }) }))
vi.mock('../projectsStore', () => ({ useProjects: () => ({ projects: [], error: null, reload: () => {} }) }))
vi.mock('../conversationsStore', () => {
  const active = newConversation({ kind: 'all' }, 'claude', 'p-1')
  return { useConversations: () => ({ active, list: [active], patch: () => {}, dispatch: () => {}, startNew: () => {} }) }
})

const render = (initial?: { setting: string; lang: 'fr'; catalog: Record<string, string> }) =>
  renderToStaticMarkup(
    <I18nProvider initial={initial}>
      <Chat onGoAgents={() => {}} />
    </I18nProvider>,
  )

describe('Chat empty state', () => {
  it('is in English without a provider state', () => {
    expect(renderToStaticMarkup(<Chat onGoAgents={() => {}} />)).toContain('Make a profile to start')
  })

  it('shows the translation of the language catalog', () => {
    const html = render({ setting: 'fr', lang: 'fr', catalog: { 'chat.empty.makeProfile': 'Cree un profil pour commencer' } })
    expect(html).toContain('Cree un profil pour commencer')
    expect(html).not.toContain('Make a profile to start')
    // keys the catalog does not have stay English
    expect(html).toContain('Make a profile first')
  })
})
