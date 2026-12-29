#!/bin/sh
# Builds oldonos on this computer and installs it, 64 bit:
#   ./install.sh              install
#   ./install.sh update       install the latest version, settings are kept
#   ./install.sh rollback     go back to the version installed before, settings are kept
#   ./install.sh uninstall    remove it again
# With --verbose: plain output without colours, progress bar and live log; also used if the terminal does not support them.
# Local: as packages on Debian 13 and Raspberry Pi OS 13 (kept in debs/, those of the version before in debs-previous/).
# Container: with Podman, on every Linux with systemd, and on Alpine.
# Lists missing system packages, stopped services and closed firewall ports, and asks once before changing anything.
set -eu
cd "$(dirname "$0")"
LOG=/var/log/oldonos-build.log
IMAGE=localhost/oldonos
DATA=/srv/oldonos # of the container
QUADLET=/etc/containers/systemd/oldonos.container RC=/etc/init.d/oldonos COMMAND=/usr/local/bin/oldonos
PAGE=https://github.com/malcolm-netizen/oldonos
OPENED=/etc/oldonos-firewall # the ports this script has opened, for "uninstall"

say() { printf '%s\n' "$*"; }
# the look: colours, a bar and the live log, or plain lines
fancy= orange= amber= green= yellow= dim= bold= normal= prompt= label=
choose_look() {
    [ -z "$verbose" ] && [ -t 0 ] && [ -t 1 ] && [ -z "${NO_COLOR:-}" ] || return 0
    case ${TERM:-dumb} in dumb | linux) return 0 ;; esac
    case ${LC_ALL:-${LC_CTYPE:-${LANG:-}}} in *[Uu][Tt][Ff]*8*) ;; *) return 0 ;; esac
    window
    [ "$columns" -ge 70 ] && [ "$rows" -ge 20 ] || return 0
    fancy=yes escape=$(printf '\033')
    orange="$escape[38;5;209m" amber="$escape[38;5;215m" green="$escape[32m" yellow="$escape[33m"
    dim="$escape[90m" bold="$escape[1m" normal="$escape[0m" prompt="$orange>$normal "
}
window() { size=$(stty size 2>/dev/null) || size="0 0"; rows=${size% *} columns=${size#* }; }
header() {
    version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
    if [ -z "$fancy" ]; then say "oldonos $version, $PAGE"; return 0; fi
    say
    say "$orange(\\/)$amber .---. $orange(\\/)$normal    $orange${bold}oldonos $version$normal"
    say "$orange  \\_$amber[$normal$bold o o $normal$amber]$orange""_/$normal      ${dim}AirPlay 2 for older Sonos speakers$normal"
    say "$orange    / / \\ \\$normal        $dim$PAGE$normal"
}
# the parts in their fixed order; each begins when the one before is done
part() {
    say
    say "$orange$1/6$normal $bold$2$normal"
}
# a line that begins with "step" and ends with "result", or with "notice" if there is something to know
step() {
    label=$1
    if [ -n "$fancy" ]; then printf '  %s▸%s %s' "$orange" "$normal" "$label"; else printf '%-36s ' "$label"; fi
}
result() { if [ -n "$fancy" ]; then line "$green✓" "$*"; else say "$*"; fi; label=; }
notice() { if [ -n "$fancy" ]; then line "$yellow!" "$*"; else say "$*"; fi; label=; }
line() { printf '\r%s[K  %s%s %-22s %s%s%s\n' "$escape" "$1" "$normal" "$label" "$dim" "$2" "$normal"; }
stop() {
    if [ -n "$fancy" ] && [ -n "$label" ]; then line "$orange✗" ""; fi
    say "$*" >&2
    exit 1
}

# runs a command that writes to the log. Meanwhile: the time, a bar for the steps of podman, the last lines of the log
work() {
    if [ -z "$fancy" ]; then "$@" >>$LOG 2>&1; return; fi
    began=$(date +%s) work_from=$(wc -l <$LOG) percent=0 terminal=$(stty -g)
    stty -echo
    printf '%s[?25l\n' "$escape"
    set -m # a group of its own, so that Ctrl-C can end all of it
    "$@" >>$LOG 2>&1 </dev/null &
    job=$!
    set +m
    trap 'kill -INT -$job 2>/dev/null || true; wait $job || true; end_view; trap - INT TERM HUP; stop "Cancelled. Full log: $LOG"' INT TERM HUP
    draw
    while kill -0 $job 2>/dev/null; do sleep 1; up; draw; done
    code=0
    wait $job || code=$?
    end_view
    trap - INT TERM HUP
    return $code
}
LINES_SHOWN=6
up() { printf '%s[%dA' "$escape" $((LINES_SHOWN + 2)); }
end_view() {
    up
    printf '%s[J%s[A%s[?25h' "$escape" "$escape" "$escape"
    stty "$terminal"
}
# podman works on the stages in changing order and leaves some out: the bar counts those it has begun, of $stages
draw() {
    window
    [ "$columns" -gt 10 ] || columns=80
    width=$((columns - 6))
    now=$(tail -n +"$((work_from + 1))" $LOG | sed -n 's/^\[\([0-9]*\)\/[0-9]*\] STEP \([0-9]*\)\/\([0-9]*\).*/\1 \2 \3/p' |
        awk '{ if (!($1 in seen)) { seen[$1]; begun++ } step = $2; of = $3 } END { if (begun) print begun, step, of }')
    if [ -n "$now" ]; then
        set -- $now
        now=$(((($1 - 1) * 100 + ($2 - 1) * 100 / $3) / stages))
        [ $now -le $percent ] || percent=$now
        [ $percent -le 99 ] || percent=99
        done_part=$(printf '%*s' $((percent * 30 / 100)) '' | sed 's/ /━/g') rest=$(printf '%*s' $((30 - percent * 30 / 100)) '' | sed 's/ /━/g')
        bar="$orange$done_part$dim$rest  $percent %  "
    else
        bar=$dim
    fi
    seconds=$(($(date +%s) - began))
    printf '%s[K    %s%d:%02d min%s\n%s[K\n' "$escape" "$bar" $((seconds / 60)) $((seconds % 60)) "$normal" "$escape"
    # only plain letters: nothing in the log can move the cursor
    tail -n +"$((work_from + 1))" $LOG | tail -n 40 | tr '\r\t' '\n ' | sed "s/$escape\[[0-9;]*[A-Za-z]//g" | tr -cd '\40-\176\n' | grep -v '^ *$' |
        tail -n $LINES_SHOWN | cut -c "1-$width" |
        awk -v n=$LINES_SHOWN -v on="$escape[K    $dim" -v off="$normal" '{ print on $0 off } END { for (i = NR; i < n; i++) print on off }'
}

# only what this run has written
this_run() { tail -n +"$((log_before + 1))" $LOG; }
failed() {
    if [ -n "$fancy" ]; then line "$orange✗" failed; label=; else say "failed"; fi
    this_run | tail -n 15 >&2
    why="see $LOG"
    if this_run | grep -q '^SOURCE: .*changed by its authors\|^SOURCE: .*does not fit'; then
        why="$(this_run | sed -n 's/^SOURCE: //p' | tail -n 1).
This version of oldonos can no longer be built. Run ./install.sh update, or report the problem."
    elif this_run | grep -qi 'no space left on device'; then
        why="The disk is full. The build requires 4 GB."
    elif this_run | grep -qi 'signal: 9\|cannot allocate memory\|out of memory\|^Killed\|fatal error: Killed'; then
        why="Not enough memory. The build requires 1 GB: close other programs, add swap or build on another computer (see README.md)."
    elif this_run | grep -qi 'cannot be fetched\|could not resolve\|temporary failure\|name resolution\|no such host\|timed\? \?out\|connection re\|unable to connect\|failed to fetch\|network is unreachable\|temporary error\|transient error'; then
        why="A download failed. Check the internet connection or try again later. Nothing was changed."
    fi
    stop "
$why
Full log: $LOG"
}
# keys pressed before a question do not answer it
forget_keys() {
    [ -t 0 ] || return 0
    keys=$(stty -g)
    stty -icanon -echo min 0 time 0
    dd bs=4096 count=1 >/dev/null 2>&1 || true
    stty "$keys"
}
# Enter is no; without a terminal it is always no. Anything but yes or no: the question comes again
ask() {
    while :; do
        forget_keys
        printf '%s%s %s%s%s ' "$prompt" "$1" "$dim" "${2:-[y/N]}" "$normal"
        if [ -t 0 ]; then read -r answer || stop; else answer=n; say "n (no terminal)"; fi
        case $answer in
            y | Y | yes) return 0 ;;
            n | N | no) return 1 ;;
            '') [ -n "${2:-}" ]; return ;;
            *) say "  Please answer y or n." ;;
        esac
    done
}
# Enter is yes
ask_yes() { ask "$1" "[Y/n]"; }
default_interface() { ip -4 route show default | sed -n '1s/.* dev \([^ ]*\).*/\1/p'; }
# 1 or 2; Enter, or no terminal: the one given
choose() {
    while :; do
        forget_keys
        printf '%sYour choice %s[%s]%s ' "$prompt" "$dim" "$1" "$normal"
        if [ -t 0 ]; then read -r answer || stop; else answer=; say "$1 (no terminal)"; fi
        answer=${answer:-$1}
        case $answer in 1 | 2) return 0 ;; *) say "  Please enter 1 or 2." ;; esac
    done
}
# a password, not shown while it is typed
read_hidden() {
    trap 'stty echo; echo; exit 1' INT TERM
    forget_keys
    stty -echo
    printf '%s%s' "$prompt" "$1"
    read -r answer
    stty echo
    trap - INT TERM
    say
}
local_way() { [ "$way" = local ]; }
openrc() { [ ! -d /run/systemd/system ] && command -v rc-service >/dev/null 2>&1; }

