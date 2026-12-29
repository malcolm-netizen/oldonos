#!/bin/sh
# Builds oldonos on this computer and installs it, on Debian 13, Raspberry Pi OS 13, Fedora and Alpine, 64 bit:
#   ./install.sh              install
#   ./install.sh update       get the newest version and install it; the settings stay
#   ./install.sh uninstall    remove it again
# Debian gets packages (kept in debs/, those of the version before in debs-previous/), Fedora and Alpine a container.
# Packages of the system that are missing, services that are off and closed ports of a firewall: it shows them all and asks once.
set -eu
cd "$(dirname "$0")"
LOG=/var/log/oldonos-build.log
IMAGE=localhost/oldonos
DATA=/srv/oldonos # of the container
QUADLET=/etc/containers/systemd/oldonos.container RC=/etc/init.d/oldonos COMMAND=/usr/local/bin/oldonos
OPENED=/etc/oldonos-firewall # the ports this script has opened, for "uninstall"

say() { printf '%s\n' "$*"; }
step() { printf '%-36s ' "$1"; }
stop() { say "$*" >&2; exit 1; }
# only what this run has written
this_run() { tail -n +"$((log_before + 1))" $LOG; }
failed() {
    say "failed"
    this_run | tail -n 15 >&2
    why="see $LOG"
    if this_run | grep -q '^SOURCE: .*changed by its authors\|^SOURCE: .*does not fit'; then
        why="$(this_run | sed -n 's/^SOURCE: //p' | tail -n 1).
This version of oldonos cannot be built any more. Look for a newer one (git pull), or report it."
    elif this_run | grep -qi 'no space left on device'; then
        why="The disk is full. Building needs 4 GB."
    elif this_run | grep -qi 'signal: 9\|cannot allocate memory\|out of memory\|^Killed\|fatal error: Killed'; then
        why="Not enough memory. Building needs 1 GB: stop other programs, add swap or build on another computer (README.md)."
    elif this_run | grep -qi 'cannot be fetched\|could not resolve\|temporary failure\|name resolution\|no such host\|timed\? \?out\|connection re\|unable to connect\|failed to fetch\|network is unreachable\|temporary error\|transient error'; then
        why="A download failed. Is this computer online? Otherwise try again later; nothing is broken."
    fi
    stop "
$why
Everything: $LOG"
}
# Enter is no; without a terminal it is always no
ask() {
    printf '%s %s ' "$1" "${2:-[y/N]}"
    if [ -t 0 ]; then read -r answer; else answer=n; say "n (no terminal)"; fi
    case $answer in y | Y | yes) ;; '') [ -n "${2:-}" ] ;; *) return 1 ;; esac
}
# Enter is yes
ask_yes() { ask "$1" "[Y/n]"; }
default_interface() { ip -4 route show default | sed -n '1s/.* dev \([^ ]*\).*/\1/p'; }
# answers a question with a number; Enter, or no terminal: the one given
choose() {
    printf '  Your choice [%s] ' "$1"
    if [ -t 0 ]; then read -r answer; else answer=; say "$1 (no terminal)"; fi
    answer=${answer:-$1}
}
# a password, not shown while it is typed
read_hidden() {
    trap 'stty echo; echo; exit 1' INT TERM
    stty -echo # before the question: somebody may type ahead
    printf '%s' "$1"
    read -r answer
    stty echo
    trap - INT TERM
    say
}
debian() { [ "$system" = debian ]; }
alpine() { [ "$system" = alpine ]; }

find_system() {
    . /etc/os-release
    case "$ID ${VERSION_ID:-}" in
        "debian 13") system=debian ;;
        fedora*) system=fedora ;;
        alpine*) system=alpine ;;
        *) stop "$PRETTY_NAME: only Debian 13, Raspberry Pi OS 13, Fedora and Alpine. For others: \"Container\" in README.md." ;;
    esac
}

