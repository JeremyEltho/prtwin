import { get, ms, usd, short, ago, type Env, type Cost } from '@/lib/api';
import { AutoRefresh } from '../refresh';

export const dynamic = 'force-dynamic';

export default async function Envs() {
  const { envs, costs } = await get<{ envs: Env[]; costs: Cost[] }>('/v1/envs?all=true');
  const cost = new Map(costs.map((c) => [c.id, c]));
  return (
    <>
      <AutoRefresh every={5000} />
      <h2>Envs (including destroyed)</h2>
      <div className="wrap">
        <table>
          <thead><tr><th>env</th><th>PR</th><th>role</th><th>commit</th><th>status</th><th>reason</th><th>pg ready</th><th>resumes</th><th>running</th><th>total</th><th>$/hr</th><th>created</th></tr></thead>
          <tbody>
            {envs.map((e) => {
              const c = cost.get(e.id);
              return (
                <tr key={e.id}>
                  <td>{e.id}</td>
                  <td>#{e.pr}</td>
                  <td>{e.role}</td>
                  <td>{short(e.sha)}</td>
                  <td>{e.status}</td>
                  <td>{e.destroy_reason ?? ''}</td>
                  <td>{ms(e.db_ready_ms)}</td>
                  <td>{e.resumes}</td>
                  <td>{c ? (c.running_fraction * 100).toFixed(0) + '%' : ''}</td>
                  <td>{c ? usd(c.total_usd) : ''}</td>
                  <td>{c ? usd(c.usd_per_hour) : ''}</td>
                  <td>{ago(e.created_at)}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
    </>
  );
}
