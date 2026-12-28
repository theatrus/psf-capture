import { Settings2 } from 'lucide-react';
import { Link } from 'react-router-dom';
import AccountLine from '../components/AccountLine';
import DeviceCard from '../components/DeviceCard';
import { useMayConfigure, useRig } from '../hooks/useRig';

export default function DevicesPage() {
  const { devices, loaded } = useRig();
  const mayConfigure = useMayConfigure();
  const connected = devices.filter((d) => d.connection.state === 'connected').length;
  return (
    <>
      <div className="page-title">
        <h2>Devices</h2>
        {devices.length > 0 && (
          <span className="device-count">{connected}/{devices.length} connected</span>
        )}
        {loaded && mayConfigure && (
          <Link className="setup-link" to="/setup">
            <Settings2 size={16} aria-hidden="true" />
            {devices.length ? 'Edit setup' : 'Set up'}
          </Link>
        )}
      </div>
      {devices.length ? (
        <div className="device-grid">
          {devices.map((device) => (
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
