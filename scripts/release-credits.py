"""Add inline credits to the Markdown emitted by release-notes.sh."""

import functools
import json
import os
import re
import subprocess
import sys


@functools.cache
def pr_author(repo, number):
    # Look up only the final squash PR. Earlier references can be issues.
    data = subprocess.check_output(
        ["gh", "api", f"repos/{repo}/pulls/{number}", "--jq",
         "{merged, user: (.user | {type, login})}"],
        text=True,
    )
    pr = json.loads(data)
    if pr["merged"] and pr["user"]["type"] == "User":
        return pr["user"]["login"]
    return None


def protect_mentions(line):
    # GitHub counts bare @names (including CSS at-rules) as release credits.
    # Keep existing code spans, link destinations and email addresses intact.
    return re.sub(
        r"(`+[^`\n]+`+|\]\([^\n)]*\)|https?://\S+)|(?<![\w`])@[a-zA-Z0-9][\w-]*",
        lambda m: m[1] or f"`{m[0]}`",
        line,
    )


def render(notes, repo):
    link = re.compile(r" \(\[#([0-9]+)\]\(https://github\.com/" + re.escape(repo) + r"/pull/\1\)\)$")
    for line in notes:
        line = protect_mentions(line)
        match = link.search(line) if line.startswith("- ") else None
        if match:
            author = pr_author(repo, match[1])
            if author:
                line = line[:match.start()] + f" by @{author}" + line[match.start():]
        yield line


if __name__ == "__main__":
    sys.stdout.writelines(render(sys.stdin, os.environ["GITHUB_REPOSITORY"]))
