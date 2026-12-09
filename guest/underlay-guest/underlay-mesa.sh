# Login shells get the same Mesa settings as systemd user services
# (/etc/environment.d/50-underlay-mesa.conf), so a compositor started from
# a login shell or by a display manager renders on the GPU too.
if [ -r /etc/environment.d/50-underlay-mesa.conf ]; then
    while IFS='=' read -r _k _v; do
        case $_k in ''|\#*) continue ;; esac
        export "$_k=$_v"
    done < /etc/environment.d/50-underlay-mesa.conf
    unset _k _v
fi
