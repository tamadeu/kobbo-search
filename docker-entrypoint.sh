#!/bin/sh
# O volume montado em /data costuma chegar como root. Ajusta o dono uma vez e
# roda o crawler sem privilégios.
set -e
if [ "$(id -u)" = "0" ]; then
    mkdir -p "${DATA_DIR:-/data}"
    if [ "$(stat -c %u "${DATA_DIR:-/data}")" != "10001" ]; then
        echo "ajustando dono de ${DATA_DIR:-/data} para o usuário kobbo"
        chown -R 10001:10001 "${DATA_DIR:-/data}"
    fi
    exec setpriv --reuid=10001 --regid=10001 --init-groups kobbo-search "$@"
fi
exec kobbo-search "$@"
