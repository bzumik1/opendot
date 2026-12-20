#!/bin/sh
set -eu
cd /work

trial() {
    kernel=$1
    board=$2
    action=$3
    expected=$4
    option=${5:-}
    name=$kernel-$board-$action${option:+-$option}
    case "$action" in
        restart|inactive|inherited|try-a|try-b|bootloader) code=1 ;;
        halt) code=2 ;;
        poweroff) code=3 ;;
        *) exit 2 ;;
    esac
    state=5a53c0d7
    case "$action" in
        try-a) state=5a53a1d7 ;;
        try-b) state=5a53b1d7 ;;
        bootloader) state=5a53c1d3 ;;
    esac
    opened=1
    armed=1
    detail='irq=1 dual=1 ticks=960 reload=6513'
    if [ "$action" = inactive ]; then
        opened=0
        armed=0
        detail='irq=0 dual=0 ticks=0 reload=0'
    fi
    if [ "$action" = inherited ]; then
        opened=0
        detail='irq=0 dual=0 ticks=1024 reload=6513'
    fi
    if [ "$option" = lab.handover=1 ]; then
        detail='irq=0 dual=0 ticks=960 reload=6513'
    fi
    before=$detail
    case "$option" in
        lab.reload=1|lab.handover=1|lab.worker=1|lab.feed=1)
            before="${detail% reload=*} reload=0"
            if [ "$kernel" != candidate ] || [ "$code" != 1 ] || [ "$board" != lab ]; then
                detail=$before
            fi
            ;;
    esac
    log="$name.log"
    cpus=1
    if [ "$option" = lab.smp=1 ]; then cpus=2; fi
    limit=20
    if [ "$option" = lab.worker=1 ]; then limit=40; fi
    timeout -k 2 "$limit" qemu-system-aarch64 -M virt,gic-version=3 -cpu cortex-a55 -smp "$cpus" -m 384M \
        -nodefaults -no-user-config -nic none -display none -monitor none -serial stdio \
        -dtb "$board.dtb" -kernel "$kernel" -initrd initrd \
        -append "console=ttyAMA0 panic=0 mem=192M lab.action=$action $option" </dev/null >"$log" 2>&1 || {
        tail -25 "$log" >&2
        exit 1
    }
    if grep -Eq 'Kernel panic|BUG:|WARNING:|Oops:|LAB init error' "$log"; then
        tail -25 "$log" >&2
        exit 1
    fi
    tr -d '\r' <"$log" | grep '^LAB ' >"$name.actual"
    cat >"$name.expected" <<RESULT
LAB init action=$action opened=$opened
LAB before code=$code en=$armed $before state=5a5382d7
LAB after code=$code en=$expected $detail state=$state
RESULT
    if [ "$option" = lab.smp=1 ]; then
        err=-108
        detail='irq=1 dual=1 ticks=960 reload=0'
        if [ "$kernel" = keep ]; then
            err=0
            detail='irq=1 dual=1 ticks=960 reload=6513'
        fi
        cat >>"$name.expected" <<RESULT
LAB smp restart_cpu=0 feed_cpu=1 early=64 late=64 result=$err
LAB concurrent code=$code en=$expected $detail state=$state
RESULT
    fi
    if [ "$option" = lab.worker=1 ]; then
        err=-108
        detail='irq=0 dual=0 ticks=1024 reload=0'
        if [ "$kernel" = keep ]; then
            err=0
            detail='irq=0 dual=0 ticks=1024 reload=6513'
        fi
        cat >>"$name.expected" <<RESULT
LAB stall code=$code en=$expected irq=0 dual=0 ticks=1024 reload=0 state=$state
LAB worker inactive=1 running=1 result=$err
LAB resume code=$code en=$expected $detail state=$state
RESULT
    fi
    if [ "$option" = lab.feed=1 ]; then
        err=108
        detail='irq=1 dual=1 ticks=960 reload=0'
        if [ "$kernel" = keep ]; then
            err=0
            detail='irq=0 dual=0 ticks=1792 reload=6513'
        fi
        cat >>"$name.expected" <<RESULT
LAB stall code=$code en=$expected irq=1 dual=1 ticks=960 reload=0 state=$state
LAB feed keep=$err write=$err timeout=$err pretimeout=$err
LAB resume code=$code en=$expected $detail state=$state
RESULT
    fi
    cat >>"$name.expected" <<RESULT
LAB shutdown code=$code en=$expected $detail state=$state
RESULT
    diff -u "$name.expected" "$name.actual"
    echo "PASS $name armed=$armed shutdown=$expected"
}

for kernel in baseline candidate; do
    trial "$kernel" lab halt 0
    trial "$kernel" lab poweroff 0
    trial "$kernel" lab inactive 0
    trial "$kernel" other restart 0
    trial "$kernel" lab restart 0 watchdog.stop_on_reboot=1
    trial "$kernel" lab restart 1 watchdog.stop_on_reboot=0
done
trial baseline lab restart 0
trial candidate lab restart 1
for action in inherited try-a try-b bootloader; do
    trial baseline lab "$action" 0
    trial candidate lab "$action" 1
done

trial baseline lab restart 0 lab.handover=1
trial keep lab restart 1 lab.handover=1
trial candidate lab restart 1 lab.handover=1
trial candidate lab inactive 0 lab.reload=1
trial candidate lab halt 0 lab.reload=1
trial candidate lab poweroff 0 lab.reload=1
trial candidate other restart 0 lab.reload=1
trial keep smp restart 1 lab.smp=1
for action in restart try-a try-b; do
    trial candidate smp "$action" 1 lab.smp=1
done
trial keep lab inherited 1 lab.worker=1
trial candidate lab inherited 1 lab.worker=1
trial keep lab restart 1 lab.feed=1
for action in restart try-a try-b; do
    trial candidate lab "$action" 1 lab.feed=1
done

cc -std=c11 -O2 -Wall -Wextra -Werror -I. /lab/selection.c opendot_ab.c -o selection
for kernel in baseline candidate stalled smp; do
    set --
    for action in try-a try-b restart bootloader; do
        file="$kernel-lab-$action.actual"
        if [ "$kernel" = stalled ]; then
            file="candidate-lab-$action-lab.feed=1.actual"
            if [ "$action" = bootloader ]; then file=candidate-lab-bootloader.actual; fi
        fi
        if [ "$kernel" = smp ]; then
            file="candidate-smp-$action-lab.smp=1.actual"
            if [ "$action" = bootloader ]; then file=candidate-lab-bootloader.actual; fi
        fi
        set -- "$@" "$(sed -n 's/^LAB shutdown .* state=//p' "$file")"
    done
    ./selection "$@"
done
