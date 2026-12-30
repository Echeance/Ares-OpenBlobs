#!/bin/bash
# Certificats d'essai (autorité fausse, jamais dans la ROM). Sortie : dossier donné en argument.
set -euo pipefail
d=$1; mkdir -p "$d/racines"; cd "$d"; [ -e fini ] && exit 0
ca() { openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -keyout "$1.key" -out "$1.pem" -days 3650 \
    -subj "/CN=Autorite $1" -addext basicConstraints=critical,CA:TRUE -addext keyUsage=critical,keyCertSign 2>/dev/null; }
feuille() { # nom autorité noms début fin
    openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -keyout "$1.key" -out "$1.csr" -subj "/CN=essai" 2>/dev/null
    printf 'basicConstraints=CA:FALSE\nsubjectAltName=%s\n' "$3" > "$1.ext"
    openssl x509 -req -in "$1.csr" -CA "$2.pem" -CAkey "$2.key" -out "$1.pem" -extfile "$1.ext" -not_before "$4" -not_after "$5" 2>/dev/null
}
ca connue; ca inconnue
BONS=DNS:path1.xtracloud.net,DNS:path2.xtracloud.net,DNS:path3.xtracloud.net
feuille bon connue $BONS 20200101000000Z 20450101000000Z
feuille mauvais_nom connue DNS:path1.exemple.net 20200101000000Z 20450101000000Z
feuille expire connue $BONS 20200101000000Z 20210101000000Z
feuille futur connue $BONS 20440101000000Z 20450101000000Z
feuille inconnu inconnue $BONS 20200101000000Z 20450101000000Z
# comme Android : un fichier par racine, du texte peut entourer le certificat ; un fichier abîmé ne gêne pas
{ echo "Certificate: texte"; cat connue.pem; } > racines/00000000.0
echo "n'importe quoi" > racines/11111111.0
touch fini
