import { ClipboardCheck, Settings2, Timer } from 'lucide-react';
import { Link, useSearchParams } from 'react-router-dom';
import Timings from '../components/Timings';
import RigCheck from '../components/RigCheck';
import AccountLine from '../components/AccountLine';
import DeviceCard from '../components/DeviceCard';
import { useMayConfigure, useRig } from '../hooks/useRig';

export default function DevicesPage() {
  const { devices, loaded } = useRig();
  const mayConfigure = useMayConfigure();
  const [params, setParams] = useSearchParams();
  const view = params.get('view');
  const selected = devices.find(d => d.id === params.get('device'));
  const ordered = selected ? [selected, ...devices.filter(d => d !== selected)] : devices;
  const chosen = Number(params.get('setup'));
  const setup = Number.isSafeInteger(chosen) && chosen > 0 ? chosen : undefined;
  const setView = (view?: string, setup?: number) => setParams(view
    ? { view, ...(setup && { setup: String(setup) }) } : {}, { replace: true });
  const connected = devices.filter((d) => d.connection.state === 'connected').length;
  return (
    <>
      <div className="page-title devices-title">
        <h2>Devices</h2>
        {devices.length > 0 && (
          <span className="device-count">{connected}/{devices.length} connected</span>
        )}
        {loaded && (
          <div className="device-actions">
            <button type="button" aria-expanded={view === 'check'} onClick={() => setView(view === 'check' ? undefined : 'check')}>
              <ClipboardCheck size={16} aria-hidden="true" />Rig check
            </button>
            <button type="button" aria-expanded={view === 'timings'}
              onClick={() => setView(view === 'timings' ? undefined : 'timings')}>
              <Timer size={16} aria-hidden="true" />Timings
            </button>
            {mayConfigure && (
              <Link className="setup-link" to="/setup">
                <Settings2 size={16} aria-hidden="true" />
                {devices.length ? 'Edit setup' : 'Set up'}
              </Link>
            )}
          </div>
        )}
      </div>
      {view === 'check' && <RigCheck />}
      {view === 'timings' && <Timings key={setup ?? 'current'} setup={setup} select={s => setView('timings', s)} />}
      {devices.length ? (
        <div className="device-grid">
          {ordered.map((device) => (
            <DeviceCard key={device.id} device={device} />
          ))}
        </div>
      ) : (
        <p className="empty">{loaded ? 'No devices' : 'Connecting…'}</p>
      )}
      <AccountLine />
    </>
  );
}
