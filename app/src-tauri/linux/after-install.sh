#!/bin/bash
# Registers the apt source on first install / when Pith still owns the list.
# Tauri installs binaries under /usr/bin; this script only handles apt.

ROOT=
APP_DIR=/usr/lib/Pith

# BEGIN apt source
KEY_SRC="$APP_DIR/apt/pith-archive-keyring.gpg"
LIST_SRC="$APP_DIR/apt/pith.list"
KEY_DST="$ROOT/usr/share/keyrings/pith-archive-keyring.gpg"
LIST="$ROOT/etc/apt/sources.list.d/pith.list"
# The copy Pith last wrote. A source the user disabled or edited no longer
# matches it, so upgrades leave that file alone.
WRITTEN="$ROOT/var/lib/pith/pith.list.written"
pith_owns_list() {
    [ ! -e "$LIST" ] && return 0
    if [ -f "$WRITTEN" ]; then
        cmp -s "$LIST" "$WRITTEN"
        return
    fi
    # Installed before the record existed: one active deb line on our keyring.
    [ "$(grep -cv '^[[:space:]]*$' "$LIST")" = 1 ] \
        && grep -q '^deb .*signed-by=/usr/share/keyrings/pith-archive-keyring.gpg' "$LIST"
}
if [ -f "$KEY_SRC" ] && [ -f "$LIST_SRC" ]; then
    install -d -m 0755 "$ROOT/usr/share/keyrings"
    install -m 0644 "$KEY_SRC" "$KEY_DST"
    if pith_owns_list; then
        install -d -m 0755 "$ROOT/etc/apt/sources.list.d" "$ROOT/var/lib/pith"
        install -m 0644 "$LIST_SRC" "$LIST"
        install -m 0644 "$LIST_SRC" "$WRITTEN"
    fi
fi
# END apt source

exit 0
