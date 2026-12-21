import DeviceCard from '../components/DeviceCard';
import AccountLine from '../components/AccountLine';
import { useRig } from '../hooks/useRig';

export default function DevicesPage() {
  const { devices, loaded } = useRig();
  if (!devices.length) {
    return (
      <>
        <p className="empty">{loaded ? 'The rig has no devices.' : 'Waiting for the daemon.'}</p>
        <AccountLine />
      </>
    );
  }
  return (
    <>
      <div className="device-grid">
        {devices.map((device) => (
          <DeviceCard key={device.id} device={device} />
        ))}
      </div>
      <AccountLine />
    </>
  );
}
