"""Compare the scheduled checkout to the most recent Pages deployment."""
import hashlib
import json
import os
import subprocess


def api(path):
    return json.loads(subprocess.check_output(["gh", "api", "repos/{owner}/{repo}/" + path]))


def inputs(sha):
    # Each top-level tree SHA covers its entire subtree, including modes and deletions.
    # Default new paths to build inputs. No changed-file pagination or diff limits.
    tree = api(f"git/trees/{sha}")
    if tree["truncated"]:
        raise RuntimeError("Incomplete Pages input tree")
    return {entry["path"]: (entry["mode"], entry["sha"]) for entry in tree["tree"]
            if entry["path"] not in {"docs", "reports", "CONTRIBUTING.md", "SECURITY.md"}}


def plan(sha, event):
    if event == "workflow_dispatch":
        return True, ""
    current = inputs(sha)
    deployments = api("deployments?environment=github-pages&per_page=1")
    if deployments:
        latest = deployments[0]
        statuses = api(f"deployments/{latest['id']}/statuses?per_page=1")
        if statuses and statuses[0]["state"] == "success":
            if latest["sha"] == sha or inputs(latest["sha"]) == current:
                return False, ""

    # Static edits still need a new stamp and deployment, but can reuse the bundle.
    current.pop("site", None)
    key = hashlib.sha256(json.dumps(current, sort_keys=True).encode()).hexdigest()
    return True, key


if __name__ == "__main__":
    build, key = plan(os.environ["GITHUB_SHA"], os.environ["GITHUB_EVENT_NAME"])
    print(f"build={str(build).lower()}")
    print(f"bundle={key}")