# only at the first installation
choose_system() {
    find_system
    ! installed || return 0
    case $system in debian) number=1 ;; fedora) number=2 ;; alpine) number=3 ;; esac
    say "Which system does this computer have? Found: $PRETTY_NAME"
    say "  1  Debian 13 or Raspberry Pi OS 13"
    say "  2  Fedora"
    say "  3  Alpine"
    choose $number
    case $answer in
        "$number") say ;;
        1 | 2 | 3) stop "This computer has $PRETTY_NAME, that is number $number. Nothing was changed." ;;
        *) stop "$answer: only 1, 2 or 3. Nothing was changed." ;;
    esac
}

running() { if alpine; then rc-service -q "$1" status >/dev/null 2>&1; else systemctl -q is-active "$1.service"; fi; }
installed() {
    if debian; then dpkg-query -W -f '${db:Status-Abbrev}' oldonos 2>/dev/null | grep -q '^ii'
    elif alpine; then [ -e $RC ]
    else [ -e $QUADLET ]; fi
}

check_computer() {
    step "This computer"
    case $(uname -m) in x86_64 | aarch64) ;; *) stop "$(uname -m): only 64 bit (amd64, arm64)" ;; esac
    alpine || [ -d /run/systemd/system ] || stop "needs systemd"
    say "$PRETTY_NAME, $(uname -m)"
    [ "$(awk '/MemTotal|SwapTotal/ { kb += $2 } END { print int(kb / 1024) }' /proc/meminfo)" -ge 800 ] ||
        say "  Warning: less than 800 MB of memory and swap, building may fail."
    [ "$(df -Pm /var | awk 'NR == 2 { print $4 }')" -ge 4000 ] || say "  Warning: less than 4 GB free, building may fail."
}

# only at the first installation; saved when the program is there
ask_login() {
    login=
    ! installed || return 0
    say "oldonos has a page for the browser: which speakers appear in AirPlay, their names, the loudest volume. It needs a name and a password."
    ask_yes "  Switch this page on?" || { say "  It stays off. Later: oldonos --login"; say; return 0; }
    while :; do
        printf '  Name [admin]: '
        read -r login
        login=${login:-admin}
        case $login in *:*) say "  No colon in the name, please." ;; *) break ;; esac
    done
    while :; do
        read_hidden "  Password, at least 8 characters: "
        password=$answer
        if [ ${#password} -lt 8 ]; then say "  Too short."; continue; fi
        read_hidden "  The same again: "
        [ "$password" != "$answer" ] || break
        say "  Not the same, once more."
    done
    say
}

save_login() {
    [ -n "$login" ] || return 0
    step "Settings page"
    if page=$(printf '%s\n%s\n' "$login" "$password" | oldonos --login 2>>$LOG); then
        say "ok"
        page=${page##* }
    else
        page=
        say "could not be switched on. Try it again: oldonos --login"
    fi
    password=
}

find_missing() {
    missing=
    need() { command -v "$1" >/dev/null 2>&1 || missing="$missing $2"; }
    need podman podman
    case $system in
        debian) need avahi-daemon avahi-daemon; need avahi-browse avahi-utils; need ip iproute2; get="apt-get install" ;;
        fedora) need avahi-daemon avahi; need avahi-browse avahi-tools; need ip iproute; get="dnf install" ;;
        alpine) need avahi-daemon avahi; need avahi-browse avahi-tools; need dbus-daemon dbus; get="apk add" ;;
    esac
}

install_missing() {
    case $system in
        debian) apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y $missing ;;
        fedora) dnf install -y $missing ;;
        alpine) apk update && apk add $missing ;;
    esac >>$LOG 2>&1
}

find_stopped() {
    off=
    for service in $(if alpine; then echo dbus avahi-daemon cgroups; else echo avahi-daemon; fi); do running $service || off="$off $service"; done
}

