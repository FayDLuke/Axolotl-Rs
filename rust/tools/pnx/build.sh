#!/bin/sh
# Build against your own PowerNukkitX jar or a quoted Java classpath.
set -eu
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
classes=$(mktemp -d)
trap 'rm -rf "$classes"' EXIT
javac -proc:none --release 21 -classpath "${1:?pass a PNX jar or classpath}" \
    -d "$classes" "$here/PrepareOverworld.java"
jar --create --file AxolotlPrepare.jar -C "$classes" axolotl -C "$here" powernukkitx.yml
