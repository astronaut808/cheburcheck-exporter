#!/usr/bin/env bash
set -euo pipefail
export LC_ALL=C
binary="${1:?expected ELF path}"
case "${2:?expected architecture}" in
  aarch64) machine='AArch64' ;;
  x86_64) machine='Advanced Micro Devices X86-64' ;;
  *) exit 1 ;;
esac
elf=$(readelf -hW -lW -dW "$binary")
require() {
  grep -Eq "$1" <<<"$elf" || { echo "Missing ELF property: $1" >&2; exit 1; }
}
require "Machine: +$machine$"
require 'Type: +DYN '
require 'FLAGS_1.*NOW.*PIE'
require ' GNU_RELRO '
require ' GNU_STACK .* RW +0x'
if grep -Eq ' INTERP |\(NEEDED\)|\(TEXTREL\)| LOAD .* RWE ' <<<"$elf"; then
  echo "Unexpected interpreter, dependency, text relocation or RWX segment" >&2
  exit 1
fi
echo "Verified static PIE for $machine (RELRO, NOW, NX)"