find_system() {
    . /etc/os-release
    manager=
    for name in apt-get dnf zypper apk; do [ -n "$manager" ] || ! command -v $name >/dev/null 2>&1 || manager=$name; done
    way=
    if dpkg-query -W -f '${db:Status-Abbrev}' oldonos 2>/dev/null | grep -q '^ii'; then way=local
    elif [ -e $RC ] || [ -e $QUADLET ]; then way=container; fi
    if [ -n "$way" ]; then installed=yes; else installed=; fi
}

# an update stays with what is there
choose_way() {
    part 1 "Installation type"
    if [ -n "$installed" ]; then
        step "Update"
        result "keeps the current type: $way"
    elif [ "$ID ${VERSION_ID:-}" != "debian 13" ]; then
        way=container
        step "Container"
        result "using Podman (local installation requires Debian 13)"
    else
        say "  ${orange}1$normal  ${bold}Local$normal      system packages"
        say "  ${orange}2$normal  ${bold}Container$normal  isolated from the system, using Podman"
        choose 1
        if [ "$answer" = 1 ]; then way=local; else way=container; fi
    fi
}

running() { if openrc; then rc-service -q "$1" status >/dev/null 2>&1; else systemctl -q is-active "$1.service"; fi; }

check_computer() {
    step "System"
    case $(uname -m) in x86_64 | aarch64) ;; *) stop "$(uname -m) is not supported, only amd64 and arm64" ;; esac
    openrc || [ -d /run/systemd/system ] || stop "systemd or OpenRC (Alpine) is required. For other systems see \"Docker Compose\" in README.md."
    result "$PRETTY_NAME, $(uname -m)"
    [ "$(awk '/MemTotal|SwapTotal/ { kb += $2 } END { print int(kb / 1024) }' /proc/meminfo)" -ge 800 ] ||
        say "  Warning: less than 800 MB of memory and swap, the build may fail."
    [ "$(df -Pm /var | awk 'NR == 2 { print $4 }')" -ge 4000 ] || say "  Warning: less than 4 GB of free disk space, the build may fail."
}

