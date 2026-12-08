if [ -d /run/systemd/system ]; then
    systemctl daemon-reload || :
fi
udevadm control --reload-rules || :
