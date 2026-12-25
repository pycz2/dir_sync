#!/bin/sh
# Prints the version from Cargo.toml.
set -eu
cd "$(dirname "$0")/.."
sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml
