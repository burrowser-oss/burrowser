import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import '../../design/fonts.css'
import '../../design/tokens.css'
import '../../design/components.css'
import './styles/app.css'
import { App } from './App'
import { AppProvider } from './store'
import { ConversationsProvider } from './conversationsStore'
import { ProjectsProvider } from './projectsStore'
import { api } from './bridge'
import { I18nProvider } from './i18n'

// Live views of a page that reloaded would keep running: this page starts with none.
void api.liveViewStopAll().catch(() => {})

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <I18nProvider>
      <AppProvider>
        <ProjectsProvider>
          <ConversationsProvider>
            <App />
          </ConversationsProvider>
        </ProjectsProvider>
      </AppProvider>
    </I18nProvider>
  </StrictMode>,
)
