# ares_orbites
Remplace `xtra-daemon` (Qualcomm) : donne au modem les orbites prédites et l'heure, pour un premier point GPS rapide.
Tout le code est ici. Restent chez Qualcomm : le micrologiciel du modem et le contenu du fichier d'orbites.

| Fichier | Rôle |
|---|---|
| `loc.rs`, `qrtr.rs`, `modem.rs` | Messages QMI LOC, prise QRTR, demandes confirmées et injection par morceaux |
| `hal.rs` | Textes échangés avec le HAL GNSS |
| `http.rs`, `sntp.rs` | HTTPS (rustls, chaîne et nom vérifiés), une question d'heure |
| `regie.rs` | Décisions : quoi faire, sinon quand y revenir. Sans système, essayable seule |
| `etat.rs`, `temps.rs` | Quotas et pauses gardés après redémarrage, horloges |
| `programme.rs`, `commandes.rs` | La boucle ; `--ecoute`, `--essai`, `--etat`, `--injecter` |

- Interrupteur : `persist.sys.qvymir.orbites` (1 = celui-ci, 0 = l'original). Jamais les deux.
- Au repos : aucun réveil. Six téléchargements par jour au plus, pauses de 5, 15, 60 min puis 4 h ; rien si le palier de chaleur est 2 ou 3.
- La demande est anonyme et identique pour tous. Zone d'antenne et pays envoyés par le HAL sont jetés.
- Essais PC : `essais/construire.sh essais` (aussi `clippy`, `asan`, `android`).
