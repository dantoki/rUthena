#!/usr/bin/env bash
# Installs or upgrades the server from the unpacked archive. Run as root.
# The first time, options are passed on to `rudolf setup`.
set -euo pipefail
umask 022
unset RUDOLF_DATABASE # The service would not have it.

from=$(cd "$(dirname "$0")" && pwd)
[[ $EUID -eq 0 ]] || { echo "Run this as root." >&2; exit 1; }
[[ $from != /opt/rudolf* ]] || { echo "Unpack the archive outside of /opt/rudolf." >&2; exit 1; }
id rudolf &>/dev/null || useradd --system --no-create-home --shell /usr/sbin/nologin rudolf

# The new version is put together and checked next to the running one.
rm -rf /opt/rudolf.new
cp -r "$from" /opt/rudolf.new
chown -R root:root /opt/rudolf.new
cd /opt/rudolf.new
./rudolf --version # Fails here, before anything is changed, on a too old Linux.

if [[ -e /opt/rudolf ]]; then
    ./rudolf keep /opt/rudolf # The config and every file that was changed there.
    cp -r /opt/rudolf/plugins/. plugins/
elif [[ $# -eq 0 ]] && mariadb -e "SELECT 1" &>/dev/null; then
    # A database on this machine that root may manage: no questions needed.
    if [[ -n $(mariadb -Ne "SHOW DATABASES LIKE 'rudolf'") ]]; then
        echo "There is a database named rudolf already. Name one with --database, see ./rudolf setup --help" >&2
        exit 1
    fi
    password=$(od -An -N24 -tx1 /dev/urandom | tr -d ' \n')
    mariadb <<SQL
CREATE USER rudolf@localhost IDENTIFIED BY '$password';
CREATE DATABASE rudolf;
GRANT ALL ON rudolf.* TO rudolf@localhost;
SQL
    socket=$(mariadb -Ne "SELECT @@socket")
    ./rudolf setup --database - <<<"mysql://rudolf:$password@localhost/rudolf?socket=$socket"
else
    ./rudolf setup "$@"
fi
chown root:rudolf conf/rudolf.toml
chmod 640 conf/rudolf.toml
runuser -u rudolf -- ./rudolf check

if [[ -e /opt/rudolf ]]; then
    # From here on, a failure must not leave the server down.
    trap '[[ -e /opt/rudolf ]] || mv /opt/rudolf.old /opt/rudolf; systemctl start rudolf' ERR
    if systemctl is-active --quiet rudolf; then systemctl stop rudolf; fi
    cd /opt/rudolf
    bash "$from/backup.sh" /var/backups/rudolf
    rm -rf /opt/rudolf.old
    mv /opt/rudolf /opt/rudolf.old
fi
mv /opt/rudolf.new /opt/rudolf
trap - ERR
install -m 644 /opt/rudolf/rudolf.service /etc/systemd/system/rudolf.service
systemctl daemon-reload
systemctl enable rudolf
systemctl restart rudolf
sleep 20
if [[ $(systemctl show rudolf -p SubState -p NRestarts --value | sort | xargs) != "0 running" ]]; then
    journalctl -u rudolf -n 20 --no-pager
    echo "The server does not stay up; its last lines are above. It keeps trying." >&2
    exit 1
fi
echo "Running from /opt/rudolf. Log: journalctl -fu rudolf"
