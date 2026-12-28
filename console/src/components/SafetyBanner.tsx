import { Link } from 'react-router-dom';
import { useRig } from '../hooks/useRig';
import { bannerText } from '../safety';

/** Says on every page that it is not safe, or that someone answers for it. */
export default function SafetyBanner() {
  const { safety } = useRig();
  const text = safety && bannerText(safety);
  return text ? (
    <p className="notice notice-warning" role="status" aria-label="Safety">
      {text} <Link to="/safety">Review</Link>
    </p>
  ) : null;
}
