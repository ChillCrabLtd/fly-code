#!/usr/bin/env sh
set -eu

check_remaining_installations() {
    platform="$(uname -s)"
    if [ "$platform" = "Darwin" ]; then
        remaining=$(ls -d "/Applications/Fly Code"*.app 2>/dev/null | wc -l)
        [ "$remaining" -eq 0 ]
    else
        remaining=$(ls -d "$HOME/.local/flycode"*.app 2>/dev/null | wc -l)
        [ "$remaining" -eq 0 ]
    fi
}

prompt_remove_preferences() {
    printf "Do you want to keep your Fly Code preferences? [Y/n] "
    read -r response
    case "$response" in
        [nN]|[nN][oO])
            rm -rf "$HOME/.config/flycode"
            echo "Preferences removed."
            ;;
        *)
            echo "Preferences kept."
            ;;
    esac
}

main() {
    platform="$(uname -s)"
    channel="${FLYCODE_CHANNEL:-stable}"

    if [ "$platform" = "Darwin" ]; then
        platform="macos"
    elif [ "$platform" = "Linux" ]; then
        platform="linux"
    else
        echo "Unsupported platform $platform"
        exit 1
    fi

    "$platform"

    echo "Fly Code has been uninstalled"
}

linux() {
    suffix=""
    if [ "$channel" != "stable" ]; then
        suffix="-$channel"
    fi

    appid=""
    db_suffix="stable"
    case "$channel" in
      stable)
        appid="dev.flycode.FlyCode"
        db_suffix="stable"
        ;;
      nightly)
        appid="dev.flycode.FlyCode-Nightly"
        db_suffix="nightly"
        ;;
      preview)
        appid="dev.flycode.FlyCode-Preview"
        db_suffix="preview"
        ;;
      dev)
        appid="dev.flycode.FlyCode-Dev"
        db_suffix="dev"
        ;;
      *)
        echo "Unknown release channel: ${channel}. Using stable app ID."
        appid="dev.flycode.FlyCode"
        db_suffix="stable"
        ;;
    esac

    rm -rf "$HOME/.local/flycode$suffix.app"

    rm -f "$HOME/.local/bin/flycode"

    rm -f "$HOME/.local/share/applications/${appid}.desktop"

    rm -rf "$HOME/.local/share/flycode/db/0-$db_suffix"

    rm -f "$HOME/.local/share/flycode/flycode-$db_suffix.sock"

    if check_remaining_installations; then
        rm -rf "$HOME/.local/share/flycode"
        prompt_remove_preferences
    fi

    rm -rf $HOME/.flycode_server
}

macos() {
    app="Fly Code.app"
    db_suffix="stable"
    app_id="dev.flycode.FlyCode"
    case "$channel" in
      nightly)
        app="Fly Code Nightly.app"
        db_suffix="nightly"
        app_id="dev.flycode.FlyCode-Nightly"
        ;;
      preview)
        app="Fly Code Preview.app"
        db_suffix="preview"
        app_id="dev.flycode.FlyCode-Preview"
        ;;
      dev)
        app="Fly Code Dev.app"
        db_suffix="dev"
        app_id="dev.flycode.FlyCode-Dev"
        ;;
    esac

    if [ -d "/Applications/$app" ]; then
        rm -rf "/Applications/$app"
    fi

    rm -f "$HOME/.local/bin/flycode"

    rm -rf "$HOME/Library/Application Support/Fly Code/db/0-$db_suffix"

    rm -rf "$HOME/Library/Application Support/com.apple.sharedfilelist/com.apple.LSSharedFileList.ApplicationRecentDocuments/$app_id.sfl"*
    rm -rf "$HOME/Library/Caches/$app_id"
    rm -rf "$HOME/Library/HTTPStorages/$app_id"
    rm -rf "$HOME/Library/Preferences/$app_id.plist"
    rm -rf "$HOME/Library/Saved Application State/$app_id.savedState"

    if check_remaining_installations; then
        rm -rf "$HOME/Library/Application Support/Fly Code"
        rm -rf "$HOME/Library/Logs/Fly Code"

        prompt_remove_preferences
    fi

    rm -rf $HOME/.flycode_server
}

main "$@"
