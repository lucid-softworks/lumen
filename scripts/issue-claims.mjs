const limit = 5;
const exemptUserId = 105922175; // ImLunaHey. GitHub IDs survive account renames.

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

// Only an Actions comment can reserve an issue. IDs survive login changes.
async function reservation(github, repo, issue) {
  if (!issue.labels.some(label => label.name === 'claimed')) return;
  const pages = github.paginate.iterator(github.rest.issues.listComments, {
    ...repo, issue_number: issue.number, per_page: 100,
  });
  let latest;
  for await (const { data } of pages) {
    for (const comment of data) {
      if (comment.user?.login !== 'github-actions[bot]') continue;
      const match = /^<!-- lumen-claim:(\d+) -->/.exec(comment.body);
      if (match) latest = { owner: Number(match[1]), id: comment.id };
    }
  }
  return latest;
}

async function openClaims(github, repo, user) {
  const numbers = new Set();
  for (const filter of [{ assignee: user.login }, { labels: 'claimed', assignee: 'none' }]) {
    const pages = github.paginate.iterator(github.rest.issues.listForRepo, {
      ...repo, ...filter, state: 'open', per_page: 100,
    });
    for await (const { data } of pages) {
      for (const issue of data) {
        if (issue.pull_request) continue;
        if (filter.labels && (await reservation(github, repo, issue))?.owner !== user.id) continue;
        numbers.add(issue.number);
        if (numbers.size >= limit) return numbers.size;
      }
    }
  }
  return numbers.size;
}

async function syncLabels(api, repo, issue, claimed) {
  const target = { ...repo, issue_number: issue.number };
  const name = claimed ? 'claimed' : 'unclaimed';
  const old = claimed ? 'unclaimed' : 'claimed';
  const labels = issue.labels.map(label => label.name);
  if (!labels.includes(name)) {
    try {
      await api.getLabel({ ...repo, name });
    } catch (error) {
      if (error.status !== 404) throw error;
      await api.createLabel({ ...repo, name, color: claimed ? 'c5def5' : 'c2e0c6' });
    }
    await api.addLabels({ ...target, labels: [name] });
  }
  if (labels.includes(old)) await api.removeLabel({ ...target, name: old });
}

export async function handleClaims({ repository, issue, comment, pull_request: pr }, github) {
  const command = comment?.body.trimEnd();
  if (pr && pr.base.ref !== repository.default_branch) return;
  if (issue?.pull_request || (comment && !['/claim', '/unclaim'].includes(command))) return;
  const user = (pr ?? comment)?.user;
  if (user && user.type !== 'User') return;
  const repo = { owner: repository.owner.login, repo: repository.name };
  const api = github.rest.issues;
  // Replaying a successful POST after a lost response can duplicate a reservation.
  const postComment = params => api.createComment({ ...params, request: { retries: 0 } });
  const targets = pr ? closingIssues(github, repo, pr.number) : [issue.number];
  let count;
  for await (const number of targets) {
    const target = { ...repo, issue_number: number };
    const { data: current } = await api.get(target);
    if (current.pull_request || current.state !== 'open') continue;
    const held = await reservation(github, repo, current);
    const clear = () => api.deleteComment({ ...repo, comment_id: held.id });
    const taken = current.assignees.length > 0;
    if (!user) {
      // A manual assignment supersedes a temporary reservation.
      if (taken && held) await clear();
      await syncLabels(api, repo, current, taken || !!held);
      return;
    }

    const assigned = current.assignees.some(person => person.id === user.id);
    const mine = held?.owner === user.id;
    if (command === '/unclaim') {
      if (!assigned && !mine) return;
      if (assigned) await api.removeAssignees({ ...target, assignees: [user.login] });
      if (mine) await clear();
      const { data: updated } = await api.get(target);
      await syncLabels(api, repo, updated, updated.assignees.length > 0 || (held && !mine));
      return;
    }

    if (assigned || (mine && pr)) continue;
    if (taken || (held && !mine)) {
      if (!pr) await postComment({ ...target, body: 'This issue is already claimed.' });
      continue;
    }
    const countsTowardLimit = !mine && user.id !== exemptUserId;
    if (countsTowardLimit) {
      count ??= await openClaims(github, repo, user);
      if (count >= limit) {
        await postComment({
          ...repo, issue_number: pr?.number ?? number,
          body: `@${user.login}, you've reached the limit of ${limit} open issues. Use \`/unclaim\` on one before claiming more.`,
        });
        return;
      }
    }

    // GitHub may silently omit an outside contributor from the response.
    let updated;
    try {
      ({ data: updated } = await api.addAssignees({ ...target, assignees: [user.login] }));
    } catch (error) {
      if (error.status !== 422) throw error;
    }
    if (updated?.assignees.some(person => person.id === user.id)) {
      if (mine) await clear();
    } else if (!mine) {
      await postComment({
        ...target,
        body: `<!-- lumen-claim:${user.id} -->\nClaimed by @${user.login}. Comment \`/claim\` here to retry assignment or \`/unclaim\` to release the issue.`,
      });
    }
    await syncLabels(api, repo, current, true);
    if (countsTowardLimit) count++;
  }
}