# only at the first installation; saved when the program is there
ask_login() {
    login=
    part 2 "Web interface"
    if [ -n "$installed" ]; then
        step "Update"
        result "keeps all settings"
        return 0
    fi
    say "  Configure speakers, AirPlay names and volume limits in the browser."
    if [ ! -t 0 ]; then say "  Disabled (no terminal). Enable it later: sudo oldonos --login"; return 0; fi
    ask_yes "Enable it?" || { say "  Disabled. Enable it later: sudo oldonos --login"; return 0; }
    while :; do
        forget_keys
        printf '%sUser name %s[admin]%s: ' "$prompt" "$dim" "$normal"
        read -r login || stop
        login=${login:-admin}
        case $login in *:*) say "  The user name must not contain a colon." ;; *) break ;; esac
    done
    while :; do
        read_hidden "Password (at least 8 characters): "
        password=$answer
        if [ ${#password} -lt 8 ]; then say "  Too short."; continue; fi
        read_hidden "Repeat password: "
        [ "$password" != "$answer" ] || break
        say "  Passwords do not match."
    done
}

save_login() {
    [ -n "$login" ] || return 0
    step "Web interface"
    if page=$(printf '%s\n%s\n' "$login" "$password" | oldonos --login 2>>$LOG); then
        result "ok"
        page=${page##* }
    else
        page=
        notice "could not be enabled. Try again: sudo oldonos --login"
    fi
    password=
}

# e.g. openSUSE as a transactional server, Fedora Atomic: packages only with their own command and a restart
read_only() { [ ! -w /usr ]; }

find_missing() {
    missing=
    need() { command -v "$1" >/dev/null 2>&1 || missing="$missing $2"; }
    need podman podman
    get="$manager install"
    case $manager in
        apt-get) need avahi-daemon avahi-daemon; need avahi-browse avahi-utils; need ip iproute2 ;;
        dnf) need avahi-daemon avahi; need avahi-browse avahi-tools; need ip iproute ;;
        zypper) need avahi-daemon avahi; need avahi-browse avahi-utils; need ip iproute2 ;;
        apk) need avahi-daemon avahi; need avahi-browse avahi-tools; need dbus-daemon dbus; get="apk add" ;;
        *) need avahi-daemon avahi-daemon; need avahi-browse avahi-browse; need ip ip; get="install with your package manager:" ;;
    esac
    read_only || return 0
    if command -v rpm-ostree >/dev/null 2>&1; then get="rpm-ostree install"; else get="transactional-update pkg install"; fi
    # the container has its own; here it only finds other bridges, and check_other_bridge asks without it
    local_way || missing=$(echo "$missing" | sed 's/ avahi-\(utils\|tools\)//')
}

