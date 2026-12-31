import { readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

const workflows = new Set(['jit', 'workspace', 'windows-runtime', 'scripts', 'dependencies']
  .map(name => `.github/workflows/${name}.yml`));
const retryable = new Set(['failure', 'timed_out', 'cancelled']);

// Fork runs can have an empty pull_requests array. A branch may have been
// used for multiple PRs, including closed ones. Fail closed on any ambiguity.
async function uniqueSource(pr, api) {
  const head = encodeURIComponent(`${pr.head.repo.owner.login}:${pr.head.ref}`);
  const pulls = await api(`pulls?state=all&head=${head}&per_page=2`);
  return pulls.length === 1 && pulls[0].number === pr.number;
}

function matchesHead(run, pr) {
  return run.event === 'pull_request' && workflows.has(run.path) &&
    run.head_sha === pr.head.sha && run.head_branch === pr.head.ref &&
    run.head_repository?.id === pr.head.repo.id && run.created_at >= pr.created_at;
}

export async function retry({ issue, comment }, api) {
  const command = /^\/rerun-ci(?: ([1-9]\d{0,19}))?$/.exec(comment.body.trimEnd());
  if (!issue.pull_request || issue.state !== 'open' || comment.user.type !== 'User' || !command) return;

  const pr = await api(`pulls/${issue.number}`);
  if (pr.state !== 'open' || !pr.head.repo || pr.base.ref !== 'main') return;

  const { permission } = await api(`collaborators/${encodeURIComponent(comment.user.login)}/permission`);
  const writer = ['admin', 'write', 'maintain'].includes(permission);
  if (!writer && comment.user.id !== pr.user.id) return;

  // Keep only the newest run per workflow, even if it succeeded or is still running.
  const latest = new Map();
  for (let page = 1; page <= 10; page++) {
    const { workflow_runs: runs } = await api(
      `actions/runs?event=pull_request&head_sha=${pr.head.sha}&per_page=100&page=${page}`);
    for (const run of runs) {
      if (!matchesHead(run, pr)) continue;
      if (run.pull_requests.length &&
          (run.pull_requests.length !== 1 || run.pull_requests[0].number !== pr.number)) continue;
      const previous = latest.get(run.path);
      if (!previous || run.id > previous.id) latest.set(run.path, run);
    }
    if (runs.length < 100) break;
  }

  const jobId = command[1];
  const job = jobId && await api(`actions/jobs/${jobId}`);
  let unique;
  let count = 0;
  for (const run of latest.values()) {
    if (run.status !== 'completed' || !retryable.has(run.conclusion)) continue;
    if (!writer && run.run_attempt !== 1) continue;
    if (jobId && (job?.run_id !== run.id || job.run_attempt !== run.run_attempt ||
        job.status !== 'completed' || !retryable.has(job.conclusion))) continue;

    if (!run.pull_requests.length) {
      if (!pr.head.repo.fork) continue;
      unique ??= await uniqueSource(pr, api);
      if (!unique) continue;
    }

    // A push or close while resolving the command invalidates the request.
    const current = await api(`pulls/${issue.number}`);
    if (current.state !== 'open' || !current.head.repo || current.base.ref !== 'main' ||
        !matchesHead(run, current)) break;

    const path = jobId ? `actions/jobs/${jobId}/rerun` : `actions/runs/${run.id}/rerun-failed-jobs`;
    await api(path, 'POST');
    count++;
  }
  await api(`issues/comments/${comment.id}/reactions`, 'POST', { content: count ? '+1' : '-1' });
}

async function github(path, method = 'GET', body) {
  const url = `${process.env.GITHUB_API_URL}/repos/${process.env.GITHUB_REPOSITORY}/${path}`;
  const response = await fetch(url, {
    method,
    headers: {
      Authorization: `Bearer ${process.env.GH_TOKEN}`,
      'Content-Type': 'application/json',
    },
    body: JSON.stringify(body),
  });
  if (!response.ok) throw new Error(`${method} ${path} returned ${response.status}`);
  if (method === 'GET') return response.json();
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  await retry(JSON.parse(readFileSync(process.env.GITHUB_EVENT_PATH)), github);
}
