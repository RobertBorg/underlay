#!/bin/sh
# Lets underlay-bench read powermetrics without running as root. Run once,
# with sudo:
#
#   sudo dist/allow-powermetrics.sh
#
# Installs a root-owned wrapper that runs powermetrics with the bench's
# arguments and nothing else (powermetrics itself can write any file as
# root with -o), and a sudoers rule letting the invoking user run only
# that wrapper without a password. `sudo dist/allow-powermetrics.sh -r`
# removes both.
set -eu
wrapper=/usr/local/libexec/underlay-powermetrics
rule=/etc/sudoers.d/underlay-bench
[ "$(id -u)" = 0 ] || { echo "run with sudo" >&2; exit 1; }
if [ "${1:-}" = -r ]; then
    rm -f "$wrapper" "$rule"
    echo "removed $wrapper and $rule"
    exit 0
fi
user=${SUDO_USER:?run with sudo from your own account}

mkdir -p "${wrapper%/*}"
tmp=$(mktemp)
cat > "$tmp" <<'SH'
#!/bin/sh
# underlay-bench's powermetrics: its samplers, once a second, plist, for
# the number of samples given and nothing else.
case ${1:-} in ''|*[!0-9]*) echo "usage: $0 SAMPLES" >&2; exit 2 ;; esac
[ $# -eq 1 ] || { echo "usage: $0 SAMPLES" >&2; exit 2; }
exec /usr/bin/powermetrics --samplers cpu_power,gpu_power,tasks -i 1000 -n "$1" -f plist
SH
install -o root -g wheel -m 755 "$tmp" "$wrapper"
rm -f "$tmp"

tmp=$(mktemp)
echo "$user ALL=(root) NOPASSWD: $wrapper" > "$tmp"
visudo -cqf "$tmp"
install -o root -g wheel -m 440 "$tmp" "$rule"
rm -f "$tmp"
echo "$user can now run $wrapper with sudo -n; underlay-bench uses it"