install_missing() {
    case $manager in
        apt-get) apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y $missing ;;
        dnf) dnf install -y $missing ;;
        zypper) zypper --non-interactive install $missing ;;
        apk) apk update && apk add $missing ;;
        *) false ;;
    esac
}

find_stopped() {
    off=
    for service in $(if openrc; then echo dbus avahi-daemon cgroups; else echo avahi-daemon; fi); do running $service || off="$off $service"; done
}

start_stopped() {
    for service in $off; do
        if openrc; then rc-update add $service && rc-service $service start; else systemctl enable --now $service; fi || return 1
    done >>$LOG 2>&1
}

# the ports of deploy/firewall.md
PORTS="5353/udp 319-320/udp 6100-6499/udp 7010/udp 32768-60999/udp 7099/tcp 7100-7119/tcp 32768-60999/tcp"
firewalld() { command -v firewall-cmd >/dev/null 2>&1 && firewall-cmd --state >/dev/null 2>&1; }
ufw_active() { command -v ufw >/dev/null 2>&1 && LC_ALL=C ufw status 2>/dev/null | grep -q '^Status: active'; }

find_closed() {
    firewall= closed=
    if firewalld; then
        firewall=firewalld
        zone=$(firewall-cmd --get-zone-of-interface="$(default_interface)" 2>/dev/null) || zone=$(firewall-cmd --get-default-zone)
        for port in $PORTS; do firewall-cmd -q --permanent --zone="$zone" --query-port="$port" || closed="$closed $port"; done
    elif ufw_active; then
        firewall=ufw
        for port in $PORTS; do
            LC_ALL=C ufw --dry-run allow "$(echo "$port" | tr - :)" 2>/dev/null | grep -q '^Skipping adding existing rule$' || closed="$closed $port"
        done
    fi
}

