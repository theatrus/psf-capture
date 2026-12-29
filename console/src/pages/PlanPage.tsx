import { lazy, useState } from 'react';
import { Link, useSearchParams } from 'react-router-dom';
import { reserved } from '../reservations';
import NightlyStarts from '../components/NightlyStarts';
import { pairDirector, refreshDirector, setDirector, startPlan, unpairDirector } from '../api/client';
import type { DirectorLink, DirectorPlan, DirectorState, EquipmentReport } from '../api/types';
import FlipFields from '../components/FlipFields';
import RunGuideFields from '../components/RunGuideFields';
import { isTimed } from '../flip';
import { dms, duration, hms } from '../format';
import CloudGuard from '../components/CloudGuard';
import CoolingFields from '../components/CoolingFields';
import { coolingOf } from '../cooling';
import { guideCameras, pulseMount } from '../guide';
import { useMayConfigure, useMayOperate, useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';
import LiveAccessPanel from '../components/LiveAccessPanel';
import PlanControls from '../components/PlanControls';
import { hasWheel, planDraft, planEnded, plannedCamera, planSettings, planStage, progressOf, targetsOf, uploadsText } from '../plan';

function Trouble({ error }: { error: string | null }) {
  return error ? (
    <p className="command-error" role="alert">
      {error}
    </p>
  ) : null;
}

function PairForm() {
  const [address, setAddress] = useState('');
  const [code, setCode] = useState('');
  const { sending, error, send } = useSend();
  return (
    <form
      className="panel controls pair-guard"
      aria-label="Pair with PSF Guard"
      onSubmit={(event) => {
        event.preventDefault();
        void send(() => pairDirector({ address, code }));
      }}
    >
      <h3>Pair with PSF Guard</h3>
      <label>
        Guard address
        <input
          type="text"
          inputMode="url"
          autoComplete="off"
          autoCapitalize="none"
          spellCheck={false}
          placeholder="http://192.168.1.30:3000"
          value={address}
          onChange={(e) => setAddress(e.target.value)}
        />
      </label>
      <label>
        Pairing code
        <input
          type="text"
          autoComplete="off"
          autoCapitalize="none"
          spellCheck={false}
          placeholder="psfdpt_…"
          value={code}
          onChange={(e) => setCode(e.target.value)}
        />
      </label>
      <div className="row">
        <button type="submit" className="primary" disabled={sending || !address.trim() || !code.trim()}>
          {sending ? 'Pairing…' : 'Pair'}
        </button>
      </div>
      <p className="muted">
        Generate a Director code in PSF Guard → Rig setup → Plugins. One use · 1 hour
      </p>
      <Trouble error={error} />
    </form>
  );
}

function reportText(report: EquipmentReport): { text: string; attention: boolean } {
  switch (report.standing) {
    case 'taken':
      return { text: 'Accepted', attention: false };
    case 'offered':
      return { text: 'Another controller is active. Accept this rig in PSF Guard.', attention: true };
    case 'waiting':
      return { text: `Report pending. ${report.reason}`, attention: true };
  }
}

function LinkPart({ link }: { link: DirectorLink }) {
  const mayOperate = useMayOperate();
  const mayConfigure = useMayConfigure();
  const [asking, setAsking] = useState(false);
  const { sending, error, send } = useSend();
  const report = reportText(link.report);
  return (
    <section className="panel controls" aria-label="PSF Guard">
      {link.problem && (
        <p className="notice notice-warning" role="alert">
          {link.problem}
        </p>
      )}
      <dl className="frame-facts">
        <div>
          <dt>PSF Guard</dt>
          <dd>{link.address}</dd>
        </div>
        <div>
          <dt>Last response</dt>
          <dd>{link.reached_at_ms === null ? 'Never' : new Date(link.reached_at_ms).toLocaleString()}</dd>
        </div>
        <div>
          <dt>Equipment</dt>
          <dd className={report.attention ? 'attention' : undefined}>{report.text}</dd>
        </div>
      </dl>
      {link.in_the_open && (
        <p className="attention">Unencrypted connection. Use a trusted network.</p>
      )}
      <div className="row">
        {mayOperate && (
          <button type="button" disabled={sending} onClick={() => void send(refreshDirector)}>
            Refresh plan
          </button>
        )}
        {mayConfigure && !asking && (
          <button type="button" disabled={sending} onClick={() => setAsking(true)}>
            Unpair
          </button>
        )}
        {asking && (
          <>
            <button type="button" disabled={sending} onClick={() => void send(unpairDirector)}>
              Confirm unpair
            </button>
            <button type="button" onClick={() => setAsking(false)}>
              Cancel
            </button>
          </>
        )}
      </div>
      {asking && (
        <p className="muted">
          Unpairing stops plan updates. Remove the plugin in PSF Guard. Reconnect with a new code.
        </p>
      )}
      {/* a refusal to refresh shows above already */}
      <Trouble error={error === link.problem ? null : error} />
    </section>
  );
}

const NO_FLIP = 'Flip off. Mount tracks past the meridian to its limits.';

/** The plan being carried out, or how that ended. */
export function RunPart({ director, toolbar = false }: { director: DirectorState; toolbar?: boolean }) {
  const { devices, safety, automationHold } = useRig();
  const timed = devices.some(isTimed);
  const taken = reserved(devices, director.camera, director.settings.guide?.settings.camera);
  const mayOperate = useMayOperate();
  const [attended, setAttended] = useState(false);
  const unwatched = safety?.verdict.is === 'unwatched';
  const { sending, error, send } = useSend();
  const { run, plan, uploads, settings } = director;
  const runs = run !== null && !planEnded(run.stage);
  const stage = run && planStage(run.stage);
  const frames = uploadsText(uploads);
  const blocked = plan?.goals.find(g => g.problem);
  return (
    <section className="panel controls plan-status" aria-label="Plan status">
      {stage && (
        <p className={`notice ${stage.tone ? `notice-${stage.tone}` : 'focus-stage'}`} role="status">
          {stage.text}
        </p>
      )}
      {run && (
        <dl className="frame-facts">
          {run.frame && (
            <div>
              <dt>Frame</dt>
              <dd>
                {run.frame.target}, {run.frame.filter}, {duration(run.frame.seconds)}
              </dd>
            </div>
          )}
          {run.frame?.settings && (
            <div>
              <dt>Camera</dt>
              <dd>{plannedCamera(run.frame.settings, run.frame.angle_degrees)}</dd>
            </div>
          )}
          <div>
            <dt>Taken</dt>
            <dd>
              {run.taken} since {new Date(run.started_at_ms).toLocaleString()}
            </dd>
          </div>
        </dl>
      )}
      {frames && (
        <p className={uploads.problem ? 'attention' : 'muted'}>
          Uploads · {frames}.{uploads.problem && ` ${uploads.problem.replace(/\.$/, '')}.`}
        </p>
      )}
      {mayOperate && !toolbar && (runs || plan) && (
        <>
          {!runs && unwatched && (
            <>
              <p className="attention">
                No weather or roof monitoring. <Link to="/safety">Set up safety</Link> or stay with the rig.
              </p>
              <label className="check">
                <input type="checkbox" checked={attended} onChange={(e) => setAttended(e.target.checked)} />
                I’ll monitor the rig tonight
              </label>
            </>
          )}
          <div className="row">
            {runs ? (
              <PlanControls run={run} />
            ) : (
              <button
                type="button"
                className="primary"
                disabled={sending || taken || !!automationHold || !!blocked || (unwatched && !attended)}
                onClick={() =>
                  void send(async () => {
                    await startPlan({ attended: unwatched && attended });
                    // which is for one night
                    setAttended(false);
                  })
                }
              >
                Start plan
              </button>
            )}
          </div>
          <p className="muted">
            {runs
              ? 'Stop plan leaves the mount in place.'
              : `Dusk to dawn${settings.park ? ' · Park at dawn' : ''}${unwatched ? '' : ' · Pauses if unsafe'}`}
          </p>
          {!runs && blocked && <p className="attention">{blocked.target} · {blocked.filter} · {blocked.problem}</p>}
          {!runs && timed && !settings.flip && <p className="attention">{NO_FLIP} Enable in Settings.</p>}
        </>
      )}
      <Trouble error={error} />
    </section>
  );
}

function Plan({ plan }: { plan: DirectorPlan }) {
  const targets = targetsOf(plan);
  return (
    <section className="plan panel" aria-label="The plan">
      {targets.map(({ key, goals }) => (
        <article key={key}>
          <h3>{goals[0].target}</h3>
          <p className="muted">
            {goals[0].project && `${goals[0].project}, `}
            {hms(goals[0].ra_hours)}, {dms(goals[0].dec_degrees)}
            {goals[0].moves && ', moving'}
            {goals[0].angle_degrees !== undefined && ` · PA ${goals[0].angle_degrees.toFixed(1)}°`}
          </p>
          <table className="run-table">
            <thead>
              <tr>
                <th scope="col">Frames</th>
                <th scope="col">Accepted</th>
              </tr>
            </thead>
            <tbody>
              {goals.map((goal) => (
                <tr key={goal.id}>
                  <td>
                    {goal.filter}, {duration(goal.seconds)}
                    {plannedCamera(goal) && <small className="muted">{plannedCamera(goal)}</small>}
                    {goal.problem && <small className="attention">{goal.problem}</small>}
                  </td>
                  <td>{progressOf(goal)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </article>
      ))}
      {plan.left_out.length > 0 && (
        <details open={!targets.length}>
          <summary>Excluded ({plan.left_out.length})</summary>
          <ul>
            {plan.left_out.map((why) => (
              <li key={why}>{why}</li>
            ))}
          </ul>
        </details>
      )}
      <p className="muted">
        Issued {new Date(plan.issued_at_ms).toLocaleString()} · Expires{' '}
        {new Date(plan.expires_at_ms).toLocaleString()}
      </p>
    </section>
  );
}

function SettingsForm({ director }: { director: DirectorState }) {
  const { devices } = useRig();
  const guiders = guideCameras(devices);
  const [draft, setDraft] = useState(() => planDraft(director.settings, guiders));
  const { sending, error, send } = useSend();
  const sensor = devices.find(d => d.id === (draft.camera || director.camera))?.state;
  const camera = sensor?.class === 'camera' ? sensor : undefined;
  const settings = coolingOf(draft.cooling, camera?.cooler ?? null) === null ? null : planSettings(draft);
  const cameras = devices.filter((d) => d.class === 'camera');
  const timed = devices.some(isTimed);
  const runs = director.run !== null && !planEnded(director.run.stage);
  const change = (to: Partial<typeof draft>) => setDraft({ ...draft, ...to });
  return (
    <form
      className="controls"
      aria-label="Settings for plans"
      onSubmit={(event) => {
        event.preventDefault();
        if (settings) void send(() => setDirector(settings));
      }}
    >
      <div className="row">
        <label>
          Camera
          <select value={draft.camera} onChange={(e) => change({ camera: e.target.value })}>
            <option value="">Auto</option>
            {cameras.map((c) => (
              <option key={c.id} value={c.id}>
                {c.name}
              </option>
            ))}
          </select>
        </label>
        {!hasWheel(devices, draft.camera || director.camera) && (
          <label>
            Fixed filter
            <input
              type="text"
              autoComplete="off"
              placeholder="None"
              value={draft.filter}
              onChange={(e) => change({ filter: e.target.value })}
            />
          </label>
        )}
        <label>
          Gain
          <input type="number" inputMode="numeric" value={draft.gain} onChange={(e) => change({ gain: e.target.value })} />
        </label>
        <label>
          Offset
          <input
            type="number"
            inputMode="numeric"
            value={draft.offset}
            onChange={(e) => change({ offset: e.target.value })}
          />
        </label>
      </div>
      <p className="muted">Plan values take priority. Leave blank for camera defaults.</p>
      <CloudGuard enabled={draft.clouds} onChange={clouds => change({ clouds })} />
      <CoolingFields camera={camera} draft={draft.cooling} onChange={cooling => change({ cooling })} />
      <RunGuideFields draft={draft.guide} cameras={guiders} pulse={pulseMount(devices, draft.camera || director.camera)}
        onChange={(guide) => change({ guide })} />
      {(timed || draft.flip.flips) && <FlipFields draft={draft.flip} onChange={(flip) => change({ flip })} />}
      {timed && !draft.flip.flips && <p className="muted">{NO_FLIP}</p>}
      <div className="row">
        <label>
          Centring (s)
          <input
            type="number"
            inputMode="decimal"
            step="any"
            value={draft.centerSeconds}
            onChange={(e) => change({ centerSeconds: e.target.value })}
          />
        </label>
        <label title="12 for narrow filters, 18 for the darkest sky">
          Sun below horizon (°)
          <input
            type="number"
            inputMode="decimal"
            step="any"
            value={draft.sunBelow}
            onChange={(e) => change({ sunBelow: e.target.value })}
          />
        </label>
      </div>
      <label className="check">
        <input type="checkbox" checked={draft.park} onChange={(e) => change({ park: e.target.checked })} />
        Park at dawn
      </label>
      <label className="check">
        <input type="checkbox" checked={draft.resume} onChange={(e) => change({ resume: e.target.checked })} />
        Resume after restart
      </label>
      <label className="check">
        <input type="checkbox" checked={draft.upload} onChange={(e) => change({ upload: e.target.checked })} />
        Upload frames
      </label>
      {draft.upload && <p className="muted">Enable uploads in PSF Guard → Rig setup → Plugins.</p>}
      <div className="row">
        <button type="submit" className="primary" disabled={sending || runs || !settings}>
          Save
        </button>
      </div>
      {runs && <p className="muted">Stop the plan to save changes.</p>}
      <Trouble error={error} />
    </form>
  );
}

const Routines = lazy(() => import('../components/Routines'));

/** What PSF Guard plans for the rig, and the tie to it. */
export default function PlanPage() {
  const { director, loaded } = useRig();
  const [params] = useSearchParams();
  const mayConfigure = useMayConfigure();
  if (!director || !loaded) return <p className="empty">Connecting…</p>;
  const { link, plan, no_plan: why, settings } = director;
  if (params.get('view') === 'routines') return <Routines camera={params.get('camera')} />;
  return (
    <div className="workspace director">
      <Link className="tool-link" to="/plan?view=routines">Routines</Link>
      {link ? (
        <>
          <RunPart director={director} />
          <NightlyStarts key={director.nightly?.id} director={director} />
          {plan ? <Plan plan={plan} /> : <p className="empty">{why ?? 'No plan'}</p>}
          <LinkPart link={link} />
          {mayConfigure && <LiveAccessPanel key={link.address} />}
          {mayConfigure && (
            <details className="panel plan-settings">
              <summary>Settings</summary>
              <SettingsForm key={JSON.stringify(settings)} director={director} />
            </details>
          )}
        </>
      ) : (
        <>
          {mayConfigure ? <PairForm /> : <p className="empty">Pairing requires configure access.</p>}
        </>
      )}
    </div>
  );
}
