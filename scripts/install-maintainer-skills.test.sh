#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
repo=$tmp/lumen
git init -q "$repo"
mkdir -p "$repo"/{scripts,.github}
cp scripts/install-maintainer-skills.sh "$repo/scripts/"
cp -R .github/maintainer-skills "$repo/.github/"
cat > "$tmp/gh" <<'STUB'
#!/usr/bin/env bash
[[ "$*" == 'api --hostname github.com repos/lucid-softworks/lumen --jq .permissions.push' ]] || exit 2
echo "$PUSH"
exit "${GH_STATUS:-0}"
STUB
chmod +x "$tmp/gh"
export PATH="$tmp:$PATH"
cd "$repo"
install=$repo/scripts/install-maintainer-skills.sh
link=.agents/skills/lumen-pr-sweep

expect_failure() {
    if "$install"; then
        echo "Installation unexpectedly succeeded" >&2
        exit 1
    fi
}

export PUSH=false
expect_failure
PUSH=null expect_failure
PUSH=true GH_STATUS=1 expect_failure
[[ ! -e .agents ]]
export PUSH=true
mkdir -p "$link"
echo keep > "$link/local"
expect_failure
[[ $(cat "$link/local") == keep ]]
rm -r "$link"
ln -s nonexistent "$link"
expect_failure
[[ $(readlink "$link") == nonexistent ]]
unlink "$link"

(cd "$tmp" && "$install")
"$install"
[[ -L $link && -f $link/SKILL.md ]]
grep -q 'allow_implicit_invocation: false' "$link/agents/openai.yaml"
[[ $(grep -Fxc "/$link" .git/info/exclude) == 1 ]]
[[ -z $(git status --porcelain -- .agents) ]]
echo update >> .github/maintainer-skills/lumen-pr-sweep/SKILL.md
[[ $(tail -1 "$link/SKILL.md") == update ]]