open_closed() {
    for port in $closed; do
        if [ $firewall = ufw ]; then
            ufw allow "$(echo "$port" | tr - :)" && echo "ufw - $port" >>$OPENED
        else
            firewall-cmd -q --permanent --zone="$zone" --add-port="$port" && echo "firewalld $zone $port" >>$OPENED &&
                firewall-cmd -q --zone="$zone" --add-port="$port"
        fi || return 1
    done >>$LOG 2>&1
}

by_hand() {
    [ -z "$missing" ] || echo "  $get$missing"
    for service in $off; do
        if openrc; then echo "  rc-update add $service && rc-service $service start"; else echo "  systemctl enable --now $service"; fi
    done
    [ -z "$closed" ] || echo "  open the ports: deploy/firewall.md"
}

# before the search for speakers and other bridges: a closed firewall keeps their answers out
prepare() {
    step "Dependencies"
    find_missing
    find_stopped
    find_closed
    if [ -z "$missing$off$closed" ]; then
        result "installed"
    else
        notice "changes required:"
        [ -z "$missing" ] || say "  ${yellow}install$normal  $missing"
        [ -z "$off" ] || say "  ${yellow}start$normal    $off $dim(now and at boot)$normal"
        [ -z "$closed" ] || say "  ${yellow}open$normal      ports in $firewall, otherwise iPhones cannot connect:
$dim$(echo $closed | fold -s -w 62 | sed 's/^/            /')$normal"
        if [ -n "$missing" ] && [ -z "$manager" ]; then
            stop "No supported package manager found on $PRETTY_NAME. Run this as root, then start the installer again:
$(by_hand)"
        elif [ -n "$missing" ] && read_only; then
            stop "The system is read-only. Run this as root, restart the computer, then start the installer again:
$(by_hand)"
        elif ask_yes "Apply these changes?"; then
            carry_out
        elif [ -n "$missing$off" ]; then
            stop "Nothing was changed. Run this as root, then start the installer again:
$(by_hand)"
        else
            say "  Ports not opened. See deploy/firewall.md"
        fi
    fi
    if ! local_way && ! openrc && ! podman_knows_quadlets; then
        stop "$(podman --version) is too old, 4.4 or newer is required. See \"Docker Compose\" in README.md for an alternative."
    fi
    if local_way && ! ldconfig -p | grep -q 'libfdk-aac\.so\.2 '; then
        say "  Note: optional AAC encoder not installed (libfdk-aac2t64 from non-free), see README.md."
    fi
    interface=$(default_interface)
    [ ! -d "/sys/class/net/${interface:-none}/wireless" ] ||
        say "  Warning: this computer uses Wi-Fi, which can cause dropouts. A wired connection is recommended."
}

# it starts the container with systemd
podman_knows_quadlets() { podman --version | awk '{ split($3, v, "."); exit !(v[1] > 4 || v[1] == 4 && v[2] >= 4) }'; }

carry_out() {
    step "Applying changes"
    if [ -n "$missing" ] && ! work install_missing; then
        if [ "$manager" = apk ] && this_run | grep -q 'podman (no such package)'; then
            stop "
Podman is in Alpine's \"community\" repository. Enable it in /etc/apk/repositories (remove the leading #), then start the installer again."
        fi
        failed
    fi
    find_missing
    [ -z "$missing" ] || stop "Still missing:$missing"
    find_stopped # some start with their installation
    start_stopped || failed
    find_stopped
    [ -z "$off" ] || stop "Still not running:$off"
    open_closed || failed
    result "ok"
}

