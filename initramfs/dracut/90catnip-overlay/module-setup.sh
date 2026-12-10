#!/bin/bash
# Catnip's overlay for read-only snapshots, as a dracut module. Not part of
# an image unless asked for: add_dracutmodules+=" catnip-overlay ".

check() {
    return 255
}

depends() {
    echo base
}

installkernel() {
    hostonly='' instmods overlay
}

install() {
    inst_multiple awk mount stat cat rm mkdir
    inst_hook pre-pivot 10 "$moddir/catnip-overlay.sh"
}
