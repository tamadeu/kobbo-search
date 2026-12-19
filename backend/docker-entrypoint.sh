#!/bin/sh
# O volume montado em /data costuma chegar como root. Ajusta o dono e roda o
# kobbo-search sem privilégios (usuário kobbo, uid 10001).
set -e
DATA="${DATA_DIR:-/data}"
echo "kobbo-search: iniciando ($*) uid=$(id -u) data=$DATA"
if [ "$(id -u)" = "0" ]; then
    mkdir -p "$DATA"
    # qualquer arquivo/pasta que não seja do kobbo (ex: criado como root antes)
    if [ -n "$(find "$DATA" ! -user 10001 -print -quit)" ]; then
        echo "kobbo-search: ajustando dono de $DATA para kobbo"
        chown -R 10001:10001 "$DATA"
    fi
    exec gosu kobbo kobbo-search "$@"
fi
exec kobbo-search "$@"
