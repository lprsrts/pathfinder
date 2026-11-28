#!/usr/bin/env bash
# Syncs the canonical Agent Skill (`skills/pathfinder/`) into all isolated
# harness plugin bundles (`plugins/<harness>/skills/pathfinder/`), verifies
# version consistency against `app/Cargo.toml`, and validates every plugin and
# marketplace JSON file.
#
# Usage:
#   scripts/sync-plugins.sh          # sync skill copies and validate
#   scripts/sync-plugins.sh --check  # verify zero drift and valid manifests (CI)
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
check_only=0
if [[ "${1:-}" == "--check" ]]; then
    check_only=1
elif [[ -n "${1:-}" ]]; then
    echo "Usage: $0 [--check]" >&2
    exit 2
fi

canonical="$root/skills/pathfinder"
if [[ ! -f "$canonical/SKILL.md" ]]; then
    echo "error: canonical skill missing at $canonical/SKILL.md" >&2
    exit 1
fi

version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/app/Cargo.toml" | head -1)"
if [[ -z "$version" ]]; then
    echo "error: could not read version from app/Cargo.toml" >&2
    exit 1
fi

harnesses=(antigravity claude codex cursor gemini opencode pi)

if [[ "$check_only" -eq 0 ]]; then
    for h in "${harnesses[@]}"; do
        dest="$root/plugins/$h/skills/pathfinder"
        rm -rf "$dest"
        mkdir -p "$(dirname "$dest")"
        cp -R "$canonical" "$dest"
    done
    echo "Synced skills/pathfinder -> ${#harnesses[@]} plugin bundles."
fi

# 1. Verify zero skill drift between canonical and every plugin bundle.
drift=0
for h in "${harnesses[@]}"; do
    dest="$root/plugins/$h/skills/pathfinder"
    if [[ ! -d "$dest" ]]; then
        echo "error: missing synced skill directory: plugins/$h/skills/pathfinder" >&2
        drift=1
        continue
    fi
    if ! diff -ru "$canonical" "$dest" >/dev/null; then
        echo "error: drift detected in plugins/$h/skills/pathfinder (run scripts/sync-plugins.sh)" >&2
        diff -ru "$canonical" "$dest" >&2 || true
        drift=1
    fi
done

if [[ "$drift" -ne 0 ]]; then
    exit 1
fi

# 2. Validate JSON syntax, version consistency, Antigravity strict fields, and assets.
python3 - "$root" "$version" <<'PY'
import json
import os
import re
import sys

root = sys.argv[1]
expected_version = sys.argv[2]
errors = []

json_files = [
    ".claude-plugin/marketplace.json",
    ".agents/plugins/marketplace.json",
    ".cursor-plugin/marketplace.json",
    "plugins/antigravity/plugin.json",
    "plugins/antigravity/mcp_config.json",
    "plugins/antigravity/hooks.json",
    "plugins/claude/.claude-plugin/plugin.json",
    "plugins/claude/.mcp.json",
    "plugins/claude/hooks/hooks.json",
    "plugins/codex/.codex-plugin/plugin.json",
    "plugins/codex/.mcp.json",
    "plugins/codex/hooks/hooks.json",
    "plugins/cursor/.cursor-plugin/plugin.json",
    "plugins/cursor/mcp.json",
    "plugins/cursor/hooks/hooks.json",
    "plugins/gemini/gemini-extension.json",
    "plugins/gemini/hooks/hooks.json",
    "plugins/opencode/opencode.json",
    "plugins/pi/package.json",
]

parsed = {}
for rel in json_files:
    full = os.path.join(root, rel)
    if not os.path.isfile(full):
        errors.append(f"missing required JSON file: {rel}")
        continue
    try:
        with open(full, "r", encoding="utf-8") as fh:
            parsed[rel] = json.load(fh)
    except Exception as exc:
        errors.append(f"invalid JSON in {rel}: {exc}")

# Check manifest versions match app/Cargo.toml.
versioned_manifests = [
    "plugins/antigravity/plugin.json",
    "plugins/claude/.claude-plugin/plugin.json",
    "plugins/codex/.codex-plugin/plugin.json",
    "plugins/cursor/.cursor-plugin/plugin.json",
    "plugins/gemini/gemini-extension.json",
    "plugins/pi/package.json",
]
for rel in versioned_manifests:
    if rel in parsed:
        got = parsed[rel].get("version")
        if got != expected_version:
            errors.append(f"{rel}: version {got!r} != app/Cargo.toml {expected_version!r}")

for rel in [
    ".claude-plugin/marketplace.json",
    ".agents/plugins/marketplace.json",
    ".cursor-plugin/marketplace.json",
]:
    if rel in parsed:
        plugins = parsed[rel].get("plugins", [])
        if not plugins:
            errors.append(f"{rel}: plugins array is empty")
        for entry in plugins:
            got = entry.get("version")
            if got != expected_version:
                errors.append(f"{rel}: plugin {entry.get('name')!r} version {got!r} != {expected_version!r}")
            src = entry.get("source")
            src_path = src if isinstance(src, str) else (src.get("path") if isinstance(src, dict) else None)
            if not isinstance(src_path, str) or not src_path:
                errors.append(f"{rel}: plugin {entry.get('name')!r} missing valid source path")
            else:
                target = os.path.normpath(os.path.join(root, src_path))
                if not os.path.isdir(target):
                    errors.append(f"{rel}: source directory does not exist: {src_path}")

# Check canonical SKILL.md frontmatter version and name.
skill_path = os.path.join(root, "skills/pathfinder/SKILL.md")
with open(skill_path, "r", encoding="utf-8") as fh:
    skill_text = fh.read()
fm = re.match(r"^---\n(.*?)\n---\n", skill_text, re.DOTALL)
if not fm:
    errors.append("skills/pathfinder/SKILL.md: missing YAML frontmatter")
else:
    body = fm.group(1)
    if not re.search(r"(?m)^name:\s*pathfinder\s*$", body):
        errors.append("skills/pathfinder/SKILL.md: frontmatter name must be 'pathfinder'")
    m_ver = re.search(r'(?m)^\s*version:\s*"?([^"\s]+)"?\s*$', body)
    if not m_ver or m_ver.group(1) != expected_version:
        got = m_ver.group(1) if m_ver else None
        errors.append(f"skills/pathfinder/SKILL.md: metadata.version {got!r} != {expected_version!r}")

# Check Antigravity strict top-level fields and logo asset.
agy_rel = "plugins/antigravity/plugin.json"
if agy_rel in parsed:
    allowed = {
        "name",
        "displayName",
        "description",
        "version",
        "author",
        "homepage",
        "repository",
        "logo",
        "suggestedPrompts",
        "disabled",
    }
    extra = sorted(set(parsed[agy_rel].keys()) - allowed)
    if extra:
        errors.append(f"{agy_rel}: unsupported top-level fields: {extra}")
    logo = parsed[agy_rel].get("logo")
    if logo:
        logo_path = os.path.join(root, "plugins/antigravity", logo)
        if not os.path.isfile(logo_path):
            errors.append(f"{agy_rel}: logo asset missing: plugins/antigravity/{logo}")
    if os.path.exists(os.path.join(root, "plugins/antigravity/rules")):
        errors.append("plugins/antigravity/rules should not exist (avoid always-on rules outside Pathfinder sessions)")

if errors:
    for err in errors:
        print(f"error: {err}", file=sys.stderr)
    sys.exit(1)

print(
    f"OK: {len(json_files)} JSON manifests valid, version {expected_version} consistent, "
    "all 7 plugin skill copies in sync."
)
PY
