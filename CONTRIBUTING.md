# Contributing to Lumen

## Code authorship

Lumen accepts only LLM-generated changes. We do not accept human-written code, including tests. Using an LLM to review human-written code does not meet this requirement.

Before submitting, review the generated diff and run the relevant tests. You are responsible for the behavior of the code you submit.

## Opening a pull request

1. Use a [Conventional Commits](https://www.conventionalcommits.org/) title, such as `fix(web): preserve the view offset`.
2. Check the authorship box in the **Disclosure** section of the [PR template](.github/pull_request_template.md). If you opened the PR without the template, add this section when the statement is true.

   ```markdown
   ## Disclosure

   - [x] I confirm that an LLM generated this change, including all code and tests.

   **Model used:** Unknown
   ```

   Ask the LLM to fill in **Model used** with its model name and version if available. List each model if you used several. Use `Unknown` instead of guessing. This field is optional.

3. Summarize the change, list the commands you ran and their results, and describe any remaining risks. Include before and after screenshots for UI changes.

The **Confirm LLM authorship** check fails if the box is missing, unchecked or outside the Disclosure section. Editing the description reruns the check. Recheck the statement after adding commits.

## Development

Follow the [development guide](docs/development.md) to build and test Lumen. Implement features without adding external dependencies. CI checks Cargo and npm manifests and lockfiles for new packages, including transitive dependencies.
