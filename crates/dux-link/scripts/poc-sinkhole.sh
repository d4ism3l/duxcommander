#!/bin/sh
# Criterio 2 de POC.md: qué resuelve y qué contacta un endpoint de iroh según su configuración.
#
# Cada caso de tests/poc_sinkhole.rs corre en un espacio de nombres de red propio y sin salida
# (`unshare -rn`) en el que TODA dirección IPv4/IPv6 es local (ruta `local default dev lo`), así
# cualquier intento de salir acaba en `lo`, donde `tcpdump` lo registra. Del registro se sacan los
# nombres DNS consultados y los destinos que no son de bucle local.
#
# Uso: scripts/poc-sinkhole.sh <binario de la prueba poc_sinkhole> [directorio de salida]
set -eu
BIN="$1"
OUT="${2:-$(mktemp -d)}"
mkdir -p "$OUT"

for CASE in sin_relays con_pasarela_propia servicio_dux_link control_resolutor_por_defecto control_preajuste_n0; do
    CAP="$OUT/$CASE.pcap"
    unshare -rn sh -c '
        ip link set lo up
        ip route add local default dev lo
        ip -6 route add local default dev lo
        tcpdump -i lo -U -w "$1" -Z root 2>/dev/null &
        DUMP=$!
        sleep 1
        "$2" --ignored --exact "$3" --nocapture >"$4" 2>&1 || echo "LA PRUEBA FALLO" >>"$4"
        sleep 1
        kill "$DUMP"
        wait "$DUMP" 2>/dev/null || true
    ' sh "$CAP" "$BIN" "$CASE" "$OUT/$CASE.log"
    echo "== $CASE"
    grep -E "conexión directa|servicio dux-link|test result|FALLO" "$OUT/$CASE.log" | sed 's/^/   /'
    echo "   paquetes capturados: $(tcpdump -nn -r "$CAP" 2>/dev/null | wc -l)"
    echo "   nombres DNS consultados:"
    tcpdump -nn -r "$CAP" 'udp dst port 53 or tcp dst port 53' 2>/dev/null \
        | grep -oE '(A|AAAA|HTTPS|TXT|SVCB)\? [^ ]+' | sort | uniq -c | sed 's/^/      /'
    echo "   destinos fuera del bucle local (IP.puerto):"
    tcpdump -nn -r "$CAP" 'not (dst net 127.0.0.0/8) and not (ip6 dst host ::1) and not (ip6 dst net fe80::/10) and not multicast' 2>/dev/null \
        | grep -oE '> [0-9a-f.:]+' | sort | uniq -c | sed 's/^/      /'
done
echo "capturas en $OUT"
