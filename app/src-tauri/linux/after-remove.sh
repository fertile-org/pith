#!/bin/bash
# Upgrades also run the old package's postrm; the new postinst re-registers.

case "$1" in
    remove|purge) ;;
    *) exit 0 ;;
esac

rm -f /etc/apt/sources.list.d/pith.list
rm -f /usr/share/keyrings/pith-archive-keyring.gpg
rm -rf /var/lib/pith

exit 0
