import assert from 'node:assert/strict';
import test from 'node:test';
import { handleClaims } from './issue-claims.mjs';

const user = { id: 1, login: 'Alice', type: 'User' };
const other = { id: 2, login: 'Bob', type: 'User' };
const repository = { owner: { login: 'org' }, name: 'repo', default_branch: 'main' };
const label = 'claimed by @alice';
const pr = { number: 99, user, base: { ref: 'main' } };

function fixture() {
  const issues = Array.from({ length: 10 }, (_, number) =>
    ({ number, state: 'open', labels: [], assignees: [] }));
  const comments = [];
  const api = {
    get: ({ issue_number }) => ({ data: issues[issue_number] }),
    addAssignees({ issue_number, assignees }) {
      assert.deepEqual(assignees, [user.login]);
      issues[issue_number].assignees.push(user);
      return { data: issues[issue_number] };
    },
    removeAssignees({ issue_number, assignees }) {
      const issue = issues[issue_number];
      issue.assignees = issue.assignees.filter(person => !assignees.includes(person.login));
    },
    getLabel() { throw Object.assign(new Error('Missing label'), { status: 404 }); },
    createLabel: ({ name }) => assert.equal(name, label),
    addLabels: ({ issue_number, labels }) => issues[issue_number].labels.push({ name: labels[0] }),
    removeLabel({ issue_number, name }) {
      const issue = issues[issue_number];
      issue.labels = issue.labels.filter(label => label.name !== name);
    },
    createComment: comment => comments.push(comment),
  };
  const github = {
    rest: { issues: api },
    paginate: {
      async *iterator(_, { state, assignee, labels }) {
        for (const issue of issues) {
          if (issue.state !== state) continue;
          if (assignee ? issue.assignees.some(a => a.login === assignee)
            : issue.labels.some(l => l.name === labels)) yield { data: [issue] };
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
  const command = (body, author = user) => run({ issue: issues[1], comment: { body, user: author } });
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
  assert.equal(issues[1].labels.length, 1);
  api.addAssignees = assign;
  await command('/claim');
  assert.deepEqual(issues[1].labels, []);
  assert.deepEqual(issues[1].assignees, [user]);
  await command('/unclaim');
  issues[3].labels.push({ name: label });
  await command('/claim');
  assert.match(comments.at(-1).body, /5 open issues/);
  assert.deepEqual(issues[1].assignees, []);
  issues[1].labels.push({ name: label });
  await command('/unclaim');
  assert.deepEqual(issues[1].labels, []);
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
