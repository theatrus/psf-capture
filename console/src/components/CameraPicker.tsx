import { useEffect } from 'react';
import { useLocation, useNavigate, useParams } from 'react-router-dom';
import type { DeviceSummary } from '../api/types';

/** Keep the active camera visible, including on a rig with a single camera. */
export default function CameraPicker({ cameras, selected }: {
  cameras: DeviceSummary[];
  selected?: DeviceSummary;
}) {
  const navigate = useNavigate();
  const { camera } = useParams();
  const { pathname, search } = useLocation();
  const page = pathname.split('/')[1];
  const id = selected?.id;
  // Pin the first choice. Another operator’s run must not retarget a form.
  useEffect(() => {
    // A tap can change the hash while a late snapshot is rendering the picker.
    // Never replace a newer route with this render's default camera.
    const current = window.location.hash.slice(1);
    if (current && current !== pathname + search) return;
    if (!camera && id && cameras.length > 1) {
      void navigate({ pathname: `/${page}/${encodeURIComponent(id)}`, search }, { replace: true });
    }
  }, [camera, cameras.length, id, navigate, page, pathname, search]);
  if (cameras.length === 1 && selected) return <strong>{selected.name}</strong>;
  return (
    <label className="camera-picker">
      Camera
      <select
        value={selected?.id ?? ''}
        onChange={(event) => navigate(`/${page}/${encodeURIComponent(event.target.value)}`)}
      >
        {!selected && <option value="" disabled>Select camera</option>}
        {cameras.map((camera) => (
          <option key={camera.id} value={camera.id}>
            {camera.name}
          </option>
        ))}
      </select>
    </label>
  );
}
