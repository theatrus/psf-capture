import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { HashRouter } from 'react-router-dom';
import App from './App';
import { RigStore } from './api/rig';
import { RigContext } from './hooks/useRig';
import './styles/theme.css';
import './styles/base.css';
import './styles/console.css';

const store = new RigStore();
store.start();

// The page's own path never changes, so its relative addresses hold under
// any path a proxy serves it from.
createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <RigContext value={store}>
      <HashRouter>
        <App />
      </HashRouter>
    </RigContext>
  </StrictMode>,
);
