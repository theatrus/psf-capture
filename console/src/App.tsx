import { lazy, Suspense, useState, type ReactNode } from 'react';
import { ClipboardList, Cpu, Crosshair, Focus, PlayCircle, ScrollText, Settings2, Shield, Target } from 'lucide-react';
import { Link, Navigate, NavLink, Route, Routes, useLocation } from 'react-router-dom';
import { liveRig } from './api/client';
import Crashed from './components/Crashed';
import ErrorBoundary from './components/ErrorBoundary';
import SafetyBanner from './components/SafetyBanner';
import StopButton from './components/StopButton';
import { AlertLink, AlertProvider } from './components/Alerts';
import { useMayOperate, useRig } from './hooks/useRig';
import { DraftContext, type RunDrafts } from './hooks/useRunDraft';
import RunPage from './pages/RunPage';
import PairPage from './pages/PairPage';
import SignInPage from './pages/SignInPage';

const Recovery = lazy(() => import('./components/Recovery'));
const SafetyPage = lazy(() => import('./pages/SafetyPage'));
const PlanPage = lazy(() => import('./pages/PlanPage'));
const DevicesPage = lazy(() => import('./pages/DevicesPage'));
const FocusPage = lazy(() => import('./pages/FocusPage'));
const GuidingPage = lazy(() => import('./pages/GuidingPage'));
const JournalPage = lazy(() => import('./pages/JournalPage'));
const MountPage = lazy(() => import('./pages/MountPage'));
const SetupPage = lazy(() => import('./pages/SetupPage'));

const SETUP = [
  { to: '/devices', label: 'Devices', icon: Cpu },
  { to: '/mount', label: 'Mount', icon: Crosshair },
  { to: '/focus', label: 'Focus', icon: Focus },
  { to: '/guiding', label: 'Guiding', icon: Target },
  { to: '/plan', label: 'Plan', icon: ClipboardList },
  { to: '/safety', label: 'Safety', icon: Shield },
];

function Brand() {
  const rig = liveRig();
  return (
    <h1 className="brand">
      <img src="./icon.svg" width="30" height="30" alt="" />
      {rig ? 'Rig ' + rig.slice(0, 8) : 'PSF Capture'}
    </h1>
  );
}

function Navigation({ page }: { page: string }) {
  const onRun = ['run', 'image', 'runs'].includes(page);
  return (
    <nav className="app-nav" aria-label="Pages">
      <Link to="/run" aria-current={onRun ? 'page' : undefined}><PlayCircle size={19} />Run</Link>
      <NavLink to="/journal"><ScrollText size={19} />Journal</NavLink>
      <Link to="/devices" aria-current={!onRun && page !== 'journal' ? 'page' : undefined}>
        <Settings2 size={19} />Setup
      </Link>
    </nav>
  );
}

function SetupNavigation() {
  return (
    <nav className="setup-nav" aria-label="Setup">
      {SETUP.map(({ to, label, icon: Icon }) => (
        <NavLink key={to} to={to}>
          <Icon size={17} aria-hidden="true" />{label}
        </NavLink>
      ))}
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

function RunDraftProvider({ children }: { children: ReactNode }) {
  const state = useState<RunDrafts>(() => new Map());
  return <DraftContext.Provider value={state}>{children}</DraftContext.Provider>;
}

function Console() {
  const { link, loaded, session, run, liveError, automationHold, recovery } = useRig();
  const mayOperate = useMayOperate();
  const { pathname, search } = useLocation();
  const page = pathname.split('/')[1];
  const setup = SETUP.find(({ to }) => to === '/' + page);
  const routines = page === 'plan' && new URLSearchParams(search).get('view') === 'routines';
  const title = page === 'journal' ? 'Journal' : routines ? undefined : setup?.label;
  if ((liveRig() || session?.live) && (!session?.role || page === 'pair')) {
    return (
      <div className="app">
        <header className="app-header"><Brand /></header>
        <main className="app-main">
          <section className="sign-in panel">
            <h2>PSF Guard</h2>
            <p role="status">{liveError ?? (page === 'pair' ? 'Pair from the rig.' :
              link === 'reconnecting' ? 'Reconnecting…' : 'Connecting…')}</p>
            {(liveError || page === 'pair') && <div className="row">
              <a className="setup-link" href="../../../">Open Guard</a>
              <a className="setup-link" href="./">Retry</a>
            </div>}
          </section>
        </main>
      </div>
    );
  }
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
    <AlertProvider identity={JSON.stringify([run, session?.live, session?.role, session?.name])} live={!!(session?.live || liveRig())}>
    <div className="app console">
      <header className="app-header">
        <Brand />
        <Navigation page={page} />
        {session?.role === 'view' && <span className="view-only">View only</span>}
        <SafetyLink />
        <AlertLink />
        <span className={`badge link-${link}`} role="status">
          {session?.live && link === 'live' ? 'Guard' : LINK[link]}
        </span>
        {mayOperate && <StopButton />}
      </header>
      <div className="app-notices">
        {automationHold && page !== 'run' && <Link className="notice notice-warning hold-link" to="/run">Equipment hold · View Run</Link>}
        {link === 'reconnecting' && loaded && (
          <p className="notice notice-warning" role="alert">
            Connection lost. Data may be outdated.
          </p>
        )}
        {page !== 'safety' && <SafetyBanner />}
      </div>

      {/* A page of its own each time, so one opens at its top wherever the
          last was scrolled to. */}
      <RunDraftProvider key={run}>
        <main key={page} className="app-main">
          {(setup || page === 'setup') && <SetupNavigation />}
          {title && page !== 'devices' && <h2 className="page-title">{title}</h2>}
          <ErrorBoundary
            fallback={(error, retry) => (
              <Crashed what="This page" error={error} action="Retry" onAction={retry} />
            )}
          >
            {recovery && (recovery.phase !== 'ready' || recovery.fault || page === 'journal') && (
              <Suspense fallback={null}><Recovery page={page} /></Suspense>
            )}
            <Suspense fallback={<p className="empty">Loading…</p>}>
              <Routes>
                <Route path="/devices" element={<DevicesPage />} />
                <Route path="/run/:camera?" element={<RunPage />} />
                <Route path="/image/:camera?" element={<RunPage initial="manual" />} />
                <Route path="/mount" element={<MountPage />} />
                <Route path="/focus" element={<FocusPage />} />
                <Route path="/guiding" element={<GuidingPage />} />
                <Route path="/plan" element={<PlanPage />} />
                <Route path="/runs/:camera?" element={<RunPage />} />
                <Route path="/safety" element={<SafetyPage />} />
                <Route path="/journal" element={<JournalPage />} />
                <Route path="/setup" element={<SetupPage />} />
                <Route path="*" element={<Navigate to="/run" replace />} />
              </Routes>
            </Suspense>
          </ErrorBoundary>
        </main>
      </RunDraftProvider>
    </div>
    </AlertProvider>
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
