#!/usr/bin/env bash
# Linker driver for cargo. Passing -fuse-ld=lld here instead of in
# rustflags keeps lld when RUSTFLAGS/CARGO_ENCODED_RUSTFLAGS replace the
# config rustflags (cargo-mutants with cap_lints does this); without it
# clang falls back to ld.bfd, which needs several GiB per link.
exec clang -fuse-ld=lld "$@"
