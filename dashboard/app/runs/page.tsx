import Link from 'next/link';
import { get, short, ago, type Run } from '@/lib/api';
import { AutoRefresh } from '../refresh';

export const dynamic = 'force-dynamic';

export default async function Runs() {
  const { runs } = await get<{ runs: Run[] }>('/v1/runs');
  return (
    <>
      <AutoRefresh />
      <h2>Runs</h2>
      <div className="wrap">
        <table>
          <thead><tr><th>run</th><th>PR</th><th>base</th><th>head</th><th>result</th><th>requests</th><th>summary</th><th>when</th></tr></thead>
          <tbody>
            {runs.map((r) => (
              <tr key={r.id}>
                <td><Link href={'/runs/' + r.id}>{r.id}</Link></td>
                <td>#{r.pr}</td>
                <td>{short(r.base_sha)}</td>
                <td>{short(r.head_sha)}</td>
                <td className={r.verdict === 'fail' ? 'bad' : ''}>{r.verdict ?? r.status}</td>
                <td>{r.requests ?? ''}</td>
                <td>{r.summary?.line ?? (r.error ? r.error.split(':')[0] + ' failed' : '')}</td>
                <td>{ago(r.created_at)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </>
  );
}
