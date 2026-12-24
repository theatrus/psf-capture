import { Link } from 'react-router-dom';
import DeviceCard from '../components/DeviceCard';
import AccountLine from '../components/AccountLine';
import { useMayConfigure, useRig } from '../hooks/useRig';

export default function DevicesPage() {
  const { devices, loaded } = useRig();
  const mayConfigure = useMayConfigure();
  const empty = !devices.length;
  return (
    <>
      {empty ? (
        <p className="empty">{loaded ? 'The rig has no devices.' : 'Waiting for the daemon.'}</p>
      ) : (
        <div className="device-grid">
          {devices.map((device) => (
            <DeviceCard key={device.id} device={device} />
          ))}
        </div>
      )}
      {loaded && mayConfigure && (
        <p className={empty ? 'setup-link setup-link-empty' : 'setup-link'}>
          <Link to="/setup">{empty ? 'Set up your equipment' : 'Change the equipment'}</Link>
        </p>
      )}
      <AccountLine />
    </>
  );
}
