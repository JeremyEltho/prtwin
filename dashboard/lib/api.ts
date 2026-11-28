export const API = process.env.PRTWIN_API ?? 'http://127.0.0.1:8080';

export async function get<T>(path: string): Promise<T> {
  const res = await fetch(API + path, { cache: 'no-store' });
  if (!res.ok) throw new Error(path + ': ' + res.status);
  return res.json() as Promise<T>;
}

export type Env = {
  id: string; repo: string; pr: number; sha: string; role: string; status: string; snapshot: string;
  created_at: string; last_active_at: string; destroyed_at: string | null; destroy_reason: string | null;
  clone_ms: number | null; db_ready_ms: number | null; app_ready_ms: number | null; resume_ms: number | null;
  resumes: number; clone_bytes: number; error: string | null;
};
export type Cost = {
  id: string; role: string; alive_hours: number; running_hours: number; running_fraction: number;
  total_usd: number; usd_per_hour: number; always_on_usd_per_hour: number; clone_mib: number;
};
export type Latency = { p50_ms: number; p95_ms: number; p99_ms: number; mean_ms: number };
export type RouteStats = {
  route: string; samples: number; base: Latency; head: Latency; p95_delta_pct: number; p95_delta_ci?: [number, number]; p50_delta_pct: number;
  regressed: boolean; improved: boolean; behavioral_diffs: number;
};
export type Diff = {
  index: number; route: string; target: string; base_status: number; head_status: number;
  paths: string[]; base_body: string; head_body: string;
};
export type Report = {
  requests: number; warmup: number; errors: number; behavioral_diffs: number; identical_responses_pct: number;
  status_matches_recording_pct: number; routes: RouteStats[]; diffs: Diff[]; regressions: string[];
  verdict: string; replay_ms: number;
};
type EnvTiming = { id: string; clone_ms: number | null; db_ready_ms: number | null; app_ready_ms: number | null };
export type Run = {
  id: string; repo: string; pr: number; base_sha: string; head_sha: string; status: string; verdict: string | null;
  created_at: string; finished_at: string | null; requests: number | null; error: string | null;
  summary: { line?: string; progress?: number; total?: number; base_env?: EnvTiming; head_env?: EnvTiming } | null;
  report?: Report | null; markdown?: string | null; github?: Record<string, unknown> | null;
};

export const ms = (v: number | null | undefined) => (v == null ? '·' : v.toLocaleString() + ' ms');
export const usd = (v: number) => '$' + (v < 0.01 ? v.toFixed(4) : v.toFixed(2));
export const short = (sha: string) => sha.slice(0, 7);
export const pct = (v: number) => (v >= 0 ? '+' : '') + v.toFixed(1) + '%';
export function ago(iso: string) {
  const s = Math.max(0, (Date.now() - new Date(iso).getTime()) / 1000);
  if (s < 60) return Math.round(s) + 's ago';
  if (s < 3600) return Math.round(s / 60) + 'm ago';
  if (s < 86400) return Math.round(s / 3600) + 'h ago';
  return Math.round(s / 86400) + 'd ago';
}