# two of them disturb each other and the speakers
check_other_bridge() {
    step "Other bridges"
    if ! running oldonos && grep -q ':013F ' /proc/net/udp /proc/net/udp6 2>/dev/null; then
        stop "UDP port 319 is in use by another bridge or AirPlay 2 receiver on this computer. Stop it first."
    fi
    if ! others=$(deploy/other-bridge.sh); then
        notice "could not be checked"
        ask "Only one bridge may run in a network. Is this the only one?" || stop "Nothing was installed."
        return 0
    fi
    [ -z "$others" ] || stop "Another bridge is running on $(echo $others). Only one may run in a network: stop it first."
    result "none found"
}

close_firewall() {
    [ -e $OPENED ] || return 0
    ask "Close the firewall ports opened by this installer?" || return 0
    while read -r firewall zone port; do
        if [ "$firewall" = ufw ]; then
            ufw delete allow "$(echo "$port" | tr - :)"
        else
            firewall-cmd --permanent --zone="$zone" --remove-port="$port"
            firewall-cmd --zone="$zone" --remove-port="$port"
        fi >/dev/null 2>&1 || say "  $port could not be closed"
    done <$OPENED
    rm $OPENED
}

build() {
    step "Building"
    if local_way; then
        rm -rf debs-new
        stages=8
        work podman build --network=host --layers=false --target oldonos -o debs-new . || failed
        # the way back is the version before, also if this one is built twice
        if [ -d debs ] && [ "$(ls debs)" != "$(ls debs-new)" ]; then rm -rf debs-previous && mv debs debs-previous; fi
        rm -rf debs && mv debs-new debs
    else
        stages=11
        work podman build --network=host -t $IMAGE:new . || failed
    fi
    result "ok"
}

discover() {
    if local_way; then
        program=$(mktemp -d)
        dpkg-deb -x debs/oldonos_*.deb "$program"
        "$program/usr/bin/oldonos" discover 2>&1 || true
        rm -rf "$program"
    else
        podman run --rm --network host --security-opt label=disable --entrypoint /usr/bin/oldonos \
            -v /run/dbus/system_bus_socket:/run/dbus/system_bus_socket -v /run/avahi-daemon/socket:/run/avahi-daemon/socket \
            $IMAGE:new discover 2>&1 || true
    fi
}

check_speakers() {
    step "Speakers"
    found=$(discover)
    rooms=$(printf '%s\n' "$found" | sed -n '/^Players/,/^$/s/^  [^"]*"\(.*\)" -> .*/\1/p')
    helpers=$(printf '%s\n' "$found" | sed -n '/^Helper candidates/,/^$/p' | grep -c '^  [0-9]' || true)
    if [ -z "$rooms" ]; then
        notice "none found. Are they powered on and in the same network?"
        ask "Install anyway?" || stop "Nothing was installed."
        return 0
    fi
    result "$(printf '%s\n' "$rooms" | paste -s -d , - | sed 's/,/, /g')"
    [ "$helpers" -ge 2 ] || say "  Warning: only one Sonos speaker found, at least two are required. See README.md."
}

# whether the file is one of ours, of any version
is_ours() {
    cmp -s "$1" "$2" && return 0
    for commit in $(git rev-list HEAD -- "$2" 2>/dev/null); do ! git show "$commit:$2" 2>/dev/null | cmp -s - "$1" || return 0; done
    return 1
}

install_quadlet() {
    if [ -e $QUADLET ] && ! is_ours $QUADLET deploy/oldonos.container; then
        notice "$QUADLET was modified and is kept. New version: deploy/oldonos.container"
        step "Installing"
    else
        install -m 644 deploy/oldonos.container $QUADLET
    fi
}

ask_if_playing() {
    if [ -n "$installed" ] && running oldonos && oldonos --status 2>/dev/null | grep -q '● playing'; then
        ask "Music is playing and will be interrupted. Continue?" || stop "Nothing was changed."
    fi
}

