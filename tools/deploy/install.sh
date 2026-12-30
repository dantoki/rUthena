#!/usr/bin/env bash
# Installs or upgrades the server from the unpacked archive. Run as root.
# The first time, options are passed on to `rusthena setup`.
set -euo pipefail
umask 022
unset RUSTHENA_DATABASE # The service would not have it.

from=$(cd "$(dirname "$0")" && pwd)
[[ $EUID -eq 0 ]] || { echo "Run this as root." >&2; exit 1; }
[[ $from != /opt/rusthena* ]] || { echo "Unpack the archive outside of /opt/rusthena." >&2; exit 1; }
id rusthena &>/dev/null || useradd --system --no-create-home --shell /usr/sbin/nologin rusthena

# The new version is put together and checked next to the running one.
rm -rf /opt/rusthena.new
cp -r "$from" /opt/rusthena.new
chown -R root:root /opt/rusthena.new
cd /opt/rusthena.new
./rusthena --version # Fails here, before anything is changed, on a too old Linux.

if [[ -e /opt/rusthena ]]; then
    ./rusthena keep /opt/rusthena # The config and every file that was changed there.
    cp -r /opt/rusthena/plugins/. plugins/
elif [[ $# -eq 0 ]] && mariadb -e "SELECT 1" &>/dev/null; then
    # A database on this machine that root may manage: no questions needed.
    if [[ -n $(mariadb -Ne "SHOW DATABASES LIKE 'rusthena'") ]]; then
        echo "There is a database named rusthena already. Name one with --database, see ./rusthena setup --help" >&2
        exit 1
    fi
    password=$(od -An -N24 -tx1 /dev/urandom | tr -d ' \n')
    mariadb <<SQL
CREATE USER rusthena@localhost IDENTIFIED BY '$password';
CREATE DATABASE rusthena;
GRANT ALL ON rusthena.* TO rusthena@localhost;
SQL
    socket=$(mariadb -Ne "SELECT @@socket")
    ./rusthena setup --database - <<<"mysql://rusthena:$password@localhost/rusthena?socket=$socket"
else
    ./rusthena setup "$@"
fi
chown root:rusthena conf/rusthena.toml
chmod 640 conf/rusthena.toml
runuser -u rusthena -- ./rusthena check

if [[ -e /opt/rusthena ]]; then
    # From here on, a failure must not leave the server down.
    trap '[[ -e /opt/rusthena ]] || mv /opt/rusthena.old /opt/rusthena; systemctl start rusthena' ERR
    if systemctl is-active --quiet rusthena; then systemctl stop rusthena; fi
    cd /opt/rusthena
    bash "$from/backup.sh" /var/backups/rusthena
    rm -rf /opt/rusthena.old
    mv /opt/rusthena /opt/rusthena.old
fi
mv /opt/rusthena.new /opt/rusthena
trap - ERR
install -m 644 /opt/rusthena/rusthena.service /etc/systemd/system/rusthena.service
systemctl daemon-reload
systemctl enable rusthena
systemctl restart rusthena
sleep 20
if [[ $(systemctl show rusthena -p SubState -p NRestarts --value | sort | xargs) != "0 running" ]]; then
    journalctl -u rusthena -n 20 --no-pager
    echo "The server does not stay up; its last lines are above. It keeps trying." >&2
    exit 1
fi
echo "Running from /opt/rusthena. Log: journalctl -fu rusthena"
