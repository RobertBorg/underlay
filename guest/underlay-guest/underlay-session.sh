# Starts the desktop the first run set up (/etc/underlay/session, written
# by /usr/lib/underlay/setup-desktop) when a user logs in on the first
# console. Leaving the desktop comes back to this shell. To log in to a
# plain console instead, empty that file or make ~/.config/underlay/console.
#
# UNDERLAY_SESSION marks a login that has started it: a session may run a
# login shell of its own to read the profile (GNOME's does), which comes
# through here again.
if [ -z "${UNDERLAY_SESSION:-}${WAYLAND_DISPLAY:-}${DISPLAY:-}" ] && [ "${XDG_VTNR:-}" = 1 ] &&
   [ "$(id -u)" != 0 ] && [ -s /etc/underlay/session ] && [ ! -e "$HOME/.config/underlay/console" ]; then
    read -r _underlay_session < /etc/underlay/session
    export UNDERLAY_SESSION=1
    $_underlay_session
    unset _underlay_session UNDERLAY_SESSION
fi