install_program() {
    ask_if_playing
    step "Installing"
    if local_way; then
        DEBIAN_FRONTEND=noninteractive apt-get install -yq ./debs/*.deb >>$LOG 2>&1 || failed
        version=$(oldonos --version)
        # the package starts it, too, but does not say so if that fails
        systemctl enable --now oldonos >>$LOG 2>&1 || true
    else
        version=$(podman run --rm --network none --entrypoint /usr/bin/oldonos $IMAGE:new --version)
        new=$(podman image inspect -f '{{.Id}}' $IMAGE:new) old=$(podman image inspect -f '{{.Id}}' $IMAGE:latest 2>/dev/null || true)
        [ -z "$old" ] || [ "$old" = "$new" ] || podman tag $IMAGE:latest $IMAGE:previous
        podman tag $IMAGE:new $IMAGE:latest && podman untag $IMAGE:new $IMAGE:new
        mkdir -p $DATA "$(dirname $COMMAND)"
        install -m 755 deploy/oldonos $COMMAND
        if openrc; then
            install -m 755 deploy/oldonos.openrc $RC
            { rc-update add oldonos && rc-service oldonos restart; } >>$LOG 2>&1 || failed
        else
            mkdir -p "$(dirname $QUADLET)"
            install_quadlet
            { systemctl daemon-reload && systemctl restart oldonos; } >>$LOG 2>&1 ||
                { journalctl -u oldonos -o cat -n 8 --no-pager >>$LOG 2>&1; failed; }
        fi
    fi
    result "ok, $version"
}

# the program itself, not only what starts it: one that ends at once is started again and again
stays_up() {
    for _ in 1 2 3 4 5 6 7 8 9 10; do
        sleep 2
        if oldonos --log >/dev/null 2>&1; then sleep 5; oldonos --log >/dev/null 2>&1 && return 0; fi
    done
    return 1
}

install_all() {
    log_before=$(wc -l 2>/dev/null <$LOG || echo 0)
    touch $LOG
    find_system
    header
    choose_way
    ask_login
    part 3 "System check"
    check_computer
    prepare
    check_other_bridge
    part 4 "Build from source"
    say "  This takes a few minutes. $([ -z "$installed" ] || echo "oldonos keeps running meanwhile. ")Full log: $LOG"
    build
    part 5 "Speakers"
    check_speakers
    part 6 "Install"
    install_program
    if openrc; then log="cat /var/log/oldonos.log"; else log="journalctl -u oldonos"; fi
    step "Service"
    stays_up || stop "oldonos does not start. See: sudo $log"
    result "running"
    page=
    save_login
    say
    if [ -n "$rooms" ]; then
        say "${green}Ready.$normal The rooms appear in AirPlay within a minute, e.g. as \"Office Sonos\"."
    else
        say "${green}Ready,$normal but no compatible Sonos speaker was found yet. oldonos keeps searching."
    fi
    if [ -n "$page" ]; then
        say "  Web interface  $bold$page$normal (user \"$login\")"
        say "  New password   sudo oldonos --login"
    else
        say "  Web interface  sudo oldonos --login"
    fi
    say "  Status         sudo oldonos --status"
    say "  Update         ./install.sh update"
    ! has_previous || say "  Roll back      ./install.sh rollback"
    say "  Help           $PAGE/issues"
}

previous_version() {
    if local_way; then
        dpkg-deb -f debs-previous/oldonos_*.deb Version | tr '~' -
    else
        podman run --rm --network none --entrypoint /usr/bin/oldonos $IMAGE:previous --version
    fi
}

has_previous() { if local_way; then [ -d debs-previous ]; else podman image exists $IMAGE:previous; fi; }

# the installed version and the one before change places
swap_versions() {
    if local_way; then
        DEBIAN_FRONTEND=noninteractive apt-get install -yq --allow-downgrades ./debs-previous/*.deb || return 1
        mv debs debs-swap && mv debs-previous debs && mv debs-swap debs-previous
    else
        podman tag $IMAGE:latest $IMAGE:swap && podman tag $IMAGE:previous $IMAGE:latest &&
            podman tag $IMAGE:swap $IMAGE:previous && podman untag $IMAGE:swap $IMAGE:swap || return 1
    fi
    if openrc; then rc-service oldonos restart; else systemctl reset-failed oldonos; systemctl restart oldonos; fi
}

# an older version may not know a new setting and then does not start: in that case the present one comes back
rollback() {
    log_before=$(wc -l 2>/dev/null <$LOG || echo 0)
    touch $LOG
    find_system
    [ -n "$installed" ] || stop "oldonos is not installed."
    has_previous || stop "There is no previous version to roll back to."
    present=$(oldonos --version 2>/dev/null) || present="the installed version"
    previous=$(previous_version 2>>$LOG) || failed
    ask "Switch from $present to $previous? Settings are kept." || stop "Nothing was changed."
    ask_if_playing
    step "Switching"
    swap_versions >>$LOG 2>&1 || failed
    if stays_up; then
        result "ok, $(oldonos --version)"
        say "To switch back to $present: ./install.sh rollback"
        return 0
    fi
    why=$(if openrc; then tail -n 50 /var/log/oldonos.log; else journalctl -u oldonos -o cat -n 50 --no-pager; fi 2>/dev/null | grep -o 'ERROR: .*' | tail -n 1)
    swap_versions >>$LOG 2>&1 || failed
    stays_up || stop "Neither version starts. Full log: $LOG"
    stop "$previous does not start${why:+ ($why)}. $(oldonos --version) is running again, nothing was changed."
}

uninstall() {
    find_system
    [ -n "$installed" ] || { close_firewall; stop "oldonos is not installed."; }
    ask "Remove oldonos? Playback stops." || stop "Nothing was changed."
    if local_way; then
        how=remove
        ! ask "Delete the settings as well (/var/lib/oldonos)?" || how=purge
        systemctl stop oldonos || true
        apt-get $how -y oldonos oldonos-airplay
        kept=", debs/, libraries (apt autoremove)"
    else
        if openrc; then
            rc-service oldonos stop || true
            rc-update del oldonos && rm $RC
        else
            systemctl stop oldonos || true
            rm $QUADLET && systemctl daemon-reload
        fi
        rm -f $COMMAND
        podman rmi -f $IMAGE:latest $IMAGE:previous >/dev/null 2>&1 || true
        if ask "Delete the settings as well ($DATA)?"; then rm -rf $DATA; fi
        kept=
    fi
    close_firewall
    say "Removed. Kept: system packages (podman, avahi)$kept and build files."
}

# as the one the folder belongs to: root would leave files there that this user cannot change
get_newest() {
    say "Downloading the latest version"
    if [ "$(id -u)" = 0 ] && [ -n "${SUDO_USER:-}" ]; then set -- sudo -u "$SUDO_USER"; else set --; fi
    "$@" git symbolic-ref -q HEAD >/dev/null || stop "This folder is not on a branch, so there is nothing to update from. Nothing was changed.
Switch to the main version, then update again: git switch main"
    "$@" git fetch || stop "
The download failed. Check the internet connection or try again later. Nothing was changed."
    if [ "$("$@" git rev-list --count '@{upstream}..HEAD')" != 0 ]; then
        stop "This folder contains commits that are not part of the published version. They are not merged automatically. Nothing was changed.
Show them: git log @{upstream}..HEAD
Or clone the repository into a new folder and run ./install.sh there."
    fi
    "$@" git merge --ff-only || stop "
Local changes in this folder conflict with the update. They are not overwritten. Nothing was changed.
Show them: git status
Set them aside, then update again: git stash -u"
}

task=install verbose=
for argument; do
    case $argument in
        install | update | rollback | uninstall) task=$argument ;;
        --verbose) verbose=--verbose ;;
        *) stop "usage: $0 [update | rollback | uninstall] [--verbose]" ;;
    esac
done
if [ $task = update ]; then
    get_newest
    exec ./install.sh $verbose # which may be a new one
fi
if [ "$(id -u)" != 0 ]; then
    command -v sudo >/dev/null 2>&1 || stop "Run this as root: $PWD/install.sh $*"
    say "Administrator rights are required."
    exec sudo ./install.sh "$@"
fi
choose_look
case $task in
    install) install_all ;;
    rollback) rollback ;;
    uninstall) uninstall ;;
esac
