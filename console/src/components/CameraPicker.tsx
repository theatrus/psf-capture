import { useNavigate } from 'react-router-dom';
import type { DeviceSummary } from '../api/types';

/** Keep the active camera visible, including on a rig with a single camera. */
export default function CameraPicker({ cameras, selected, page }: {
  cameras: DeviceSummary[];
  selected?: DeviceSummary;
  page: 'image' | 'runs';
}) {
  const navigate = useNavigate();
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
