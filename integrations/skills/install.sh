#!/bin/sh
# Puts Veyra's skills where coding agents look for them: Claude Code, OpenCode, Codex, Cursor, Gemini CLI,
# VS Code and others that read ~/.agents/skills. Served by a Veyra server, which fills in its address.
set -eu

url=@URL@
skills="@SKILLS@"

usage() {
  cat <<'TEXT'
Usage: install.sh [--global | --project | --uninstall]

  --global     For all your projects (default)
  --project    For the project in this folder
  --uninstall  Remove them from both places
TEXT
}

where=global
for a in "$@"; do
  case "$a" in
    --global) where=global ;;
    --project) where=project ;;
    --uninstall) where=none ;;
    --help | -h) usage; exit 0 ;;
    *) echo "Unknown option: $a" >&2; usage >&2; exit 2 ;;
  esac
done

everyone="$HOME/.claude/skills
$HOME/.config/opencode/skills
$HOME/.agents/skills"
here=".claude/skills
.opencode/skills
.agents/skills"

# Reads one folder a line, so that a space in a path does no harm.
if [ "$where" = none ]; then
  printf '%s\n%s\n' "$everyone" "$here" | while IFS= read -r folder; do
    for s in $skills; do
      # Only what this script made. Anything else in the folder stays, and so does the folder.
      if [ -f "$folder/$s/SKILL.md" ]; then
        rm -f "$folder/$s/SKILL.md"
        rmdir "$folder/$s" 2>/dev/null || true
        echo "Removed $folder/$s"
      fi
    done
  done
  exit 0
fi

new=$(mktemp -d)
trap 'rm -rf "$new"' EXIT
# All of them first, so that a broken connection leaves nothing half done.
for s in $skills; do
  curl -fsSL "$url/skills/$s/SKILL.md" -o "$new/$s"
done

if [ "$where" = global ]; then folders=$everyone; else folders=$here; fi
printf '%s\n' "$folders" | while IFS= read -r folder; do
  for s in $skills; do
    mkdir -p "$folder/$s"
    cp "$new/$s" "$folder/$s/SKILL.md"
  done
  echo "Installed in $folder"
done

command -v veyra >/dev/null 2>&1 || echo "Next: install the veyra command, and run: veyra --api-url $url auth login"
echo "Restart your agent, then ask it something like: list my Veyra environments"