start_stopped() {
    for service in $off; do
        if alpine; then rc-update add $service && rc-service $service start; else systemctl enable --now $service; fi || return 1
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
        if alpine; then echo "  rc-update add $service && rc-service $service start"; else echo "  systemctl enable --now $service"; fi
    done
    [ -z "$closed" ] || echo "  open the ports: deploy/firewall.md"
}

# before the search for speakers and other bridges: a closed firewall keeps their answers out
prepare() {
    step "What oldonos needs"
    find_missing
    find_stopped
    find_closed
    if [ -z "$missing$off$closed" ]; then
        say "all there"
    else
        say "not all there yet:"
        [ -z "$missing" ] || say "  install  $missing"
        [ -z "$off" ] || say "  start    $off (now, and with the computer)"
        [ -z "$closed" ] || say "  open      the ports in $firewall, else iPhones see the rooms but cannot connect:
           $closed"
        if ask_yes "Do this now?"; then
            carry_out
        elif [ -n "$missing$off" ]; then
            stop "Nothing was changed. By hand, as root, then start this again:
$(by_hand)"
        else
            say "  The ports stay closed. Later: deploy/firewall.md"
        fi
    fi
    if debian && ! ldconfig -p | grep -q 'libfdk-aac\.so\.2 '; then
        say "  Note: no AAC encoder (libfdk-aac2t64, in Debian's non-free). It works without: README.md, \"Installation\"."
    fi
    interface=$(default_interface)
    [ ! -d "/sys/class/net/${interface:-none}/wireless" ] ||
        say "  Warning: this computer is on Wi-Fi. That can congest the radio of the speakers; better use a cable."
}

carry_out() {
    step "Preparing"
    if [ -n "$missing" ] && ! install_missing; then
        if alpine && this_run | grep -q 'podman (no such package)'; then
            stop "failed
podman is in the repository \"community\" of Alpine. Switch it on in /etc/apk/repositories (remove the # before it), then start this again."
        fi
        failed
    fi
    find_missing
    [ -z "$missing" ] || stop "still missing:$missing"
    find_stopped # some start with their installation
    start_stopped || failed
    find_stopped
    [ -z "$off" ] || stop "still not running:$off"
    open_closed || failed
    say "ok"
}

# two of them disturb each other and the speakers
check_other_bridge() {
    step "Another bridge"
    if ! running oldonos && grep -q ':013F ' /proc/net/udp /proc/net/udp6 2>/dev/null; then
        stop "Something on this computer uses UDP 319: another bridge or AirPlay 2 receiver. Stop it first."
    fi
    if ! others=$(deploy/other-bridge.sh); then
        say "could not be checked"
        ask "  Never run two such bridges in one network. Is this the only one?" || stop "Nothing was installed."
        return 0
    fi
    [ -z "$others" ] || stop "found on $(echo $others). Never run two in one network: stop that one first."
    say "none found"
}

close_firewall() {
    [ -e $OPENED ] || return 0
    ask "Close the ports of the firewall again that this script has opened?" || return 0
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
    step "Building, takes some minutes"
    if debian; then
        rm -rf debs-new
        podman build --network=host --layers=false --target oldonos -o debs-new . >>$LOG 2>&1 || failed
        # the way back is the version before, also if this one is built twice
        if [ -d debs ] && [ "$(ls debs)" != "$(ls debs-new)" ]; then rm -rf debs-previous && mv debs debs-previous; fi
        rm -rf debs && mv debs-new debs
    else
        podman build --network=host -t $IMAGE:new . >>$LOG 2>&1 || failed
    fi
    say "ok"
}

discover() {
    if debian; then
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
        say "none without AirPlay found"
        ask "  Install anyway?" || stop "Nothing was installed."
        return 0
    fi
    say "$(printf '%s\n' "$rooms" | paste -s -d , - | sed 's/,/, /g')"
    [ "$helpers" -ge 2 ] || say "  Warning: only one Sonos found. There is no sound without a second one that is stopped, see README.md."
}

