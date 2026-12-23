const limit = 5;
const prefix = 'claimed by @';

async function* closingIssues(github, repo, number) {
  // Let GitHub interpret closing keywords and ignore unrelated mentions.
  let after = null;
  do {
    const { repository } = await github.graphql(`
      query($owner: String!, $repo: String!, $number: Int!, $after: String) {
        repository(owner: $owner, name: $repo) {
          pullRequest(number: $number) {
            state
            closingIssuesReferences(first: 100, after: $after) {
              nodes { number repository { nameWithOwner } }
              pageInfo { hasNextPage endCursor }
            }
          }
        }
      }`, { ...repo, number, after });
    const pr = repository.pullRequest;
    if (pr.state !== 'OPEN') return;
    const { nodes, pageInfo } = pr.closingIssuesReferences;
    for (const issue of nodes) {
      if (issue.repository.nameWithOwner === `${repo.owner}/${repo.repo}`) yield issue.number;
    }
    after = pageInfo.hasNextPage ? pageInfo.endCursor : null;
  } while (after);
}

async function openClaims(github, repo, login, label) {
  const numbers = new Set();
  for (const filter of [{ assignee: login }, { labels: label }]) {
    const pages = github.paginate.iterator(github.rest.issues.listForRepo, {
      ...repo, ...filter, state: 'open', per_page: 100,
    });
    for await (const { data } of pages) {
      for (const issue of data) {
        if (!issue.pull_request) numbers.add(issue.number);
        if (numbers.size >= limit) return numbers.size;
      }
    }
  }
  return numbers.size;
}

export async function handleClaims({ repository, issue, comment, pull_request: pr }, github) {
  const command = comment?.body.trimEnd();
  if (pr) {
    if (pr.base.ref !== repository.default_branch) return;
  } else if (issue.pull_request || !['/claim', '/unclaim'].includes(command)) return;

  const user = (pr ?? comment).user;
  if (user.type !== 'User') return;
  const repo = { owner: repository.owner.login, repo: repository.name };
  const api = github.rest.issues;
  const label = prefix + user.login.toLowerCase();
  const assigned = issue => issue.assignees.some(person => person.id === user.id);
  const targets = pr ? closingIssues(github, repo, pr.number) : [issue.number];
  let count;
  for await (const number of targets) {
    const target = { ...repo, issue_number: number };
    const { data: current } = await api.get(target);
    if (current.pull_request || current.state !== 'open') continue;
    const claims = current.labels.map(({ name }) => name.toLowerCase())
      .filter(name => name.startsWith(prefix));
    const mine = claims.includes(label);
    if (command === '/unclaim') {
      if (assigned(current)) await api.removeAssignees({ ...target, assignees: [user.login] });
      if (mine) await api.removeLabel({ ...target, name: label });
      return;
    }

    if (assigned(current) || (mine && pr)) continue;
    if (current.assignees.length || claims.some(name => name !== label)) {
      if (!pr) await api.createComment({ ...target, body: 'This issue is already claimed.' });
      continue;
    }
    if (!mine) {
      count ??= await openClaims(github, repo, user.login, label);
      if (count >= limit) {
        await api.createComment({
          ...repo, issue_number: pr?.number ?? number,
          body: `@${user.login}, you've reached the limit of ${limit} open issues. Use \`/unclaim\` on one before claiming more.`,
        });
        return;
      }
    }

    // Outside contributors may need to comment on the issue before GitHub
    // accepts the assignment. Keep their place until they can run /claim.
    let updated;
    try {
      ({ data: updated } = await api.addAssignees({ ...target, assignees: [user.login] }));
    } catch (error) {
      if (error.status !== 422) throw error;
    }
    if (updated && assigned(updated)) {
      if (mine) await api.removeLabel({ ...target, name: label });
    } else if (!mine) {
      try {
        await api.getLabel({ ...repo, name: label });
      } catch (error) {
        if (error.status !== 404) throw error;
        await api.createLabel({ ...repo, name: label, color: 'c5def5' });
      }
      await api.addLabels({ ...target, labels: [label] });
      await api.createComment({
        ...target,
        body: `Claimed by @${user.login}. GitHub couldn't assign you yet. Comment \`/claim\` here to retry the assignment.`,
      });
    }
    if (!mine) count++;
  }
}
