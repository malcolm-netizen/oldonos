#!/bin/sh
# Names the other computers in this network that run a bridge like this one: AirPlay on its ports, whatever
# model it announces, but not from a speaker itself.
# Two of them disturb each other and the speakers. Exit code 1 if avahi does not answer.
seen=$(timeout 20 avahi-browse -rpt _airplay._tcp 2>/dev/null) || exit 1
printf '%s\n' "$seen" | awk -F ';' -v own=" $(ip -o address | awk '{ sub("/.*", "", $4); printf "%s ", $4 }')" \
    '$1 == "=" && !index(own, " " $8 " ") && $9 >= 7100 && $9 <= 7119 && tolower($7) !~ /^sonos-/ { print $7 }' | sort -u
