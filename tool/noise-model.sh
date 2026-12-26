#!/bin/bash
# Fetches the model of the strong noise suppression, DeepFilterNet 3 with low
# delay, for a build outside Guix (tool/linux-runtime.scm has the same one), on
# Linux, Windows (Git Bash) and macOS:
#
#     tool/noise-model.sh PREFIX
#     export LALIA_NOISE_MODEL=PREFIX/noise
set -euo pipefail
mkdir -p "$1/noise" "$1/licenses/DeepFilterNet3-model"
cd "$1"
# The README there: "All code and model weights" are under MIT or Apache-2.0.
from=https://raw.githubusercontent.com/Rikorose/DeepFilterNet/7b14b895fe7fc42cab72b4a4c1e49c982bd6404b
model=$from/models/DeepFilterNet3_ll_onnx.tar.gz
sum=5998e58e8ba0e09bb76986ef97b84afa065a571ef282d4a1222f341e3251cf3a
curl -fsSLo model.tar.gz $model
# macOS has no sha256sum.
[[ $(cmake -E sha256sum model.tar.gz) == "$sum "* ]]
echo "DeepFilterNet3-model: $model SHA-256 $sum" > licenses/SOURCES.txt
mkdir model
tar xzf model.tar.gz -C model --no-same-owner
find model -name '*.onnx' -exec mv {} noise/ \;
rm -r model model.tar.gz
for part in enc erb_dec df_dec; do [ -s noise/$part.onnx ]; done
curl -fsSLo licenses/DeepFilterNet3-model/LICENSE-MIT $from/LICENSE-MIT
grep -q 'Permission is hereby granted' licenses/DeepFilterNet3-model/LICENSE-MIT
