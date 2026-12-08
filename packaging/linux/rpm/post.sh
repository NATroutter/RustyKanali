# $1 is 1 on install and 2 or more on upgrade.
systemd-sysusers rustykanali.conf || :
udevadm control --reload-rules || :
udevadm trigger --action=change --subsystem-match=usb --attr-match=idVendor=391a || :
if [ -d /run/systemd/system ]; then
    systemctl daemon-reload || :
    # An upgrade restarts a running service with the new executable.
    if [ "$1" -ge 2 ]; then
        systemctl try-restart rustykanali.service || :
    fi
fi
