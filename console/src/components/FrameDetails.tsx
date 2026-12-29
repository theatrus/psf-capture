import type { ReactNode } from 'react';
import type { FrameAnalysis, FrameSolve, FrameSummary } from '../api/types';
import { angle, dms, exposureTime, hms, starProfiles, words } from '../format';

function Fact({ name, attention, children }: { name: string; attention?: boolean; children: ReactNode }) {
  return (
    <div>
      <dt>{name}</dt>
      <dd className={attention ? 'attention' : undefined}>{children}</dd>
    </div>
  );
}

/** Where a light points, once it has been solved. */
function Pointing({ frame, solve }: { frame: FrameSummary; solve: FrameSolve | null }) {
  if (frame.image_type !== 'light') return null;
  if (solve?.sequence !== frame.sequence) return <Fact name="Solved">Solving</Fact>;
  if (solve.result === 'failed') {
    return (
      <Fact name="Solved" attention>
        Failed. {solve.reason}
      </Fact>
    );
  }
  const { solution } = solve;
  const size = (pixels: number) => angle(pixels * solution.scale_arcsec);
  return (
    <>
      <Fact name="Centre">
        {hms(solution.ra_hours)}, {dms(solution.dec_degrees)} (J2000)
      </Fact>
      <Fact name="Field">
        {size(frame.width)} × {size(frame.height)}, {solution.scale_arcsec.toFixed(2)}″/px
      </Fact>
      <Fact name="Rotation">
        {solution.rotation_degrees.toFixed(1)}°{solution.mirrored && ', mirrored'}
      </Fact>
      {solution.mount_offset_arcsec !== null && <Fact name="Mount offset">{angle(solution.mount_offset_arcsec)}</Fact>}
    </>
  );
}

export default function FrameDetails({ frame, analysis, solve, showStars, review = false }: {
  review?: boolean;
  showStars: boolean;
  frame: FrameSummary;
  analysis: FrameAnalysis | null;
  solve: FrameSolve | null;
}) {
  const stats = analysis?.result === 'done' ? analysis.stats : null;
  const fresh = analysis?.sequence === frame.sequence;
  return (
    <details className="frame-info">
      <summary>
        <b>Frame #{frame.sequence}</b>
        {frame.guide_lost && <span className="command-error">Guide lost</span>}
        {frame.mount_moved && <span className="command-error">Mount moved</span>}
        <span>{words(frame.image_type)} · {exposureTime(frame.exposure_seconds)}</span>
        {!frame.file && frame.retry_save == null && frame.image_type !== 'focus' && <span>Unsaved</span>}
        {fresh && stats && <span>{stats.star_count} stars</span>}
        {fresh && stats?.hfr && <span>HFR {stats.hfr.median.toFixed(2)} px</span>}
        {!fresh && <span>{review ? 'No measurements' : 'Measuring'}</span>}
        {fresh && !stats && <span className="attention">Analysis failed</span>}
      </summary>
      {/* Older stats remain available while the new frame is measured. */}
      <dl className="frame-facts" aria-label="Frame details">
        <Fact name="Frame">
          #{frame.sequence}, {frame.exposure_seconds} s
        </Fact>
        <Fact name="Frame type">{words(frame.image_type)}</Fact>
        {frame.settings?.gain != null && <Fact name="Gain">{frame.settings.gain}</Fact>}
        {frame.settings?.offset != null && <Fact name="Offset">{frame.settings.offset}</Fact>}
        {frame.settings?.bin && <Fact name="Binning">{frame.settings.bin}×{frame.settings.bin}</Fact>}
        {frame.settings?.readout_mode != null && <Fact name="Readout">{frame.settings.readout_mode}</Fact>}
        {frame.settings?.region && <Fact name="Region">{frame.width} × {frame.height} at {frame.settings.region.x}, {frame.settings.region.y}</Fact>}
        {frame.object && <Fact name="Target">{frame.object}</Fact>}
        {frame.filter && <Fact name="Filter">{frame.filter}</Fact>}
        {frame.panel_brightness != null && <Fact name="Lamp">{frame.panel_brightness}</Fact>}
        {frame.flat && <>
          <Fact name="Flat">{words(frame.flat.source)} · {frame.flat.accepted ? 'Accepted' : 'Test'}</Fact>
          <Fact name="Signal">{frame.flat.median_adu} / {frame.flat.target_adu} ADU</Fact>
          <Fact name="Clipped">{frame.flat.clipped_percent.toFixed(2)}%</Fact>
          {frame.flat.rotation != null && <Fact name="Mechanical">{frame.flat.rotation.toFixed(1)}°</Fact>}
        </>}
        {frame.guide_rms_arcsec != null && <Fact name="Guide RMS">{frame.guide_rms_arcsec.toFixed(2)}″</Fact>}
        {frame.plan_capture_id && <Fact name="Plan capture">{frame.plan_capture_id}</Fact>}
        {analysis?.sequence !== frame.sequence ? (
          <Fact name="Measured">{review ? 'Unavailable' : stats ? `Measuring, showing #${analysis?.sequence}` : 'Measuring'}</Fact>
        ) : (
          analysis.result === 'failed' && (
            <Fact name="Measured" attention>
              Failed. {analysis.reason}
            </Fact>
          )
        )}
        {stats && (
          <Fact name="Stars">
            {stats.star_count}
            {stats.saturated_count > 0 && `, ${stats.saturated_count} saturated`}
            {showStars && stats.star_count > stats.stars.length && `, brightest ${stats.stars.length} marked`}
          </Fact>
        )}
        {stats && <Fact name="Star detection">{starProfiles[stats.star_profile ?? 'standard']}</Fact>}
        {stats?.hfr && (
          <Fact name="HFR">
            {stats.hfr.median.toFixed(2)} ± {stats.hfr.spread.toFixed(2)} px
          </Fact>
        )}
        {stats && (
          <>
            <Fact name="Mean">{stats.mean_adu.toFixed(0)} ADU</Fact>
            <Fact name="Max">{stats.max_adu} ADU</Fact>
            <Fact name="Background">
              {stats.background_adu.toFixed(0)} ADU, noise {stats.noise_adu.toFixed(1)}
            </Fact>
          </>
        )}
        <Fact name="Started">{new Date(frame.started_at_ms).toLocaleTimeString()}</Fact>
        <Fact name="File">{frame.file ? frame.file.split('/').pop() : 'Not saved'}</Fact>
        {(!review || solve) && <Pointing frame={frame} solve={solve} />}
      </dl>
    </details>
  );
}
