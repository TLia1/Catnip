#!/bin/sh
# Catnip's overlay for read-only snapshots (DESIGN.md, Booting a read-only
# snapshot), as a dracut pre-pivot hook: with catnip.overlay=1 on the kernel
# command line, the root dracut mounted on $NEWROOT becomes the read-only
# lower layer of an overlay whose upper layer is a tmpfs. Everything
# written to / is gone at reboot.

type getargbool >/dev/null 2>&1 || . /lib/dracut-lib.sh

catnip_run=${catnip_run:-/run/catnip}

catnip_overlay() {
    lower="$catnip_run/lower"
    rw="$catnip_run/rw"
    mkdir -p "$lower" "$rw" || return 1
    mount --move "$NEWROOT" "$lower" || return 1
    # This mount only: a btrfs file system's other subvolumes stay writable.
    mount -o remount,bind,ro "$lower"
    if ! mount -t tmpfs -o mode=0755 catnip-rw "$rw" ||
        ! mkdir -p "$rw/upper" "$rw/work" ||
        ! mount -t overlay -o "lowerdir=$lower,upperdir=$rw/upper,workdir=$rw/work" catnip-overlay "$NEWROOT"; then
        warn "catnip-overlay: cannot set up the overlay; the snapshot boots with a read-only root"
        mount --move "$lower" "$NEWROOT"
        return 0
    fi
    # The snapshot's fstab line for / would have systemd remount the
    # overlay with btrfs options: commented out, in the upper layer.
    if [ -f "$NEWROOT/etc/fstab" ]; then
        awk '$1 !~ /^#/ && $2 == "/" { print "# catnip-overlay: " $0; next } { print }' "$NEWROOT/etc/fstab" \
            >"$catnip_run/fstab" && cat "$catnip_run/fstab" >"$NEWROOT/etc/fstab"
        rm -f "$catnip_run/fstab"
    fi
    info "catnip-overlay: / is a snapshot; changes to it are kept in memory until reboot"
}

if getargbool 0 catnip.overlay; then
    catnip_overlay
fi
