import assert from 'node:assert/strict';
import test from 'node:test';
import { handleClaims } from './issue-claims.mjs';

const user = { id: 1, login: 'Alice', type: 'User' };
const other = { id: 2, login: 'Bob', type: 'User' };
const repository = { owner: { login: 'org' }, name: 'repo', default_branch: 'main' };
const label = 'claimed';
const pr = { number: 99, user, base: { ref: 'main' } };

function fixture(claimant = user) {
  const issues = Array.from({ length: 10 }, (_, number) =>
    ({ number, state: 'open', labels: [], assignees: [] }));
  const comments = [];
  let nextCommentId = 1;
  const api = {
    get: ({ issue_number }) => ({ data: issues[issue_number] }),
    addAssignees({ issue_number, assignees }) {
      assert.deepEqual(assignees, [claimant.login]);
      issues[issue_number].assignees.push(claimant);
      return { data: issues[issue_number] };
    },
    removeAssignees({ issue_number, assignees }) {
      const issue = issues[issue_number];
      issue.assignees = issue.assignees.filter(person => !assignees.includes(person.login));
    },
    getLabel() { throw Object.assign(new Error('Missing label'), { status: 404 }); },
    createLabel: ({ name }) => assert.ok(['claimed', 'unclaimed'].includes(name)),
    addLabels: ({ issue_number, labels }) => issues[issue_number].labels.push({ name: labels[0] }),
    removeLabel({ issue_number, name }) {
      const issue = issues[issue_number];
      issue.labels = issue.labels.filter(label => label.name !== name);
    },
    listComments() {},
    createComment: comment => comments.push({ ...comment, user: { login: 'github-actions[bot]' }, id: nextCommentId++ }),
    deleteComment({ comment_id }) {
      const index = comments.findIndex(comment => comment.id === comment_id);
      assert.ok(index >= 0);
      comments.splice(index, 1);
    },
  };
  const github = {
    rest: { issues: api },
    paginate: {
      async *iterator(method, { state, assignee, labels, issue_number }) {
        if (method === api.listComments) {
          for (const comment of comments) {
            if (comment.issue_number === issue_number) yield { data: [comment] };
          }
          return;
        }
        for (const issue of issues) {
          if (issue.state !== state) continue;
          if (labels && !issue.labels.some(l => l.name === labels)) continue;
          if (assignee === 'none' ? issue.assignees.length : !issue.assignees.some(a => a.login === assignee)) continue;
          yield { data: [issue] };
        }
      },
    },
    graphql(_, { number, after }) {
      assert.equal(number, pr.number);
      const nodes = (after ? [2, 3, 4] : [1]).map(number =>
        ({ number, repository: { nameWithOwner: number === 2 ? 'org/other' : 'org/repo' } }));
      const pageInfo = { hasNextPage: !after, endCursor: 'next' };
      return { repository: { pullRequest: { state: 'OPEN', closingIssuesReferences: { nodes, pageInfo } } } };
    },
  };
  const run = event => handleClaims({ repository, ...event }, github);
  const command = (body, author = claimant) => run({ issue: issues[1], comment: { body, user: author } });
  return { issues, comments, api, command, run };
}

test('claim is idempotent and unclaim only removes the caller', async () => {
  const { command, issues } = fixture();
  await command('/claim\n');
  await command('/claim');
  await command('/unclaim', other);
  assert.deepEqual(issues[1].assignees, [user]);
  issues[1].assignees.push(other);
  await command('/unclaim');
  assert.deepEqual(issues[1].assignees, [other]);
  await command('/claim');
  assert.deepEqual(issues[1].assignees, [other]);
});

test('ignore bots, extra text, PR comments and closed issues', async () => {
  const { command, issues } = fixture();
  await command('/claim', { ...user, type: 'Bot' });
  await command('/claim @Bob');
  issues[1].pull_request = {};
  await command('/claim');
  delete issues[1].pull_request;
  issues[1].state = 'closed';
  await command('/claim');
  assert.deepEqual(issues[1].assignees, []);
});

test('PR author gets only available local issues, up to five across pages', async () => {
  const { run, issues, comments } = fixture();
  for (const issue of issues.slice(5)) issue.assignees.push(user);
  issues[5].pull_request = {};
  issues[6].state = 'closed';
  issues[7].labels.push({ name: label });
  await run({ pull_request: pr, sender: other });
  assert.deepEqual(issues[1].assignees, [user]);
  assert.deepEqual(issues[2].assignees, []);
  assert.deepEqual(issues[3].assignees, [user]);
  assert.deepEqual(issues[4].assignees, []);
  assert.equal(comments[0].issue_number, 99);
});

