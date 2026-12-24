import { Camera, ClipboardList, Cpu, Crosshair, Focus, Layers, ScrollText, ShieldCheck, Target } from 'lucide-react';
import { Navigate, NavLink, Route, Routes, useLocation } from 'react-router-dom';
import Crashed from './components/Crashed';
import ErrorBoundary from './components/ErrorBoundary';
import SafetyBanner from './components/SafetyBanner';
import StopButton from './components/StopButton';
import { useMayOperate, useRig } from './hooks/useRig';
import DevicesPage from './pages/DevicesPage';
import FocusPage from './pages/FocusPage';
import GuidingPage from './pages/GuidingPage';
import ImagePage from './pages/ImagePage';
import JournalPage from './pages/JournalPage';
import MountPage from './pages/MountPage';
import PairPage from './pages/PairPage';
import PlanPage from './pages/PlanPage';
import RunsPage from './pages/RunsPage';
import SafetyPage from './pages/SafetyPage';
import SetupPage from './pages/SetupPage';
import SignInPage from './pages/SignInPage';

const PAGES = [
  { to: '/devices', label: 'Devices', icon: Cpu },
  { to: '/image', label: 'Image', icon: Camera },
  { to: '/mount', label: 'Mount', icon: Crosshair },
  { to: '/focus', label: 'Focus', icon: Focus },
  { to: '/guiding', label: 'Guiding', icon: Target },
  { to: '/plan', label: 'Plan', icon: ClipboardList },
  { to: '/runs', label: 'Runs', icon: Layers },
  { to: '/safety', label: 'Safety', icon: ShieldCheck },
  { to: '/journal', label: 'Journal', icon: ScrollText },
];

const LINK = { connecting: 'Connecting', live: 'Live', reconnecting: 'Reconnecting' };

function Console() {
  const { link, loaded, session } = useRig();
  const mayOperate = useMayOperate();
  const page = useLocation().pathname.split('/')[1];
  if (page === 'pair' || session?.role === null) {
    return (
      <div className="app">
        <header className="app-header">
          <h1>PSF Capture</h1>
        </header>
        <main className="app-main">
          <Routes>
            <Route path="/pair/:code" element={<PairPage />} />
            <Route path="*" element={<SignInPage />} />
          </Routes>
        </main>
      </div>
    );
  }
  return (
    <div className="app">
      <header className="app-header">
        <h1>PSF Capture</h1>
        <span className={`badge link-${link}`} role="status">
          {LINK[link]}
        </span>
        {mayOperate && <StopButton />}
      </header>
      <div className="app-notices">
        {link === 'reconnecting' && loaded && (
          <p className="notice notice-warning" role="alert">
            The daemon is not answering. What you see may be old.
          </p>
        )}
        {page !== 'safety' && <SafetyBanner />}
      </div>
      <nav className="app-nav" aria-label="Pages">
        {PAGES.map(({ to, label, icon: Icon }) => (
          <NavLink key={to} to={to}>
            <Icon size={20} aria-hidden="true" />
            {label}
          </NavLink>
        ))}
      </nav>
      {/* A page of its own each time, so one opens at its top wherever the
          last was scrolled to. */}
      <main key={page} className="app-main">
        <ErrorBoundary
          fallback={(error, retry) => (
            <Crashed what="This page" error={error} action="Try again" onAction={retry} />
          )}
        >
          <Routes>
            <Route path="/devices" element={<DevicesPage />} />
            <Route path="/image/:camera?" element={<ImagePage />} />
            <Route path="/mount" element={<MountPage />} />
            <Route path="/focus" element={<FocusPage />} />
            <Route path="/guiding" element={<GuidingPage />} />
            <Route path="/plan" element={<PlanPage />} />
            <Route path="/runs/:camera?" element={<RunsPage />} />
            <Route path="/safety" element={<SafetyPage />} />
            <Route path="/journal" element={<JournalPage />} />
            <Route path="/setup" element={<SetupPage />} />
            <Route path="*" element={<Navigate to="/devices" replace />} />
          </Routes>
        </ErrorBoundary>
      </main>
    </div>
  );
}

/** The console, or Stop alone if what surrounds the pages crashes too. That
 *  Stop needs nothing from the rest, and the daemon checks who sends it. */
export default function App() {
  return (
    <ErrorBoundary
      fallback={(error) => (
        <div className="app">
          <header className="app-header">
            <h1>PSF Capture</h1>
            <StopButton />
          </header>
          <main className="app-main">
            <Crashed what="The console" error={error} action="Reload" onAction={() => window.location.reload()} />
          </main>
        </div>
      )}
    >
      <Console />
    </ErrorBoundary>
  );
}
