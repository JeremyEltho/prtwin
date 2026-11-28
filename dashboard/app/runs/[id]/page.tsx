import { get, ms, short, pct, type Run } from '@/lib/api';
import { AutoRefresh } from '../../refresh';

export const dynamic = 'force-dynamic';

export default async function RunPage({ params }: { params: Promise<{ id: string }> }) {
  const { id } = await params;
  const run = await get<Run>('/v1/runs/' + id);
  const rep = run.report;
  const done = run.status === 'done' || run.status === 'failed';
  return (
    <>
      {!done && <AutoRefresh every={2000} />}
      <h2>Run {run.id}</h2>
      <p>
        {run.repo}#{run.pr}: base {short(run.base_sha)} vs PR {short(run.head_sha)}
      </p>

      {!rep && (
        <p>
          status: {run.status}
          {run.summary?.progress ? ` (${run.summary.progress} / ${run.summary.total})` : ''}
          {run.error && <pre>{run.error}</pre>}
        </p>
      )}

      {rep && (
        <>
          <p className={rep.verdict === 'fail' ? 'bad' : ''}>
            <b>{rep.verdict.toUpperCase()}</b>
          </p>
          <ul>
            {rep.regressions.map((r) => <li key={r} className="bad">{r}</li>)}
            <li>requests replayed: {rep.requests} (first {rep.warmup} excluded from latency)</li>
            <li>behavioral diffs: {rep.behavioral_diffs} ({rep.identical_responses_pct.toFixed(2)}% identical)</li>
            <li>replay time: {(rep.replay_ms / 1000).toFixed(1)}s</li>
            <li>
              PR env: clone {ms(run.summary?.head_env?.clone_ms)}, pg ready {ms(run.summary?.head_env?.db_ready_ms)}, app ready{' '}
              {ms(run.summary?.head_env?.app_ready_ms)}
            </li>
          </ul>

          <h3>Latency by route (ms, base → PR)</h3>
          <div className="wrap">
            <table>
              <thead><tr><th>route</th><th>n</th><th>P50</th><th>P95</th><th>P99</th><th>P95 delta (95% CI)</th><th>diffs</th></tr></thead>
              <tbody>
                {rep.routes.filter((r) => r.samples > 0).map((r) => (
                  <tr key={r.route}>
                    <td>{r.route}</td>
                    <td>{r.samples}</td>
                    <td>{r.base.p50_ms.toFixed(2)} → {r.head.p50_ms.toFixed(2)}</td>
                    <td>{r.base.p95_ms.toFixed(2)} → {r.head.p95_ms.toFixed(2)}</td>
                    <td>{r.base.p99_ms.toFixed(2)} → {r.head.p99_ms.toFixed(2)}</td>
                    <td className={r.regressed ? 'bad' : ''}>
                      {pct(r.p95_delta_pct)}
                      {r.p95_delta_ci && r.p95_delta_ci[1] !== 0 ? ` (${pct(r.p95_delta_ci[0])} to ${pct(r.p95_delta_ci[1])})` : ''}
                      {r.regressed ? ' REGRESSED' : ''}
                    </td>
                    <td>{r.behavioral_diffs}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>

          {rep.diffs.length > 0 && (
            <>
              <h3>Behavioral diffs (first {Math.min(rep.diffs.length, 20)})</h3>
              {rep.diffs.slice(0, 20).map((d) => (
                <div key={d.index}>
                  <p>
                    {d.target}: status {d.base_status} vs {d.head_status}, paths {d.paths.join(', ')}
                  </p>
                  <pre>{'base: ' + d.base_body + '\nPR:   ' + d.head_body}</pre>
                </div>
              ))}
            </>
          )}

          {run.markdown && (
            <>
              <h3>Posted to GitHub</h3>
              <pre>{run.markdown}</pre>
            </>
          )}
        </>
      )}
    </>
  );
}