test('fallback reserves the fifth slot and can be upgraded or released', async () => {
  const { run, command, issues, api, comments } = fixture();
  for (const issue of issues.slice(6)) issue.assignees.push(user);
  const assign = api.addAssignees;
  api.addAssignees = () => ({ data: issues[1] });
  await run({ pull_request: pr });
  assert.deepEqual(issues[1].labels, [{ name: label }]);
  await command('/unclaim', other);
  assert.deepEqual(issues[1].labels, [{ name: label }]);
  assert.match(comments[0].body, /Claimed by @Alice/);
  assert.equal(comments[0].request.retries, 0);
  api.addAssignees = assign;
  await command('/claim');
  assert.deepEqual(issues[1].labels, [{ name: label }]);
  assert.ok(!comments.some(comment => comment.issue_number === 1));
  assert.deepEqual(issues[1].assignees, [user]);
  await command('/unclaim');
  assert.deepEqual(issues[1].labels, [{ name: 'unclaimed' }]);
  api.addAssignees = () => ({ data: issues[1] });
  await command('/claim');
  api.addAssignees = assign;
  await run({ pull_request: pr });
  assert.match(comments.at(-1).body, /5 open issues/);
  assert.deepEqual(issues[1].assignees, []);
  await command('/unclaim');
  assert.deepEqual(issues[1].labels, [{ name: 'unclaimed' }]);
  assert.ok(!comments.some(comment => comment.issue_number === 1));
});

test('a rejected assignment reserves the issue, while API outages fail the run', async () => {
  const { api, command, issues } = fixture();
  api.addAssignees = () => { throw Object.assign(new Error('Unavailable'), { status: 503 }); };
  await assert.rejects(command('/claim'), /Unavailable/);
  assert.deepEqual(issues[1].labels, []);
  api.addAssignees = () => { throw Object.assign(new Error('Invalid assignee'), { status: 422 }); };
  await command('/claim');
  assert.deepEqual(issues[1].labels, [{ name: label }]);
  await command('/claim', other);
  assert.deepEqual(issues[1].labels, [{ name: label }]);
});

test('open, assign and release keep one status label and preserve other labels', async () => {
  const { issues, run, command } = fixture();
  const issue = issues[1];
  issue.labels.push({ name: 'bug' });
  await run({ issue, action: 'opened' });
  await run({ issue, action: 'reopened' });
  assert.deepEqual(issue.labels, [{ name: 'bug' }, { name: 'unclaimed' }]);
  await command('/claim');
  assert.deepEqual(issue.labels, [{ name: 'bug' }, { name: 'claimed' }]);
  issue.assignees.push(other);
  await command('/unclaim');
  assert.deepEqual(issue.labels, [{ name: 'bug' }, { name: 'claimed' }]);
  issue.assignees = [];
  await run({ issue, action: 'unassigned' });
  assert.deepEqual(issue.labels, [{ name: 'bug' }, { name: 'unclaimed' }]);
  issue.assignees.push(other);
  await run({ issue, action: 'assigned' });
  assert.deepEqual(issue.labels, [{ name: 'bug' }, { name: 'claimed' }]);
});

test('copied comments cannot take over a reservation', async () => {
  const { issues, comments, command, api, run } = fixture();
  api.addAssignees = () => ({ data: issues[1] });
  await command('/claim');
  comments.push({ issue_number: 1, user: other, body: '<!-- lumen-claim:2 -->' });
  await command('/unclaim', other);
  assert.deepEqual(issues[1].labels, [{ name: label }]);
  await run({ issue: issues[1], action: 'reopened' });
  assert.deepEqual(issues[1].labels, [{ name: label }]);
  issues[1].assignees.push(other);
  await run({ issue: issues[1], action: 'assigned' });
  assert.deepEqual(comments.map(comment => comment.user), [other]);
  issues[1].assignees = [];
  await run({ issue: issues[1], action: 'unassigned' });
  assert.deepEqual(issues[1].labels, [{ name: 'unclaimed' }]);
});

test('another contributor’s reservation does not consume the fifth slot', async () => {
  const { issues, command, api } = fixture();
  for (const issue of issues.slice(6)) issue.assignees.push(user);
  issues[3].labels.push({ name: label });
  api.createComment({ issue_number: 3, body: '<!-- lumen-claim:2 -->' });
  await command('/claim');
  assert.deepEqual(issues[1].assignees, [user]);
});

test('ImLunaHey can claim beyond five by comment and PR without taking occupied issues', async () => {
  const owner = { ...user, id: 105922175, login: 'ImLunaHey' };
  const { command, run, issues, comments } = fixture(owner);
  for (const issue of issues.slice(5)) issue.assignees.push(owner);
  issues[3].assignees.push(other);
  await command('/claim');
  assert.deepEqual(issues[1].assignees, [owner]);
  await run({ pull_request: { ...pr, user: owner } });
  assert.deepEqual(issues[3].assignees, [other]);
  assert.deepEqual(issues[4].assignees, [owner]);
  assert.deepEqual(comments, []);
});

test('the same login on a different account does not bypass the limit', async () => {
  const renamed = { ...user, login: 'ImLunaHey' };
  const { command, issues, comments } = fixture(renamed);
  for (const issue of issues.slice(5)) issue.assignees.push(renamed);
  await command('/claim');
  assert.deepEqual(issues[1].assignees, []);
  assert.match(comments[0].body, /5 open issues/);
});
