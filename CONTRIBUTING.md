# Contributing to Lumen

## Code authorship

Lumen accepts only LLM-generated changes. We do not accept human-written code, including tests. Using an LLM to review human-written code does not meet this requirement.

Before submitting, review the generated diff and run the relevant tests. You are responsible for the behavior of the code you submit.

## Opening an issue

Search for duplicates first. If an issue already covers the problem, add any new evidence there. Otherwise, [choose an issue form](https://github.com/lucid-softworks/lumen/issues/new/choose) and link related issues or pull requests.

- **Bug report** — Include the environment, reproduction steps, observed behavior and expected behavior. Run the reproduction before claiming you confirmed the bug. If you couldn't verify it, say what remains untested.
- **Enhancement request** — Describe the current limitation and proposed improvement. Examples are optional. Back performance claims with the benchmark command, environment and measured timings.

Keep reports concise. Separate observations from suspected causes and omit generated boilerplate. For suspected vulnerabilities, follow the [security policy](SECURITY.md).

### Filing through the CLI or API

If you or an LLM agent file an issue without using the web form, follow the headings in the [bug report](.github/ISSUE_TEMPLATE/bug.yml) or [enhancement request](.github/ISSUE_TEMPLATE/enhancement.yml). Apply `help wanted` and either `bug` or `enhancement` if your account has permission. Otherwise, leave labeling to maintainers.

## Claiming an issue

New issues start with the `unclaimed` label. Post `/claim` as the entire comment on an open, unassigned issue. The label changes to `claimed` while someone holds the issue. Use `/unclaim` to release it. You can hold up to five open issues in this repository, including issues assigned by maintainers. Closing an issue frees a slot. The claim workflow exempts @ImLunaHey from this limit.

If you open a PR against the default branch with a closing link such as `Fixes #123`, the workflow tries to claim that issue for you. It leaves existing claims alone. If GitHub can't assign you yet, the bot reserves the issue and names you in a comment. Comment `/claim` on the issue to retry assignment or `/unclaim` to release it.

## Opening a pull request

1. Use a [Conventional Commits](https://www.conventionalcommits.org/) title, such as `fix(web): preserve the view offset`.
2. Check the authorship box in the **Disclosure** section of the [PR template](.github/pull_request_template.md). If you opened the PR without the template, add this section when the statement is true.

   ```markdown
   ## Disclosure

   - [x] I confirm that an LLM generated this change, including all code and tests.

   **Model used:** <!-- Enter the model name here. -->
   ```

   **Model used** is required. Ask the LLM to identify itself or check your session history. Include the version when available. If you used several models, list them on the same line. Do not guess or use placeholders such as `Unknown`, `N/A` or `Unspecified`.

3. Summarize the change, list the commands you ran and their results, and describe any remaining risks. Include before and after screenshots for UI changes.
4. Link an issue for each follow-up under **Risks and follow-ups**, including bugs you discovered but left outside the PR. Search for an existing issue first. If none exists, open one with enough context for someone else to pick up the work after the PR merges.

The **Confirm LLM authorship** check requires both the checked box and the model name in the same Disclosure section. Editing the description reruns the check. Update the disclosure if you use another model for later commits.

## Retrying CI

If a check looks flaky, post a new comment on the open PR targeting `main`. Put the command on its own, with no other text.

- `/rerun-ci 156911847229` retries one unsuccessful job and its dependent jobs. Replace the number with the ID after `/job/` in the check's GitHub Actions URL.
- `/rerun-ci` asks GitHub to rerun failed jobs and their dependents in the latest unsuccessful JIT, workspace, Windows runtime, scripts and dependency runs.

PR authors get one retry per workflow run, even when targeting a single job. People with write access can retry again. A 👍 means GitHub accepted a retry. A 👎 means no eligible job matched.

Only completed runs for the current commit on the PR where you comment qualify. If GitHub omits the PR number for a fork, the source branch must uniquely identify this PR across open and closed PRs. Ask a maintainer for help if you reused a branch.

## Development

Follow the [development guide](docs/development.md) to build and test Lumen. Implement features without adding external dependencies. Cargo Git dependencies from `https://github.com/lucid-softworks/<repo>` count as first-party. CI checks Cargo and npm manifests and lockfiles for new packages, including transitive dependencies.

Node.js 26 is the reference for Node.js compatibility. Compare your change with it and give the exact version in the PR. See [Node.js reference version](docs/development.md#nodejs-reference-version).

## Maintainer setup

If you maintain Lumen, install the optional [PR sweep skill](.github/maintainer-skills/lumen-pr-sweep/SKILL.md) from a trusted checkout of `main`. Sign in to GitHub CLI with an account that has write access to `lucid-softworks/lumen`, then run this command from the repository root in Bash.

```sh
./scripts/install-maintainer-skills.sh
```

The installer links the skill into this checkout's `.agents/skills/` and excludes the link locally from Git. The skill is public. Cloning Lumen alone leaves it inactive. The link follows branch changes and updates with Git pulls, so use a separate worktree for untrusted PR branches.

Start a new Codex session in this checkout and explicitly invoke one of these commands.

- `$lumen-pr-sweep dry run` previews decisions without posting reviews or merging.
- `$lumen-pr-sweep` reviews open PRs oldest first, skips drafts and releases, requests changes where needed, and approves and squash-merges eligible PRs once CI passes. It acts as your authenticated account. Run it again to pick up new submissions and fixes without repeating outstanding requests.

To uninstall, remove the local link with `unlink .agents/skills/lumen-pr-sweep`.
