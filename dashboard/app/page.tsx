import Link from 'next/link';
import { get, ms, usd, short, ago, type Env, type Cost, type Run } from '@/lib/api';
import { AutoRefresh } from './refresh';

type Costs = { preview_envs: { usd_per_env_hour: number; always_on_usd_per_env_hour: number } };
type Snaps = {
  snapshots: { name: string; report: { subset: { root_rows: number; root_source_rows: number; root_fraction: number }; verify: { total_findings: number } } }[];
};

export const dynamic = 'force-dynamic';

export default async function Overview() {
  const [envs, costs, runs, snaps, traffic] = await Promise.all([
    get<{ envs: Env[]; costs: Cost[] }>('/v1/envs'),
    get<Costs>('/v1/costs'),
    get<{ runs: Run[] }>('/v1/runs'),
    get<Snaps>('/v1/snapshots'),
    get<{ recorded: number }>('/v1/traffic/shop'),
  ]);
  const snap = snaps.snapshots[0];
  const cost = new Map(envs.costs.map((c) => [c.id, c]));
  return (
    <>
      <AutoRefresh />
      <h2>Overview</h2>
      <ul>
        <li>live envs: {envs.envs.length} ({envs.envs.filter((e) => e.status === 'suspended').length} suspended)</li>
        <li>preview cost: {usd(costs.preview_envs.usd_per_env_hour)}/hr (always on would be {usd(costs.preview_envs.always_on_usd_per_env_hour)}/hr)</li>
        <li>recorded requests: {traffic.recorded}</li>
        {snap && (
          <li>
            snapshot {snap.name}: {snap.report.subset.root_rows} of {snap.report.subset.root_source_rows} users (
            {(snap.report.subset.root_fraction * 100).toFixed(1)}%), {snap.report.verify.total_findings} PII findings
          </li>
        )}
      </ul>

      <h3>Recent runs</h3>
      <div className="wrap">
        <table>
          <thead><tr><th>run</th><th>PR</th><th>base..head</th><th>result</th><th>summary</th><th>when</th></tr></thead>
          <tbody>
            {runs.runs.slice(0, 10).map((r) => (
              <tr key={r.id}>
                <td><Link href={'/runs/' + r.id}>{r.id}</Link></td>
                <td>#{r.pr}</td>
                <td>{short(r.base_sha)}..{short(r.head_sha)}</td>
                <td className={r.verdict === 'fail' ? 'bad' : ''}>{r.verdict ?? r.status}</td>
                <td>{r.summary?.line ?? (r.error ? r.error.split(':')[0] + ' failed' : '')}</td>
                <td>{ago(r.created_at)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>

      <h3>Live envs</h3>
      <div className="wrap">
        <table>
          <thead><tr><th>env</th><th>PR</th><th>role</th><th>commit</th><th>status</th><th>clone</th><th>pg ready</th><th>app ready</th><th>$/hr</th><th>last active</th></tr></thead>
          <tbody>
            {envs.envs.map((e) => (
              <tr key={e.id}>
                <td>{e.id}</td>
                <td>#{e.pr}</td>
                <td>{e.role}</td>
                <td>{short(e.sha)}</td>
                <td>{e.status}</td>
                <td>{ms(e.clone_ms)}</td>
                <td>{ms(e.db_ready_ms)}</td>
                <td>{ms(e.app_ready_ms)}</td>
                <td>{cost.get(e.id) ? usd(cost.get(e.id)!.usd_per_hour) : ''}</td>
                <td>{ago(e.last_active_at)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </>
  );
}
