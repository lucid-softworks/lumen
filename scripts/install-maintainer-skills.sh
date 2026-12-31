#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
skill=lumen-pr-sweep
source_dir=.github/maintainer-skills/$skill
dest=.agents/skills/$skill
target=../../$source_dir

if ! push_access=$(gh api --hostname github.com repos/lucid-softworks/lumen --jq '.permissions.push') || [[ $push_access != true ]]; then
    echo "Sign in with gh using an account with write access to lucid-softworks/lumen." >&2
    exit 1
fi

if [[ ! -f $source_dir/SKILL.md || -L .agents || -L .agents/skills ]]; then
    echo "Expected a skill source and local .agents/skills directories." >&2
    exit 1
fi
if [[ -e $dest || -L $dest ]]; then
    if [[ ! -L $dest || $(readlink "$dest") != "$target" ]]; then
        echo "Refusing to overwrite $dest." >&2
        exit 1
    fi
fi

# Linked worktrees use a shared Git directory. A trailing slash won't match a symlink.
exclude=$(git rev-parse --git-path info/exclude)
mkdir -p "$(dirname "$exclude")"
if ! grep -Fxq "/$dest" "$exclude" 2>/dev/null; then
    printf '\n/%s\n' "$dest" >> "$exclude"
fi
if ! git check-ignore -q "$dest"; then
    echo "Cannot exclude $dest from Git. Check tracked files and ignore rules." >&2
    exit 1
fi

mkdir -p .agents/skills
if [[ ! -L $dest ]]; then
    ln -s "$target" "$dest"
fi
echo 'Installed $lumen-pr-sweep for this checkout. Try "$lumen-pr-sweep dry run" in a new Codex session.'
