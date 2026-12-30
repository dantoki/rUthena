#!/usr/bin/env bash
# backup.sh [--docker] FOLDER [DAYS]
# Saves the database of conf/rusthena.toml in the current folder, and deletes
# backups older than DAYS (14). --docker: of the compose.yaml there instead.
set -euo pipefail
umask 077

docker=
if [[ ${1:-} == --docker ]]; then docker=1; shift; fi
folder=${1:?usage: backup.sh [--docker] FOLDER [DAYS]}
days=${2:-14}

if [[ -n $docker ]]; then
    database=rusthena
    # shellcheck disable=SC2016 # these variables are the container's
    dump() {
        docker compose exec -T database sh -c \
            'MYSQL_PWD=$MARIADB_PASSWORD exec mariadb-dump --single-transaction -u "$MARIADB_USER" "$MARIADB_DATABASE"'
    }
else
    url=${RUSTHENA_DATABASE:-$(sed -nE "s/^database *= *[\"']([^\"']*)[\"'].*/\1/p" conf/rusthena.toml)}
    [[ $url =~ ^(mysql|mariadb)://([^:@]*)(:([^@]*))?@([^:/]+)(:([0-9]+))?/([^?]+)(\?(.*))?$ ]] ||
        { echo "conf/rusthena.toml names no database to back up" >&2; exit 1; }
    part=("${BASH_REMATCH[@]}")
    plain() { printf '%b' "${1//%/\\x}"; }
    MYSQL_PWD=$(plain "${part[4]}")
    export MYSQL_PWD
    user=$(plain "${part[2]}")
    database=$(plain "${part[8]}")
    place=(--protocol=tcp --host="${part[5]}" --port="${part[7]:-3306}")
    if [[ ${part[10]} =~ (^|&)socket=([^&]+) ]]; then place=(--socket="$(plain "${BASH_REMATCH[2]}")"); fi
    dump() { mariadb-dump --no-defaults --skip-ssl-verify-server-cert --single-transaction "${place[@]}" --user="$user" "$database"; }
fi

mkdir -p "$folder"
file=$folder/$database-$(date +%Y%m%d-%H%M%S).sql.gz
trap 'rm -f "$file.part"' EXIT
dump | gzip >"$file.part"
mv "$file.part" "$file"
find "$folder" -maxdepth 1 -name "$database-*.sql.gz" -mtime +"$days" -delete
echo "$file"
