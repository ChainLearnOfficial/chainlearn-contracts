#!/usr/bin/env bash
# Shared helper to resolve a Soroban signing identity without placing
# STELLAR_SECRET_KEY on any process command line (argv / /proc/<pid>/cmdline).
#
# Usage (sourced by deploy/upgrade/initialize/transfer-admin scripts):
#   source "$(dirname "$0")/lib/soroban-auth.sh"
#   setup_soroban_identity   # exports SOROBAN_SOURCE_IDENTITY
#
# Operators can either:
#   1. Set SOROBAN_IDENTITY=<named-identity> (uses existing soroban identity), or
#   2. Set STELLAR_SECRET_KEY=<S...> (loaded via stdin into an ephemeral 0700
#      config dir that is removed on EXIT).

_CHAINLEARN_EPHEMERAL_CONFIG_DIR=""
SOROBAN_SOURCE_IDENTITY=""

cleanup_soroban_identity() {
    if [ -n "${_CHAINLEARN_EPHEMERAL_CONFIG_DIR:-}" ] && [ -d "$_CHAINLEARN_EPHEMERAL_CONFIG_DIR" ]; then
        rm -rf "$_CHAINLEARN_EPHEMERAL_CONFIG_DIR"
        _CHAINLEARN_EPHEMERAL_CONFIG_DIR=""
    fi
}

setup_soroban_identity() {
    if [ -n "${SOROBAN_IDENTITY:-}" ]; then
        SOROBAN_SOURCE_IDENTITY="$SOROBAN_IDENTITY"
        export SOROBAN_SOURCE_IDENTITY
        return 0
    fi

    local secret="${STELLAR_SECRET_KEY:-${SOROBAN_SECRET_KEY:-}}"
    if [ -z "$secret" ]; then
        echo "Error: Set STELLAR_SECRET_KEY or SOROBAN_IDENTITY before running this script." >&2
        return 1
    fi

    _CHAINLEARN_EPHEMERAL_CONFIG_DIR=$(mktemp -d)
    chmod 700 "$_CHAINLEARN_EPHEMERAL_CONFIG_DIR"
    trap cleanup_soroban_identity EXIT

    # Pass secret via stdin (never as a CLI argument) into an ephemeral config dir.
    local id_name="chainlearn-ephemeral"
    printf '%s\n' "$secret" | XDG_CONFIG_HOME="$_CHAINLEARN_EPHEMERAL_CONFIG_DIR" \
        SOROBAN_SECRET_KEY="$secret" \
        soroban keys add "$id_name" --secret-key >/dev/null

    export XDG_CONFIG_HOME="$_CHAINLEARN_EPHEMERAL_CONFIG_DIR"
    SOROBAN_SOURCE_IDENTITY="$id_name"
    export SOROBAN_SOURCE_IDENTITY
}