install_program() {
    if installed && running oldonos && oldonos --status 2>/dev/null | grep -q '● playing'; then
        ask "Music is playing and will stop. Go on?" || stop "Not installed."
    fi
    step "Installing"
    if debian; then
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
        if alpine; then
            install -m 755 deploy/oldonos.openrc $RC
            { rc-update add oldonos && rc-service oldonos restart; } >>$LOG 2>&1 || failed
        else
            mkdir -p "$(dirname $QUADLET)"
            install -m 644 deploy/oldonos.container $QUADLET
            { systemctl daemon-reload && systemctl restart oldonos; } >>$LOG 2>&1 ||
                { journalctl -u oldonos -o cat -n 8 --no-pager >>$LOG 2>&1; failed; }
        fi
    fi
    say "ok, $version"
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
    choose_system
    ask_login
    check_computer
    prepare
    check_other_bridge
    build
    check_speakers
    install_program
    if alpine; then log="cat /var/log/oldonos.log"; else log="journalctl -u oldonos"; fi
    step "Service"
    stays_up || stop "does not run. Why, as root: $log"
    say "runs"
    page=
    save_login
    if [ -n "$rooms" ]; then
        say "Ready. The rooms appear in the AirPlay list of the iPhone or Mac within a minute, e.g. as \"Office Sonos\"."
    else
        say "Ready, but no Sonos without AirPlay was found. oldonos goes on looking for them; they have to be in the same network."
    fi
    if [ -n "$page" ]; then
        say "Settings: $page as \"$login\". Another password, as root: oldonos --login"
    else
        say "Settings in the browser, as root: oldonos --login"
    fi
    say "What it does, as root: oldonos --status"
    if debian; then
        [ ! -d debs-previous ] || say "Back to the version before: apt install --allow-downgrades ./debs-previous/*.deb"
    elif podman image exists $IMAGE:previous; then
        say "Back to the version before: podman tag $IMAGE:previous $IMAGE:latest, then restart the service oldonos"
    fi
}

uninstall() {
    find_system
    installed || { close_firewall; stop "oldonos is not installed."; }
    ask "Remove oldonos? Music in its rooms stops." || stop "Nothing was changed."
    if debian; then
        how=remove
        ! ask "Delete its settings, too (/var/lib/oldonos)?" || how=purge
        systemctl stop oldonos || true
        apt-get $how -y oldonos oldonos-airplay
        kept=", debs/ in this folder, libraries (apt autoremove)"
    else
        if alpine; then
            rc-service oldonos stop || true
            rc-update del oldonos && rm $RC
        else
            systemctl stop oldonos || true
            rm $QUADLET && systemctl daemon-reload
        fi
        rm -f $COMMAND
        podman rmi -f $IMAGE:latest $IMAGE:previous >/dev/null 2>&1 || true
        if ask "Delete its settings, too ($DATA)?"; then rm -rf $DATA; fi
        kept=
    fi
    close_firewall
    say "Removed. Still there: the packages of the system it needed (podman, avahi)$kept, and images
podman used for building, about 2 GB (podman image prune -a removes all images that are not in use, also those of others)."
}

# as the one the folder belongs to: root would leave files there that this user cannot change
get_newest() {
    say "Getting the newest version"
    if [ "$(id -u)" = 0 ] && [ -n "${SUDO_USER:-}" ]; then set -- sudo -u "$SUDO_USER"; else set --; fi
    "$@" git pull --ff-only || stop "
That did not work, nothing was changed. Install what is in this folder: ./install.sh"
}

case ${1:-install} in
    install | uninstall) ;;
    update)
        get_newest
        exec ./install.sh # which may be a new one
        ;;
    *) stop "usage: $0 [update | uninstall]" ;;
esac
if [ "$(id -u)" != 0 ]; then
    command -v sudo >/dev/null 2>&1 || stop "Start it as root: su, then $PWD/install.sh $*"
    say "This needs the rights of the administrator."
    exec sudo ./install.sh "$@"
fi
case ${1:-install} in
    install) install_all ;;
    uninstall) uninstall ;;
esac
