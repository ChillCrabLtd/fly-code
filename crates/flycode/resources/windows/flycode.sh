#!/usr/bin/env sh

if [ "$FLYCODE_WSL_DEBUG_INFO" = true ]; then
	set -x
fi

FLYCODE_PATH="$(dirname "$(realpath "$0")")"

IN_WSL=false
if [ -n "$WSL_DISTRO_NAME" ]; then
	IN_WSL=true
fi

if [ $IN_WSL = true ]; then
    WSL_USER="$USER"
    if [ -z "$WSL_USER" ]; then
        WSL_USER="$USERNAME"
    fi
    "$FLYCODE_PATH/flycode.exe" --wsl "$WSL_USER@$WSL_DISTRO_NAME" "$@"
    exit $?
else
    "$FLYCODE_PATH/flycode.exe" "$@"
    exit $?
fi
