#!/usr/bin/env bash
# Regenerates crates/gourd-data/tables/ and crates/gourd-data/src/generated.rs with the official server.
# usage: tools/extract/extract.sh <version> <work-dir>     (needs curl, python3 and Java 25+)
set -euo pipefail
VER=$1; WORK=$(mkdir -p "$2" && cd "$2" && pwd); ROOT=$(cd "$(dirname "$0")/../.." && pwd); JAVA=${JAVA:-java}
cd "$WORK"
if [ ! -f server.jar ]; then
  URL=$(curl -fsSL https://piston-meta.mojang.com/mc/game/version_manifest_v2.json | python3 -c "import json,sys;print([v['url'] for v in json.load(sys.stdin)['versions'] if v['id']=='$VER'][0])")
  curl -fsSL "$(curl -fsSL "$URL" | python3 -c "import json,sys;print(json.load(sys.stdin)['downloads']['server']['url'])")" -o server.jar
fi
mkdir -p gen ex; cd gen
[ -d out ] || "$JAVA" -DbundlerMainClass=net.minecraft.data.Main -jar ../server.jar --all --output out
cd ..
for f in Extract ExtractBlocks; do
  "$JAVA" -cp "$(find gen/libraries -name '*.jar' | tr '\n' ':')gen/versions/$VER/server-$VER.jar" "$ROOT/tools/extract/$f.java" ex
done
python3 "$ROOT/tools/extract/pack.py" "$VER" gen/out ex "$ROOT"
rustfmt --edition 2024 --config-path "$ROOT" "$ROOT/crates/gourd-data/src/generated.rs"
