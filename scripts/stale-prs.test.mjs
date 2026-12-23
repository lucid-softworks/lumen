import test from 'node:test';
import assert from 'node:assert/strict';
import { sweep } from './stale-prs.mjs';

const now = Date.parse('2026-01-03T00:00:00Z');
const old = '2026-01-01T00:00:00Z';
const recent = '2026-01-01T00:00:01Z';
const failed = { conclusion: 'failure', completed_at: old };

function fixture() {
  const pr = { number: 1, state: 'open', updated_at: old, labels: [], head: { sha: 'abc' } };
  const data = { prs: [pr], runs: [failed], statuses: [], comments: [] };
  const writes = [];
  const github = {
    paginate: async (key, params) => {
      if (key === 'runs' || key === 'statuses') assert.equal(params.ref, pr.head.sha);
      return data[key];
    },
    rest: {
      pulls: { list: 'prs', get: async () => ({ data: pr }) },
      checks: { listForRef: 'runs' },
      repos: { listCommitStatusesForRef: 'statuses' },
      issues: {
        listComments: 'comments',
        getLabel: async () => ({}),
        addLabels: async ({ labels }) => {
          writes.push(labels);
          pr.labels = labels.map(name => ({ name }));
        },
        createComment: async ({ body }) => {
          writes.push('comment');
          pr.updated_at = '2026-01-03T00:00:00Z';
          data.comments.push({ user: { login: 'github-actions[bot]' }, body, created_at: pr.updated_at });
        },
        removeLabel: async ({ name }) => {
          writes.push('remove ' + name);
          pr.labels = [];
        },
      },
    },
  };
  return { pr, data, writes, github, run: () => sweep(github, {}, now) };
}

test('marks once at 48 hours and ignores its own notice', async () => {
  const { run, writes } = fixture();
  await run();
  await run();
  assert.deepEqual(writes, [['stale'], 'comment']);
});

test('leaves recent, green and untested PRs alone', async () => {
  const { run, pr, data, writes } = fixture();
  pr.updated_at = recent;
  await run();
  pr.updated_at = old;
  data.runs = [{ ...failed, completed_at: recent }];
  await run();
  data.runs = ['success', 'neutral', 'skipped'].map(conclusion => ({ conclusion, completed_at: old }));
  await run();
  data.runs = [];
  await run();
  data.statuses = ['success', 'failure'].map(state => ({ context: 'build', state, updated_at: old }));
  await run();
  assert.deepEqual(writes, []);
});

test('includes stuck checks and failing commit statuses', async () => {
  for (const ci of [
    { runs: [{ started_at: old, conclusion: null }] },
    { runs: [], statuses: [{ context: 'build', state: 'error', updated_at: old }] },
  ]) {
    const { run, data, writes } = fixture();
    Object.assign(data, ci);
    await run();
    assert.deepEqual(writes, [['stale'], 'comment']);
  }
});

test('clears stale after PR activity, a push, a rerun or recovery', async () => {
  for (const change of [
    ({ pr }) => { pr.updated_at = '2026-01-03T00:01:00Z'; },
    ({ pr }) => { pr.head.sha = 'def'; },
    ({ data }) => { data.runs = [{ ...failed, completed_at: recent }]; },
    ({ data }) => { data.runs = [{ conclusion: 'success', completed_at: old }]; },
  ]) {
    const f = fixture();
    await f.run();
    change(f);
    await f.run();
    assert.deepEqual(f.writes, [['stale'], 'comment', 'remove stale']);
  }
});

test('skips a PR pushed to during the sweep', async () => {
  const { run, pr, github, writes } = fixture();
  github.rest.pulls.get = async () => ({ data: { ...pr, head: { sha: 'def' } } });
  await run();
  assert.deepEqual(writes, []);
});

test('creates the repository label on first use', async () => {
  const { github, run, writes } = fixture();
  github.rest.issues.getLabel = async () => { throw Object.assign(new Error(), { status: 404 }); };
  github.rest.issues.createLabel = async ({ name }) => writes.push('create ' + name);
  await run();
  assert.deepEqual(writes, ['create stale', ['stale'], 'comment']);
});
