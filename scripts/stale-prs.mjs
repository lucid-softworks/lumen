const label = 'stale';
const green = new Set(['success', 'neutral', 'skipped']);
const delay = 48 * 60 * 60 * 1000;

async function staleCI(github, repo, ref, cutoff) {
  const params = { ...repo, ref, per_page: 100 };
  const runs = await github.paginate(github.rest.checks.listForRef, { ...params, filter: 'latest' });
  const statuses = await github.paginate(github.rest.repos.listCommitStatusesForRef, params);
  // Commit statuses are newest first and include superseded results.
  const latest = new Map();
  for (const status of statuses) {
    if (!latest.has(status.context)) latest.set(status.context, status);
  }

  let unhealthy = false;
  for (const run of runs) {
    if ((run.completed_at ?? run.started_at) > cutoff) return false;
    if (!green.has(run.conclusion)) unhealthy = true;
  }
  for (const status of latest.values()) {
    if (status.updated_at > cutoff) return false;
    if (status.state !== 'success') unhealthy = true;
  }
  return unhealthy;
}

async function reconcile(github, repo, pr, cutoff) {
  const marked = pr.labels.some(item => item.name === label);
  if (!marked && pr.updated_at > cutoff) return;

  const { issues, pulls } = github.rest;
  const issue = { ...repo, issue_number: pr.number };
  const marker = `<!-- stale-pr ${pr.head.sha} -->`;
  let active = false;
  if (marked) {
    // The notice is our last write. A later PR update, even without a
    // comment, means the notice no longer matches the latest activity.
    const since = new Date(Date.parse(pr.updated_at) - 1000).toISOString();
    const comments = await github.paginate(issues.listComments, { ...issue, since, per_page: 100 });
    active = !comments.some(c => c.user?.login === 'github-actions[bot]' &&
      c.body?.startsWith(marker) && c.created_at === pr.updated_at) || comments.length > 1;
  }
  const stale = !active && await staleCI(github, repo, pr.head.sha, cutoff);
  if (marked === stale) return;

  if (marked) {
    await issues.removeLabel({ ...issue, name: label });
    return;
  }

  // Recheck after fetching CI in case the PR changed during the sweep.
  const { data: current } = await pulls.get({ ...repo, pull_number: pr.number });
  if (current.state !== 'open' || current.head.sha !== pr.head.sha ||
      current.updated_at !== pr.updated_at || current.labels.some(item => item.name === label)) return;

  try {
    await issues.getLabel({ ...repo, name: label });
  } catch (error) {
    if (error.status !== 404) throw error;
    await issues.createLabel({ ...repo, name: label, color: 'ededed' });
  }
  await issues.addLabels({ ...issue, labels: [label] });
  await issues.createComment({
    ...issue,
    body: `${marker}
This PR has been quiet for 48 hours and some checks are still failing or pending. I've marked it as \`stale\`.

If you're still working on this, please push a fix or leave an update. If you're blocked, let us know where you need help. New activity or a CI update will clear the label on the next hourly check. This workflow won't close the PR.`,
  });
}

export async function sweep(github, repo, now = Date.now()) {
  const cutoff = new Date(now - delay).toISOString().replace(/\.\d{3}Z$/, 'Z');
  const prs = await github.paginate(github.rest.pulls.list, { ...repo, state: 'open', per_page: 100 });
  const errors = [];
  for (const pr of prs) {
    try {
      await reconcile(github, repo, pr, cutoff);
    } catch (error) {
      errors.push(new Error(`PR #${pr.number}: ${error.message}`, { cause: error }));
    }
  }
  if (errors.length) throw new AggregateError(errors, errors.map(e => e.message).join('\n'));
}
