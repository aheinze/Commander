#!/bin/sh
# Starts every server, then marks the container ready once all of them listen.
mkdir -p /run/lock/netatalk
smbd --foreground --no-process-group --debug-stdout > /var/log/smbd.log 2>&1 &
netatalk -d > /var/log/netatalk.log 2>&1 &
runuser -u commander -- wsgidav --config /etc/wsgidav.yaml > /var/log/wsgidav.log 2>&1 &
until ss -ltn | grep -q ':445 ' && ss -ltn | grep -q ':548 ' && ss -ltn | grep -q ':8080 '; do
    sleep 0.2
done
touch /tmp/ready
wait
