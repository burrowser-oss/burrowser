import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import '../../design/fonts.css'
import '../../design/tokens.css'
import '../../design/components.css'
import './styles/app.css'
import { I18nProvider } from './i18n'
import { HandoffToast } from './screens/Toast'
import { applyTheme, initialTheme } from './store'

applyTheme(initialTheme())
createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <I18nProvider>
      <HandoffToast />
    </I18nProvider>
  </StrictMode>,
)
