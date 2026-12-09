import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import './index.css'
import App from './App.tsx'
import { MonitorWall } from './components/MonitorWall.tsx'
import './workspace.css'

// The Live Monitor opens as its own window ("monitor") on the same bundle.
function windowLabel(): string | undefined {
  try {
    return (window as unknown as { __TAURI_INTERNALS__?: { metadata?: { currentWindow?: { label?: string } } } })
      .__TAURI_INTERNALS__?.metadata?.currentWindow?.label
  } catch {
    return undefined
  }
}

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    {windowLabel() === 'monitor' ? <MonitorWall /> : <App />}
  </StrictMode>,
)
