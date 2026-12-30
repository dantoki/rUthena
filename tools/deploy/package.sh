#!/usr/bin/env bash
# Builds the server and packs it with all it needs: dist/rusthena-linux-<cpu>.tar.gz
# With a folder that holds a finished `rusthena`, packs that instead of building.
set -euo pipefail
cd "$(dirname "$0")/../.."

folder=${1:-}
if [[ -z $folder ]]; then
    cargo build --profile dist --locked -p rusthena-server
    folder=${CARGO_TARGET_DIR:-target}/dist
fi
folder=$(cd "$folder" && pwd)

name=rusthena-linux-$(uname -m)
mkdir -p dist
tar -czf "dist/$name.tar.gz" --owner=0 --group=0 --mode=a+rX,go-w --exclude='plugins/*/target' \
    --transform='s,^tools/deploy/,,' --transform="s,^,$name/," \
    --exclude=conf/rusthena.toml conf db npc rules plugins doc README.md LICENSE \
    tools/deploy/install.sh tools/deploy/backup.sh tools/deploy/rusthena.service -C "$folder" rusthena
echo "dist/$name.tar.gz"
