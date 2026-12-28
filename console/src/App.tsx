import { Camera, ClipboardList, Cpu, Crosshair, Focus, Layers, Menu, ScrollText, Shield, Target, X } from 'lucide-react';
import { useRef, useState } from 'react';
import { Link, Navigate, NavLink, Route, Routes, useLocation } from 'react-router-dom';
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
  { to: '/image', label: 'Capture', icon: Camera },
  { to: '/runs', label: 'Runs', icon: Layers },
  { to: '/safety', label: 'Safety', icon: Shield },
];

const MORE = [
  { to: '/mount', label: 'Mount', icon: Crosshair },
  { to: '/focus', label: 'Focus', icon: Focus },
  { to: '/guiding', label: 'Guiding', icon: Target },
  { to: '/plan', label: 'Plan', icon: ClipboardList },
  { to: '/journal', label: 'Journal', icon: ScrollText },
];

function Brand() {
  return (
    <h1 className="brand">
      <img src="./icon.svg" width="30" height="30" alt="" />
      PSF Capture
    </h1>
  );
}

function Navigation({ page }: { page: string }) {
  const [expanded, setExpanded] = useState(false);
  const toggle = useRef<HTMLButtonElement>(null);
  const cameraPath = useLocation().pathname.match(/^\/(?:image|runs)\/(.+)$/)?.[1];
  const current = MORE.find(({ to }) => to === '/' + page);
  const MoreIcon = expanded ? X : Menu;
  const item = ({ to, label, icon: Icon }: (typeof PAGES)[number]) => (
    <NavLink
      key={to}
      to={cameraPath && (to === '/image' || to === '/runs') ? `${to}/${cameraPath}` : to}
      onClick={() => setExpanded(false)}
    >
      <Icon size={19} aria-hidden="true" />
      {label}
    </NavLink>
  );
  return (
    <nav
      className="app-nav"
      aria-label="Pages"
      onKeyDown={(event) => {
        if (expanded && event.key === 'Escape') {
          setExpanded(false);
          toggle.current?.focus();
        }
      }}
      onBlur={(event) => {
        if (event.relatedTarget && !event.currentTarget.contains(event.relatedTarget)) setExpanded(false);
      }}
    >
      {PAGES.map(item)}
      <button
        className={current ? 'nav-toggle selected' : 'nav-toggle'}
        type="button"
        ref={toggle}
        aria-expanded={expanded}
        aria-controls="more-pages"
        onClick={() => setExpanded(!expanded)}
      >
        <MoreIcon size={19} aria-hidden="true" />
        {expanded ? 'Close' : 'More'}
      </button>
      <div id="more-pages">{MORE.map(item)}</div>
    </nav>
  );
}

function SafetyLink() {
  const { safety, link } = useRig();
  if (!safety || link !== 'live') return null;
  const overridden = safety.sources.some((s) => s.overridden_until_ms !== null);
  const status = overridden && safety.verdict.is !== 'unsafe' ? 'override' : safety.verdict.is;
  const labels = {
    safe: 'Safe', unsafe: 'Safety hold', settling: 'Settling', unwatched: 'Unmonitored', override: 'Override',
  };
  return (
    <Link className={`safety-link safety-${status}`} to="/safety">
      <Shield size={16} aria-hidden="true" />
      {labels[status]}
    </Link>
  );
}

const LINK = { connecting: 'Connecting', live: 'Live', reconnecting: 'Reconnecting' };

function Console() {
  const { link, loaded, session } = useRig();
  const mayOperate = useMayOperate();
  const page = useLocation().pathname.split('/')[1];
  if (page === 'pair' || session?.role === null) {
    return (
      <div className="app">
        <header className="app-header">
          <Brand />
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
    <div className="app console">
      <header className="app-header">
        <Brand />
        {session?.role === 'view' && <span className="view-only">View only</span>}
        <SafetyLink />
        <span className={`badge link-${link}`} role="status">
          {LINK[link]}
        </span>
        {mayOperate && <StopButton />}
      </header>
      <div className="app-notices">
        {link === 'reconnecting' && loaded && (
          <p className="notice notice-warning" role="alert">
            Connection lost. Data may be outdated.
          </p>
        )}
        {page !== 'safety' && <SafetyBanner />}
      </div>
      <Navigation key={`nav-${page}`} page={page} />
      {/* A page of its own each time, so one opens at its top wherever the
          last was scrolled to. */}
      <main key={page} className="app-main">
        {page !== 'devices' && page !== 'setup' && (
          <h2 className="page-title">{[...PAGES, ...MORE].find(({ to }) => to === '/' + page)?.label}</h2>
        )}
        <ErrorBoundary
          fallback={(error, retry) => (
            <Crashed what="This page" error={error} action="Retry" onAction={retry} />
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
            <Brand />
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
