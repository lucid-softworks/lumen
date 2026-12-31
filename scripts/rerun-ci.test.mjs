import assert from 'node:assert/strict';
import test from 'node:test';
import { retry } from './rerun-ci.mjs';

const head = { sha: 'abc', ref: 'fix/arm', repo: { id: 8, fork: true, owner: { login: 'dev' } } };
const pr = {
  number: 301, state: 'open', user: { id: 1 }, base: { ref: 'main' }, head,
  created_at: '2026-12-21T16:00:49Z',
};
const run = {
  id: 10, event: 'pull_request', path: '.github/workflows/jit.yml',
  head_sha: head.sha, head_branch: head.ref, head_repository: { id: 8 },
  created_at: '2026-12-21T16:00:54Z', pull_requests: [{ number: 301 }],
  status: 'completed', conclusion: 'failure', run_attempt: 1,
};
const job = { run_id: 10, run_attempt: 1, status: 'completed', conclusion: 'failure' };

async function simulate({
  body = '/rerun-ci 42', user = 1, permission = 'read', runs = [run],
  selected = job, pulls = [pr], current = pr, issue = { ...pr, pull_request: {} },
} = {}) {
  const writes = [];
  let first = true;
  const comment = { id: 99, body, user: { id: user, login: 'dev', type: 'User' } };
  await retry({ issue, comment }, async (path, method, data) => {
    if (method === 'POST') {
      writes.push(data?.content ?? path);
      return;
    }
    switch (path) {
      case 'pulls/301':
        if (!first) return current;
        first = false;
        return pr;
      case 'collaborators/dev/permission': return { permission };
      case 'actions/runs?event=pull_request&head_sha=abc&per_page=100&page=1':
        return { workflow_runs: runs };
      case 'actions/jobs/42': return selected;
      case 'pulls?state=all&head=dev%3Afix%2Farm&per_page=2': return pulls;
      default: assert.fail(path);
    }
  });
  return writes;
}

test('a fork author can retry a single failed job on an unambiguous PR', async () => {
  assert.deepEqual(await simulate({ runs: [{ ...run, pull_requests: [] }] }),
    ['actions/jobs/42/rerun', '+1']);
});

test('reject other PRs, ambiguous forks and mismatched jobs even for writers', async () => {
  for (const options of [
    { runs: [{ ...run, pull_requests: [{ number: 302 }] }] },
    { runs: [{ ...run, pull_requests: [pr, { number: 302 }] }] },
    { runs: [{ ...run, pull_requests: [] }], pulls: [pr, { number: 302, state: 'closed' }] },
    { runs: [{ ...run, pull_requests: [] }], pulls: [{ number: 302 }] },
    { selected: { ...job, run_id: 11 } },
    { selected: { ...job, run_attempt: 2 } },
    { selected: { ...job, conclusion: 'success' } },
    { current: { ...pr, head: { ...head, sha: 'new' } } },
    { current: { ...pr, state: 'closed' } },
  ]) {
    assert.deepEqual(await simulate({ ...options, permission: 'write' }), ['-1']);
  }
});

test('bare command retries only eligible workflows on this PR and current head', async () => {
  const body = '/rerun-ci';
  for (const override of [
    { head_sha: 'old' }, { head_branch: 'other' }, { head_repository: { id: 9 } },
    { created_at: '2026-12-20T00:00:00Z' }, { event: 'push' }, { status: 'in_progress' },
    { path: '.github/workflows/release.yml' }, { pull_requests: [{ number: 302 }] },
  ]) {
    assert.deepEqual(await simulate({ body, runs: [{ ...run, ...override }] }), ['-1']);
  }
  const newer = { ...run, id: 11, conclusion: 'success' };
  const other = { ...run, id: 12, path: '.github/workflows/workspace.yml' };
  assert.deepEqual(await simulate({ body, runs: [newer, run, other] }),
    ['actions/runs/12/rerun-failed-jobs', '+1']);
});

test('only writers can retry a second time', async () => {
  const options = { runs: [{ ...run, run_attempt: 2 }], selected: { ...job, run_attempt: 2 } };
  assert.deepEqual(await simulate(options), ['-1']);
  assert.deepEqual(await simulate({ ...options, user: 2, permission: 'write' }),
    ['actions/jobs/42/rerun', '+1']);
});

test('ignore unrelated users, issues and malformed commands', async () => {
  assert.deepEqual(await simulate({ user: 2 }), []);
  assert.deepEqual(await simulate({ issue: pr }), []);
  for (const body of ['/rerun-ci 42 extra', '/rerun-ci\n42', '/rerun-ci ../other', '/rerun-ci-all']) {
    assert.deepEqual(await simulate({ body }), []);
  }
});
